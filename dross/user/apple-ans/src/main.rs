// SPDX-License-Identifier: GPL-2.0-or-later
//! apple-ans: the M2's internal SSD (ANS2) behind fsd's block protocol. Read-only unless `%writable=1`.
//!
//! Boots the storage coprocessor with RTKit, its log buffers allowed through SART, then drives the NVMe side with
//! nvmed's ANS2 controller. The coprocessor must be stopped when this starts, as iBoot leaves it. At exit the
//! controller shuts down, the coprocessor sleeps and stops, and the SART entries this program added are removed.
//! References: m1n1 cf37927d src/nvme.c, rtkit.c, sart.c; Linux drivers/nvme/host/apple.c.
//!
//! `%check=1` reads the GPT header and entry blocks, logs their SHA-256, and exits without serving.
//! `%partition=GUID` serves only that partition, as the whole device; it must be a dross type (Linux data or the
//! FAT boot partition's basic data), never macOS's. `%writable=1` needs it: this driver never writes outside a named
//! dross partition. More clients take numbered keys, each with its own channel and window: `@x=block2
//! %partition2=GUID %writable2=1`, up to block4; those must name a partition.
//!
//! Each client is answered by the shared block server (dross_rt::protocol::block): GENERATION numbered with
//! Service::generation, RESET (the window goes again with the next INFO), and ESTALE until INFO for a window the
//! client doesn't hold yet.
//!
//! As an init `service` (DRIVER-RESTART.md): a stop flushes every writable client and hands the next run the
//! coprocessor and controller still running, with everything they and the clients hold: the controller's control and
//! window memory and queue state, RTKit's session and buffers (still allowed through their SART entries) and each
//! client's own window. The next run goes on where this one stopped, neither booting nor starting anything (a
//! coprocessor this driver has slept and halted doesn't start again: #293), so every client keeps the window it has
//! mapped and its next request is served; GENERATION reports each run's number, so a client that asks sees the new
//! run. A run started without that handoff (the last run died, or the handoff was refused) serves nothing: it answers
//! GENERATION with its own run's number and RESET as any provider, and everything else, INFO included, with ESTALE, and
//! touches no hardware, as a client still holding the dead run's window must not write
//! through it (#252), and the next boot serves again.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, format, string::String, vec::Vec};
use apple_rtkit::{DmaAllocator, Rtkit};
use dross_abi::{io, vm};
use dross_rt::protocol::block::{self, Geometry, Server};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, pci::DmaBuffer, println, service::Service, sys};
use nvmed::{
    controller::{APPLE_CONTROL_BYTES, APPLE_REGISTER_BYTES, Controller, Hw, Memory},
    partition,
    sart::{self, Sart},
    service::View,
};
use sha2::{Digest, Sha256};
dross_rt::main!(main);

const WINDOW: usize = 1 << 20;
const CPU_CONTROL: u64 = 0x44;
const CPU_RUN: u32 = 1 << 4;
const BOOT_STATUS: u64 = 0x1300;
const BOOT_STATUS_OK: u32 = 0xde71_ce55;
const POWER_ON: u16 = 0x20;
const POWER_QUIESCED: u16 = 0x10;
const POWER_SLEEP: u16 = 0x01;
const IDLE_MS: u64 = 1_000;
/// The handoff's layout, so a run never reads another build's as its own.
/// 3: each client's block server state (whether the client held its window: `block::Server::handoff_state`).
const HANDOFF_VERSION: u64 = 3;
/// RTKit's buffers, as this run allocated or took them: (memory, bus address, bytes). Handed to the next run.
static RTKIT_BUFFERS: dross_rt::Lock<Vec<(Handle, u64, usize)>> = dross_rt::Lock::new(Vec::new());

struct Window {
    at: u64,
}

impl sart::Io for Window {
    fn read32(&self, offset: usize) -> u32 {
        io::read32(self.at + offset as u64)
    }
    fn write32(&self, offset: usize, value: u32) {
        io::write32(self.at + offset as u64, value);
        io::device_fence();
    }
}

/// Coherent physical memory, pinned until reboot: nothing here proves the coprocessor stopped reading it.
fn physical(authority: Handle, bytes: usize) -> Result<DmaBuffer, Error> {
    let size = (bytes as u64).next_multiple_of(16384);
    let (mem, iova) = sys::dma_buffer_create(authority, size)?;
    let ptr = sys::vm_map(mem, 0, size, 0, vm::READ | vm::WRITE)?;
    Ok(DmaBuffer { mem, domain: Handle(0), ptr, iova, len: size as usize })
}

/// A buffer the last run handed over: mapped again here, at the same bus address.
fn kept(mem: Handle, iova: u64, len: usize) -> Result<DmaBuffer, Error> {
    let ptr = sys::vm_map(mem, 0, len as u64, 0, vm::READ | vm::WRITE)?;
    Ok(DmaBuffer { mem, domain: Handle(0), ptr, iova, len })
}

/// RTKit's log, crash and report buffers: physical memory the coprocessor may reach through one SART entry each. A
/// restarted run first gives back the buffers the last run had, whose entries still allow them, so restarts don't use
/// up the SART's sixteen entries or pin more memory.
struct Allowed {
    authority: Handle,
    sart: Sart,
    window: Window,
    kept: Vec<DmaBuffer>,
}

impl DmaAllocator for Allowed {
    fn allocate(&mut self, bytes: usize, _access: u64) -> Result<DmaBuffer, Error> {
        let size = (bytes as u64).next_multiple_of(16384) as usize;
        let buffer = match self.kept.iter().position(|buffer| buffer.len == size) {
            Some(at) => self.kept.remove(at),
            None => physical(self.authority, bytes)?,
        };
        match Sart::find(&self.window, buffer.iova, buffer.len as u64) {
            Some(entry) => println!("ans: SART entry {entry} still allows {:#x}+{:#x}", buffer.iova, buffer.len),
            None => {
                let entry = self.sart.allow(&self.window, buffer.iova, buffer.len as u64).map_err(|error| {
                    println!("ans: SART refused {:#x}+{:#x}: {error:?}", buffer.iova, buffer.len);
                    Error::NoResources
                })?;
                println!("ans: SART entry {entry} allows {:#x}+{:#x}", buffer.iova, buffer.len);
            }
        }
        RTKIT_BUFFERS.with(|kept| kept.push((buffer.mem, buffer.iova, buffer.len)));
        Ok(buffer)
    }
}

/// What the last run handed over, the coprocessor and controller still running: the controller's control and window
/// memory, RTKit's buffers, clients 2 to 4's windows (by number), the controller's queue state and RTKit's session.
struct Taken {
    control: DmaBuffer,
    window: DmaBuffer,
    rtkit: Vec<DmaBuffer>,
    clients: Vec<(u64, DmaBuffer)>,
    /// Each client's server state, by number.
    states: Vec<(u64, [u8; 8])>,
    controller: [u64; nvmed::controller::HANDOVER_WORDS],
}

/// The last run's handoff, up to its RTKit session, which `Rtkit::resume_owned` reads from `reader` after this.
fn take(reader: &mut dross_rt::service::Reader) -> Option<Taken> {
    if reader.u64()? != HANDOFF_VERSION {
        return None;
    }
    let buffer = |reader: &mut dross_rt::service::Reader| -> Option<DmaBuffer> {
        let mem = reader.handle()?;
        let iova = reader.u64()?;
        let len = reader.u64()? as usize;
        kept(mem, iova, len).ok()
    };
    let control = buffer(reader)?;
    let window = buffer(reader)?;
    let rtkit = (0..reader.u64()?).map(|_| buffer(reader)).collect::<Option<Vec<_>>>()?;
    let clients = (0..reader.u64()?).map(|_| Some((reader.u64()?, buffer(reader)?))).collect::<Option<Vec<_>>>()?;
    let states = (0..reader.u64()?).map(|_| Some((reader.u64()?, reader.u64()?.to_le_bytes()))).collect::<Option<Vec<_>>>()?;
    let mut controller = [0u64; nvmed::controller::HANDOVER_WORDS];
    for word in &mut controller {
        *word = reader.u64()?;
    }
    Some(Taken { control, window, rtkit, clients, states, controller })
}

/// Hands the running coprocessor and controller to the next run (`take`), touching neither: no shutdown, no sleep. False
/// if there is nothing to hand over (the controller isn't running, or RTKit has messages queued) or init refused it; the
/// caller then stops the hardware as at exit, and the next run serves nothing.
fn hand_over(run: &Service, controller: &Controller<Ans>, control: &DmaBuffer, window: &DmaBuffer,
             clients: &[(u64, Handle, u64, usize)], states: &[(u64, [u8; 8])]) -> bool {
    let Some(words) = controller.hand_over() else { return false };
    let mut writer = dross_rt::service::Writer::default();
    let put = |writer: &mut dross_rt::service::Writer, mem: Handle, iova: u64, len: usize| {
        writer.handle(mem).u64(iova).u64(len as u64);
    };
    writer.u64(HANDOFF_VERSION);
    put(&mut writer, control.mem, control.iova, control.len);
    put(&mut writer, window.mem, window.iova, window.len);
    let rtkit = RTKIT_BUFFERS.with(|kept| kept.clone());
    writer.u64(rtkit.len() as u64);
    for (mem, iova, len) in rtkit {
        put(&mut writer, mem, iova, len);
    }
    writer.u64(clients.len() as u64);
    for &(n, mem, iova, len) in clients {
        writer.u64(n);
        put(&mut writer, mem, iova, len);
    }
    writer.u64(states.len() as u64);
    for &(n, state) in states {
        writer.u64(n).u64(u64::from_le_bytes(state));
    }
    for word in words {
        writer.u64(word);
    }
    if !controller.hw.rt.hand_over(&mut writer) {
        return false;
    }
    match run.stopped(&writer.bytes, &writer.handles) {
        Ok(()) => true,
        Err(error) => {
            println!("ans: no handoff ({error:?})");
            false
        }
    }
}

/// Bits on `quiet`: the client channels are 1 + their index, init's stop 0 (serve), and these two interrupts.
const NVME_BIT: u64 = 1 << 40;
const MAILBOX_BIT: u64 = 1 << 41;

struct Ans {
    nvme: u64,
    rt: Rtkit,
    /// The one notification this program sleeps on: clients, init's stop, and the interrupts below.
    quiet: Handle,
    /// The NVMe controller's interrupt (completions), if the kernel granted it.
    nvme_irq: Option<Handle>,
    /// The mailbox's recv-not-empty: RTKit has a message. Level, masked by the kernel when it fires; acknowledged
    /// once a pass has drained the inbox, so a message that came meanwhile fires it again.
    mailbox_irq: Option<Handle>,
}

impl Ans {
    /// RTKit's messages, then the mailbox interrupt acknowledged if one fired.
    fn drain(&mut self, bits: u64) {
        self.rt.work();
        if bits & MAILBOX_BIT != 0 && let Some(irq) = self.mailbox_irq {
            let _ = sys::irq_ack(irq);
        }
    }
}

/// An interrupt the kernel granted (`@NAME`, `%NAME` its source), bound to `quiet` as `bit`.
fn bind(boot: &Bootstrap, name: &str, quiet: Handle, bit: u64) -> Option<Handle> {
    let resource = boot.handle(name)?;
    let source = u32::try_from(boot.value_u64(name)?).ok()?;
    sys::irq_bind(resource, source, quiet, bit, 0).ok()
}

impl Hw for Ans {
    fn read32(&self, offset: usize) -> u32 {
        io::read32(self.nvme + offset as u64)
    }
    fn write32(&self, offset: usize, value: u32) {
        io::write32(self.nvme + offset as u64, value);
    }
    fn bar_bytes(&self) -> usize {
        APPLE_REGISTER_BYTES
    }
    fn now_ms(&self) -> u64 {
        sys::clock() / 1_000_000
    }
    fn pause(&mut self, waited_ms: u64, _until_ms: u64) {
        // The coprocessor logs while it works; m1n1 drains its mailbox in every wait.
        self.rt.work();
        match self.nvme_irq {
            // A completion raises it; acknowledged before sleeping, as the controller has read the queue. A lost
            // interrupt costs 10 ms rather than the command.
            Some(irq) => {
                let _ = sys::irq_ack(irq);
                let bits = sys::notify_wait(self.quiet, sys::after_ms(10)).unwrap_or(0);
                if bits & MAILBOX_BIT != 0 {
                    self.drain(bits);
                }
            }
            None if waited_ms < 2 => sys::yield_now(),
            None => {
                let _ = sys::notify_wait(self.quiet, sys::after_ms(1));
            }
        }
    }
    fn interrupts(&self) -> bool {
        self.nvme_irq.is_some()
    }
    fn stop_bus_master(&mut self) -> bool {
        // No bus master to turn off: the controller's disable is what stops command DMA.
        true
    }
}

fn map(boot: &Bootstrap, name: &str) -> Result<u64, Error> {
    let base = boot.value_u64(&format!("{name}-base")).ok_or(Error::InvalidArgs)?;
    let size = boot.value_u64(&format!("{name}-size")).ok_or(Error::InvalidArgs)?;
    let memory = sys::mem_physical(boot.handle(name).ok_or(Error::InvalidArgs)?, base, size)?;
    sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE)
}

fn wait_power(rt: &mut Rtkit, what: &str, ap: u16, iop: u16, ms: u64) -> Result<(), String> {
    let until = sys::after_ms(ms);
    let pause = sys::notify_create().map_err(|e| format!("{e:?}"))?;
    let result = loop {
        if rt.ap == ap && rt.iop == iop {
            break Ok(());
        }
        if sys::clock() >= until {
            break Err(format!("{what}: AP {:#x}, IOP {:#x}", rt.ap, rt.iop));
        }
        rt.work();
        let _ = sys::notify_wait(pause, sys::after_ms(1));
    };
    let _ = sys::close(pause);
    result
}

fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?").trim_end_matches([' ', '\0'])
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads the GPT header block and the four entry blocks after it, and logs what m1n1 read the same way.
fn check(controller: &mut Controller<Ans>) -> Result<String, String> {
    let window = controller.window();
    let block = controller.identity.block_bytes as usize;
    controller.read(1, 1).map_err(|e| format!("LBA 1: {e:?}"))?;
    // SAFETY: the window is this program's mapping, and the controller finished writing it.
    let header = unsafe { core::slice::from_raw_parts(window.cpu, block) }.to_vec();
    if &header[..8] != b"EFI PART" {
        return Err(String::from("no GPT header at LBA 1"));
    }
    let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let bytes = u32::from_le_bytes(header[80..84].try_into().unwrap()) as usize
        * u32::from_le_bytes(header[84..88].try_into().unwrap()) as usize;
    let blocks = bytes.div_ceil(block) as u32;
    if blocks == 0 || blocks as usize * block > window.bytes {
        return Err(String::from("GPT entry array size"));
    }
    controller.read(entries_lba, blocks).map_err(|e| format!("GPT entries: {e:?}"))?;
    // SAFETY: as above.
    let entries = unsafe { core::slice::from_raw_parts(window.cpu, blocks as usize * block) };
    Ok(format!("ans: GPT header sha256 {} entries sha256 {} ({} blocks at LBA {})",
        hex(&Sha256::digest(&header)), hex(&Sha256::digest(entries)), blocks, entries_lba))
}

fn run(boot: &Bootstrap) -> (i32, String) {
    let mut run = Service::from(boot);
    let fail = |what: &str, error: Error| (1, format!("{what}: {error:?}"));
    let (Ok(coprocessor), Ok(nvme), Ok(sart_at)) = (map(boot, "coprocessor"), map(boot, "nvme"), map(boot, "sart")) else {
        return (1, String::from("missing ANS register grants"));
    };
    let Some(authority) = boot.handle("dma") else {
        return (1, String::from("no physical DMA authority"));
    };
    let mailbox = coprocessor + boot.value_u64("mailbox-offset").unwrap_or(0x8000);
    let quiet = match sys::notify_create() {
        Ok(quiet) => quiet,
        Err(error) => return fail("notification", error),
    };
    let memory = |buffer: &DmaBuffer| Memory { cpu: buffer.ptr as *mut u8, bus: buffer.iova, bytes: buffer.len };
    // The interrupts are bound once the coprocessor runs (as #294 did, which booted; #296 bound them before its boot
    // and never came up, cause not yet known).
    let interrupts = || {
        let nvme_irq = bind(boot, "irq", quiet, NVME_BIT);
        let mailbox_irq = bind(boot, "mailbox-irq", quiet, MAILBOX_BIT);
        println!("ans: completions {}, RTKit messages {}", if nvme_irq.is_some() { "by interrupt" } else { "polled" },
            if mailbox_irq.is_some() { "by interrupt" } else { "polled" });
        (nvme_irq, mailbox_irq)
    };
    let mut client_memory: Vec<(u64, Handle, u64, usize)> = Vec::new();
    // The last run's clients' server states (handed over), and this run's at its stop.
    let mut taken_states: Vec<(u64, [u8; 8])> = Vec::new();
    let mut client_states: Vec<(u64, [u8; 8])> = Vec::new();
    let (mut controller, control, window, mut taken_clients) = if run.start() > 1 {
        // A restart: the last run left the coprocessor and controller running and handed both over. Neither is
        // booted, started or written to here; this run goes on where that one stopped.
        let handoff = run.handoff();
        let mut reader = handoff.as_ref().map(dross_rt::service::Reader::new);
        let Some(taken) = reader.as_mut().and_then(take) else { return refuse(boot, &run) };
        let Taken { control, window, mut rtkit, clients, states, controller: words } = taken;
        taken_states = states;
        let window_view = Window { at: sart_at };
        let sart = Sart::new(&window_view);
        let allowed = Allowed { authority, sart, window: Window { at: sart_at }, kept: Vec::new() };
        RTKIT_BUFFERS.with(|kept| kept.extend(rtkit.iter().map(|b| (b.mem, b.iova, b.len))));
        let (nvme_irq, mailbox_irq) = interrupts();
        let Some(rt) = Rtkit::resume_owned(mailbox, Some(Box::new(allowed)), (0, 0), reader.as_mut().unwrap(), |iova, len| {
            rtkit.iter().position(|b| b.iova == iova && b.len == len).map(|at| rtkit.remove(at))
        }) else {
            return refuse(boot, &run);
        };
        // SAFETY: the same memory, at the same bus addresses, the last run's controller used; pinned and mapped here.
        let Some(controller) = (unsafe {
            Controller::resume(Ans { nvme, rt, quiet, nvme_irq, mailbox_irq }, memory(&control), memory(&window), true, &words)
        }) else {
            return refuse(boot, &run);
        };
        println!("ans: run {} took over the running controller ({} RTKit buffers, {} client windows)", run.start(),
            RTKIT_BUFFERS.with(|kept| kept.len()), clients.len());
        (controller, control, window, clients)
    } else {
        if io::read32(coprocessor + CPU_CONTROL) & CPU_RUN != 0 {
            return (1, String::from("ANS coprocessor already running; refusing to take it over"));
        }
        let window_view = Window { at: sart_at };
        let sart = Sart::new(&window_view);
        for index in (0..sart::ENTRIES).filter(|i| sart.protected & 1 << i != 0) {
            let entry = Sart::entry(&window_view, index);
            println!("ans: boot firmware SART entry {index}: {:#x}+{:#x} flags {:#x}", entry.address, entry.bytes, entry.flags);
        }
        let allowed = Allowed { authority, sart, window: Window { at: sart_at }, kept: Vec::new() };
        let mut rt = Rtkit::with_allocator(mailbox, Some(Box::new(allowed)), (0, 0));
        io::write32(coprocessor + CPU_CONTROL, CPU_RUN);
        io::device_fence();
        rt.send(0, (6 << 52) | 0x220);
        if let Err(line) = wait_power(&mut rt, "RTKit start", POWER_ON, POWER_ON, 5_000) {
            return (1, line);
        }
        let until = sys::after_ms(1_000);
        while io::read32(nvme + BOOT_STATUS) != BOOT_STATUS_OK && sys::clock() < until {
            rt.work();
        }
        let (control, window) = match (physical(authority, APPLE_CONTROL_BYTES), physical(authority, WINDOW)) {
            (Ok(control), Ok(window)) => (control, window),
            (Err(error), _) | (_, Err(error)) => return fail("DMA memory", error),
        };
        let (nvme_irq, mailbox_irq) = interrupts();
        // SAFETY: both buffers stay mapped and pinned for the program's life; nothing else writes `control`.
        let mut controller = unsafe { Controller::new_apple(Ans { nvme, rt, quiet, nvme_irq, mailbox_irq }, memory(&control), memory(&window)) };
        if let Err(error) = controller.start() {
            // As at exit: the coprocessor is not left running for a run that won't know it.
            let (_, line) = shut_down(&mut controller, coprocessor);
            return (1, format!("ans: controller start: {error:?}; {line}"));
        }
        (controller, control, window, Vec::new())
    };
    let id = controller.identity;
    println!("ans: {} firmware {}, NVMe {}.{}, namespace {}: {} blocks of {} bytes, at most {} a command, {}",
        text(&id.model), text(&id.firmware), id.version >> 16, id.version >> 8 & 0xff, id.namespace,
        id.blocks, id.block_bytes, id.most_blocks, if id.volatile_cache { "write cache" } else { "no write cache" });
    let mut code = 1;
    let mut stopping = false;
    let line = if boot.value("check") == Some("1") {
        match check(&mut controller) {
            Ok(line) => { code = 0; line }
            Err(line) => line,
        }
    } else {
        match bindings(boot, &mut controller, authority, &window, &mut taken_clients, &taken_states, &mut client_memory, &run) {
            Ok(mut clients) if !clients.is_empty() => {
                stopping = serve(&mut controller, &mut clients, &run);
                client_states = clients.iter().map(|c| (c.n, c.server.handoff_state())).collect();
                code = 0;
                String::from(if stopping { "ans: stop requested" } else { "ans: clients left" })
            }
            Ok(_) => String::from("ans: no block channel"),
            Err(line) => line,
        }
    };
    // Asked to stop: the next run takes the coprocessor and controller over running, as they are. (A coprocessor this
    // driver has put to sleep and halted doesn't start again: #293.)
    if stopping {
        // RTKit hands over only between messages: take what has arrived first.
        controller.hw.rt.work();
    }
    if stopping && hand_over(&run, &controller, &control, &window, &client_memory, &client_states) {
        return (0, format!("{line}; the running controller handed over"));
    }
    let (clean, stopped) = shut_down(&mut controller, coprocessor);
    if !clean {
        code = 1;
    }
    (code, format!("{line}; {stopped}"))
}

/// The controller shut down, the coprocessor quiesced, put to sleep and halted, as at exit. The SART entries stay:
/// buffers are pinned until reboot and a sleeping coprocessor still holds their addresses. (A coprocessor halted
/// here doesn't start again within this boot: #293.) True if all of it was clean, and the line for the log.
fn shut_down(controller: &mut Controller<Ans>, coprocessor: u64) -> (bool, String) {
    let stopped = controller.stop();
    let rt = &mut controller.hw.rt;
    rt.send(0, (0xb << 52) | POWER_QUIESCED as u64);
    let iop = rt.iop;
    let quiesced = wait_power(rt, "AP quiesce", POWER_QUIESCED, iop, 2_000);
    rt.send(0, (6 << 52) | POWER_SLEEP as u64);
    let slept = quiesced.and_then(|()| wait_power(rt, "IOP sleep", POWER_QUIESCED, POWER_SLEEP, 2_000));
    io::write32(coprocessor + CPU_CONTROL, 0);
    io::device_fence();
    (stopped.clean && slept.is_ok(), format!("stopped clean={} quiescent={} tcb_failures={} sleep={}", stopped.clean as u8,
        stopped.quiescent as u8, controller.tcb_failures, slept.as_ref().map_or_else(|e| e.as_str(), |()| "ok")))
}

/// One client: its channel, the partition it may reach, and the server that answers it with its window. A sole client
/// may use the controller's own window; with more than one, each has its own, copied to and from the controller's
/// (private) window around each transfer (nvmed::service::shares_controller_window), so no client can see or change
/// another's data, even while it uses its window between requests.
struct Client {
    /// Its number: 1 for `block`, 2 to 4 for `block2`..`block4`.
    n: u64,
    channel: Handle,
    view: View,
    server: Server,
    gone: bool,
}

/// `buffer`'s memory as a block window.
fn window_of(buffer: &DmaBuffer) -> block::Window {
    // SAFETY: the buffer is mapped and pinned for the program's life; the controller writes it only during a request.
    let bytes = unsafe { core::slice::from_raw_parts_mut(buffer.ptr as *mut u8, buffer.len) };
    block::Window { memory: buffer.mem, bytes }
}

/// The clients named in the bootstrap: `block` with `%partition` and `%writable`, then `block2`..`block4` with numbered
/// keys, which must name a partition.
fn bindings(boot: &Bootstrap, controller: &mut Controller<Ans>, authority: Handle, window: &DmaBuffer,
            taken: &mut Vec<(u64, DmaBuffer)>, states: &[(u64, [u8; 8])], memory: &mut Vec<(u64, Handle, u64, usize)>,
            run: &Service)
    -> Result<Vec<Client>, String> {
    let mut clients = Vec::new();
    let key_of = |n: usize, name: &str| if n == 1 { String::from(name) } else { format!("{name}{n}") };
    // With more than one client, none gets the controller's own window: it is every copy's staging (nvmed::service).
    let bound = (1..=4).filter(|&n| boot.handle(&key_of(n, "block")).is_some()).count();
    let share = nvmed::service::shares_controller_window(bound);
    for n in 1..=4 {
        let key = |name: &str| key_of(n, name);
        let Some(channel) = boot.handle(&key("block")) else { continue };
        let writable = boot.value(&key("writable")) == Some("1");
        let text = boot.value(&key("partition"));
        let range = match text.map(|text| partition::guid(text).ok_or(text)) {
            None if n > 1 => return Err(format!("ans: block{n} needs %partition{n}")),
            None if writable => return Err(String::from("ans: %writable=1 needs %partition")),
            None => None,
            Some(Err(text)) => return Err(format!("ans: not a GUID: {text}")),
            Some(Ok(unique)) => Some(partition::bind(controller, &unique)
                .map_err(|error| format!("ans: partition {}: {error:?}", text.unwrap_or("")))?),
        };
        if let Some(range) = range {
            println!("ans: {} serves partition {} at block {} ({} blocks){}", key("block"), text.unwrap_or(""), range.first,
                range.blocks, if writable { ", writable" } else { "" });
        }
        // A restarted run only gets here with the last run's handoff: the controller's window is the one client 1
        // already holds, and so is any client window handed over.
        let (window, handed_over) = if n == 1 && share {
            (window_of(window), run.start() > 1)
        } else {
            // The last run's window for this client, which it may still have mapped, else a new one.
            let (buffer, handed_over) = match taken.iter().position(|(m, _)| *m == n as u64) {
                Some(at) => (taken.remove(at).1, true),
                None => (physical(authority, WINDOW).map_err(|error| format!("ans: client window: {error:?}"))?, false),
            };
            memory.push((n as u64, buffer.mem, buffer.iova, buffer.len));
            (window_of(&buffer), handed_over)
        };
        let view = View { writable: writable && range.is_some(), range, last_error: None, slow: None };
        // A window handed over is served at once only if the last run's client held it (its state says so).
        let server = if handed_over {
            let state = states.iter().find(|(m, _)| *m == n as u64).map_or(&[][..], |(_, state)| &state[..]);
            Server::resumed(window, run, state)
        } else {
            Server::new(window, run)
        };
        // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent.
        let _ = server.announce(channel);
        println!("ans: {} run {}, generation {:#x}{}", key("block"), run.start(), server.generation(),
            if handed_over { ", window handed over" } else { "" });
        clients.push(Client { n: n as u64, channel, view, server, gone: false });
    }
    Ok(clients)
}

/// Answers block requests until every client has gone or init asks this run to stop, as nvmed does for one. A stop
/// flushes the writable clients first. True if it ended for a stop.
fn serve(controller: &mut Controller<Ans>, clients: &mut [Client], run: &Service) -> bool {
    // The controller's notification, which its interrupts also raise: one wait for clients, init and the hardware.
    let wake = controller.hw.quiet;
    for (index, client) in clients.iter().enumerate() {
        if sys::channel_bind(client.channel, wake, 1 + index as u64).is_err() {
            return false;
        }
    }
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 0);
    }
    loop {
        if run.stop_requested() {
            let writable = clients.iter().any(|client| client.view.writable);
            let flushed = if writable { controller.flush() } else { Ok(()) };
            println!("ans: stop requested; flush {}", match flushed { Ok(()) => "ok", Err(_) => "failed" });
            return true;
        }
        let mut busy = false;
        for client in clients.iter_mut().filter(|client| !client.gone) {
            match client.server.answer_next(&mut client.view.on(controller), client.channel) {
                Ok(true) => busy = true,
                Ok(false) => {}
                Err(_) => client.gone = true,
            }
            if let Some(error) = client.view.last_error.take() {
                println!("ans: a request failed: {error:?}");
            }
        }
        if clients.iter().all(|client| client.gone) {
            return false;
        }
        if !busy {
            controller.hw.drain(0);
            if let Err(error) = controller.check() {
                println!("ans: controller failed: {error:?}");
            }
            // With the mailbox interrupt, RTKit's messages wake this; IDLE_MS is only the controller check's backstop.
            let bits = sys::notify_wait(wake, sys::after_ms(IDLE_MS)).unwrap_or(0);
            if bits & MAILBOX_BIT != 0 {
                controller.hw.drain(bits);
            }
        }
    }
}

/// A restarted run's disk: there is none, and every request that would need one answers ESTALE.
struct Gone;

impl block::Device for Gone {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        Err(block::ESTALE)
    }
    // The server refuses these before INFO, which never succeeds.
    fn read(&mut self, _: u64, _: &mut [u8]) -> i64 {
        block::ESTALE
    }
    fn write(&mut self, _: u64, _: &[u8]) -> i64 {
        block::ESTALE
    }
    fn flush(&mut self) -> i64 {
        block::ESTALE
    }
}

/// A restarted run without a handoff: no hardware, ESTALE to every request but GENERATION and RESET, until init asks it
/// to stop.
fn refuse(boot: &Bootstrap, run: &Service) -> (i32, String) {
    println!("ans: run {} serves nothing: the last run handed nothing over, so its clients' windows can't be kept; \
        restart the machine to use the internal SSD again", run.start());
    let Ok(wake) = sys::notify_create() else { return (1, String::from("ans: notification")) };
    let mut clients = Vec::new();
    for n in 1..=4 {
        let Some(channel) = boot.handle(&if n == 1 { String::from("block") } else { format!("block{n}") }) else { continue };
        // A page no client is ever sent: INFO never succeeds.
        let window = match block::Window::new(4096) {
            Ok(window) => window,
            Err(error) => return (1, format!("ans: window: {error:?}")),
        };
        let _ = sys::channel_bind(channel, wake, n);
        let server = Server::new(window, run);
        // A client may be waiting on an answer the dead run never sent.
        let _ = server.announce(channel);
        clients.push((channel, server));
    }
    if let Some(stop) = run.stop_channel() {
        let _ = sys::channel_bind(stop, wake, 0);
    }
    let mut answered = 0u64;
    while !run.stop_requested() {
        for (channel, server) in &mut clients {
            while let Ok(true) = server.answer_next(&mut Gone, *channel) {
                answered += 1;
            }
        }
        let _ = sys::notify_wait(wake, sys::after_ms(IDLE_MS));
    }
    (0, format!("ans: run {} stopped; answered {answered} requests without a disk", run.start()))
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("apple-ans bootstrap");
    let (code, line) = run(&boot);
    println!("{line}");
    code
}
