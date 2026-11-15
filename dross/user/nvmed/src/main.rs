//! nvmed: an NVMe controller for fsd. It owns the first NVMe function that `pci` offers: pcid on x86, with an IOMMU domain
//! and MSI-X; on RV64 a function broker supplies coherent physical DMA and optional shared MSI-X.
//! Read-only unless started with `%writable=1`. Nothing starts it on its own: init.conf or a supervisor names it.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String};
use dross_abi::rights;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    pci::{Device, DmaBuffer, DmaSpace, IrqEvent, Mmio, Pci, bdf_string},
    println, service, sys,
};
use nvmed::{
    controller::{CLASS, CONTROL_BYTES, Controller, Hw, Memory},
    service::{Reply, Service},
};
dross_rt::main!(main);

const WINDOW: usize = 1 << 20;
const ESTALE: i64 = -116;
const PCI_MS: u64 = 5_000;
const COMMAND: u16 = 4;
const COMMAND_MEMORY: u32 = 1 << 1;
const COMMAND_MASTER: u32 = 1 << 2;
const COMMAND_NO_INTX: u32 = 1 << 10;
/// How long a polled wait spins before it sleeps: most commands finish sooner.
const SPIN_MS: u64 = 2;
/// How long to wait with nothing to do before looking at the controller again.
const IDLE_MS: u64 = 1_000;

struct Function {
    device: Device,
    bar: Mmio,
    irq: Option<IrqEvent>,
    quiet: Handle,
    irq_events: u64,
}

impl Hw for Function {
    fn read32(&self, offset: usize) -> u32 {
        self.bar.read32(offset)
    }
    fn write32(&self, offset: usize, value: u32) {
        self.bar.write32(offset, value);
    }
    fn bar_bytes(&self) -> usize {
        self.bar.len()
    }
    fn now_ms(&self) -> u64 {
        sys::clock() / 1_000_000
    }
    fn pause(&mut self, waited_ms: u64, _until_ms: u64) {
        // A lost interrupt costs 10 ms rather than the command.
        if let Some(irq) = &self.irq {
            if irq.wait(sys::after_ms(10)).is_ok_and(|bits| bits & 1 != 0) { self.irq_events += 1; }
        } else if waited_ms < SPIN_MS {
            sys::yield_now();
        } else {
            let _ = sys::notify_wait(self.quiet, sys::after_ms(1));
        }
    }
    fn interrupts(&self) -> bool {
        self.irq.is_some()
    }
    fn stop_bus_master(&mut self) -> bool {
        let Ok(command) = self.device.config_read(COMMAND, 2) else {
            return false;
        };
        if command == 0xffff || self.device.config_write(COMMAND, 2, command & !COMMAND_MASTER).is_err() {
            return false;
        }
        self.device.config_read(COMMAND, 2).is_ok_and(|command| command != 0xffff && command & COMMAND_MASTER == 0)
    }
}

fn dma_space(device: &Device, boot: &Bootstrap) -> Result<DmaSpace, Error> {
    #[cfg(target_arch = "riscv64")]
    if let Some(authority) = boot.handle("resource/dma-physical") {
        // SAFETY: this program owns the bus master, and reclaims only after `Controller::stop` has proved it quiet.
        return Ok(unsafe { DmaSpace::trusted_physical(authority) });
    }
    let _ = boot;
    device.dma_space()
}

/// # Safety
/// The controller has been shown quiescent.
unsafe fn reclaim(space: &mut DmaSpace, buffers: [&DmaBuffer; 2]) -> bool {
    #[cfg(target_arch = "riscv64")]
    {
        let _ = buffers;
        // SAFETY: as this function requires.
        unsafe { space.reclaim_physical_quiescent() }.is_ok()
    }
    #[cfg(not(target_arch = "riscv64"))]
    {
        let domain = space.domain();
        let mut all = true;
        for buffer in buffers {
            all &= sys::dma_unmap(domain, buffer.iova, buffer.len as u64).is_ok();
            all &= sys::vm_unmap(buffer.ptr, buffer.len as u64).is_ok();
            all &= sys::close(buffer.mem).is_ok();
        }
        all
    }
}

fn memory(buffer: &DmaBuffer) -> Memory {
    Memory { cpu: buffer.ptr as *mut u8, bus: buffer.iova, bytes: buffer.len }
}

fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?").trim_end_matches([' ', '\0'])
}

/// One run: the exit code, and a line for the log and `report`.
fn run(boot: &Bootstrap) -> (i32, String) {
    let fail = |what: &str, error: Error| (1, format!("{what}: {error:?}"));
    let Some(pci) = boot.handle("pci") else {
        return (1, String::from("no PCI channel"));
    };
    let Some(block) = boot.handle("block") else {
        return (1, String::from("no block channel"));
    };
    let pci = Pci::with_timeout(pci, PCI_MS);
    let bdf = match pci.find_class(CLASS) {
        Ok(bdf) => bdf,
        Err(Error::NotFound) => return (1, String::from("no NVMe controller")),
        Err(error) => return fail("finding a controller", error),
    };
    let device = match pci.open(bdf) {
        Ok(device) => device,
        Err(error) => return fail("opening it", error),
    };
    let bar = match device.map_bar(0) {
        Ok(bar) => bar,
        Err(error) => return fail("mapping its registers", error),
    };
    let setup = (|| {
        let quiet = sys::notify_create()?;
        let wake = sys::notify_create()?;
        sys::channel_bind(block, wake, 1)?;
        // Under a `service` line, init's stop request ends `serve`; the stop below quiesces the controller.
        if let Some(stop) = service::Service::from(boot).stop_channel() {
            sys::channel_bind(stop, wake, 2)?;
        }
        let mut space = dma_space(&device, boot)?;
        let control = space.alloc(CONTROL_BYTES)?;
        let window = space.alloc(WINDOW)?;
        Ok::<_, Error>((quiet, wake, space, control, window))
    })();
    let (quiet, wake, mut space, control, window) = match setup {
        Ok(setup) => setup,
        Err(error) => return fail("setting up", error),
    };
    let command = match device.config_read(COMMAND, 2) {
        Ok(command) => command,
        Err(error) => return fail("reading its command register", error),
    };
    if let Err(error) = device.config_write(COMMAND, 2, command | COMMAND_MEMORY | COMMAND_MASTER | COMMAND_NO_INTX) {
        return fail("enabling it", error);
    }
    let irq = device.enable_msi(quiet, 1).ok();
    let writable = boot.value("writable") == Some("1");
    let function = Function { device, bar, irq, quiet, irq_events: 0 };
    // SAFETY: both buffers stay mapped until `reclaim`, which follows a quiescent stop.
    let mut controller = unsafe { Controller::new(function, memory(&control), memory(&window)) };
    let started = controller.start();
    if started.is_ok() {
        let id = controller.identity;
        println!(
            "{} {} {} firmware {}, NVMe {}.{}, namespace {}: {} blocks of {} bytes, at most {} a command, {}{}, {}",
            bdf_string(bdf),
            text(&id.model),
            text(&id.serial),
            text(&id.firmware),
            id.version >> 16,
            id.version >> 8 & 0xff,
            id.namespace,
            id.blocks,
            id.block_bytes,
            id.most_blocks,
            if id.volatile_cache { "write cache" } else { "no write cache" },
            if id.write_protected { ", write protected" } else { "" },
            if controller.hw.irq.is_some() { "MSI" } else { "polled" },
        );
        serve(&mut controller, block, wake, window.mem, writable, &service::Service::from(boot));
    }
    let stopped = controller.stop();
    println!("nvmed: completion IRQ events {}", controller.hw.irq_events);
    if controller.hw.irq.is_some() {
        let _ = controller.hw.device.disable_irqs();
    }
    // SAFETY: only when shown quiescent. Otherwise the kernel holds this memory until reboot, which is the safe failure.
    let reclaimed = stopped.quiescent && unsafe { reclaim(&mut space, [&control, &window]) };
    let line = format!("stopped clean={} quiescent={} reclaimed={}", stopped.clean as u8, stopped.quiescent as u8, reclaimed as u8);
    if let Err(error) = started {
        return (1, format!("{error:?}; {line}"));
    }
    (if stopped.clean && reclaimed { 0 } else { 1 }, line)
}

/// Answers requests until the client goes. A controller that fails meanwhile answers with errors, and shows in the stop.
fn serve(controller: &mut Controller<Function>, block: Handle, wake: Handle, window: Handle, writable: bool, run: &service::Service) {
    let mut service = Service { writable, range: None, last_error: None };
    let mut shared = false;
    // A restarted run's window is new memory (pcid released the last run's domain): a client that may still map the
    // old one gets ESTALE for READ, WRITE and FLUSH until its INFO takes this run's (user/fsd/README.md, "Block
    // channel"). GENERATION is numbered above every earlier run's.
    let mut stale = run.start() > 1;
    let generation = run.generation(1);
    // The last run may have taken a request and never answered it (a crash): ESTALE unasked, so a client waiting for
    // that answer goes on. A client that wasn't waiting takes it as a stray before its next request (fsd `strays`).
    if stale && sys::channel_write(block, &ESTALE.to_le_bytes(), &[]).is_err() {
        return;
    }
    let mut request = [0u8; 16];
    let mut failed = false;
    loop {
        if run.stop_requested() {
            println!("nvmed: stop requested (run {})", run.start());
            return;
        }
        let length = match sys::channel_read(block, &mut request, &mut [], 0) {
            Ok((length, _)) => length,
            Err(Error::TimedOut | Error::ShouldWait) => {
                if !failed && let Err(error) = controller.check() {
                    println!("controller failed: {error:?}");
                    failed = true;
                }
                let _ = sys::notify_wait(wake, sys::after_ms(IDLE_MS));
                continue;
            }
            Err(_) => return,
        };
        // A new run of the client (fsd after a crash): what came before this is answered, so answer RESET and send
        // the window again with the next INFO.
        if let Some(nonce) = dross_rt::protocol::block::reset_nonce(&request[..length]) {
            shared = false;
            if sys::channel_write(block, &dross_rt::protocol::block::reset_reply(nonce), &[]).is_err() {
                return;
            }
            continue;
        }
        if length == 1 && request[0] == 4 {
            let mut reply = [0u8; 16];
            reply[8..16].copy_from_slice(&generation.to_le_bytes());
            if sys::channel_write(block, &reply, &[]).is_err() { return; }
            continue;
        }
        if stale && matches!((length, request[0]), (13, 1 | 2) | (1, 3)) {
            if sys::channel_write(block, &ESTALE.to_le_bytes(), &[]).is_err() { return; }
            continue;
        }
        let sent = match service.answer(controller, &request[..length]) {
            Reply::Info { block_bytes, blocks } => {
                let mut reply = [0u8; 20];
                reply[8..12].copy_from_slice(&block_bytes.to_le_bytes());
                reply[12..20].copy_from_slice(&blocks.to_le_bytes());
                if shared {
                    sys::channel_write(block, &reply, &[])
                } else {
                    let copy = sys::dup(window, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER);
                    copy.and_then(|copy| {
                        sys::channel_write(block, &reply, &[copy]).inspect_err(|_| {
                            let _ = sys::close(copy);
                        })
                    })
                    .inspect(|()| (shared, stale) = (true, false))
                }
            }
            Reply::Status(status) => sys::channel_write(block, &status.to_le_bytes(), &[]),
        };
        if let Some(error) = service.last_error.take() {
            println!("request {} failed: {error:?}", request[0]);
            failed = true;
        }
        if sent.is_err() {
            return;
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("nvmed bootstrap");
    let (code, line) = run(&boot);
    println!("{line}");
    if let Some(report) = boot.handle("report") {
        let _ = sys::channel_write(report, line.as_bytes(), &[]);
    }
    code
}
