// SPDX-License-Identifier: GPL-2.0-or-later
//! apple-ans: the M2's internal SSD (ANS2) behind fsd's block protocol. Read-only unless `%writable=1`.
//!
//! Boots the storage coprocessor with RTKit, its log buffers allowed through SART, then drives the NVMe side with
//! nvmed's ANS2 controller. The coprocessor must be stopped when this starts, as iBoot leaves it. At exit the
//! controller shuts down, the coprocessor sleeps and stops, and the SART entries this program added are removed.
//! References: m1n1 cf37927d src/nvme.c, rtkit.c, sart.c; Linux drivers/nvme/host/apple.c.
//!
//! `%check=1` reads the GPT header and entry blocks, logs their SHA-256, and exits without serving.
//! `%partition=GUID` serves only that partition, which must be of the Linux filesystem type, as the whole device.
//! `%writable=1` needs it: this driver never writes outside one named dross partition.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, format, string::String};
use apple_rtkit::{DmaAllocator, Rtkit};
use dross_abi::{io, rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, pci::DmaBuffer, println, sys};
use nvmed::{
    controller::{APPLE_CONTROL_BYTES, APPLE_REGISTER_BYTES, Controller, Hw, Memory},
    partition,
    sart::{self, Sart},
    service::{Reply, Service},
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

/// RTKit's log, crash and report buffers: physical memory the coprocessor may reach through one SART entry each.
struct Allowed {
    authority: Handle,
    sart: Sart,
    window: Window,
}

impl DmaAllocator for Allowed {
    fn allocate(&mut self, bytes: usize, _access: u64) -> Result<DmaBuffer, Error> {
        let buffer = physical(self.authority, bytes)?;
        let entry = self.sart.allow(&self.window, buffer.iova, buffer.len as u64).map_err(|error| {
            println!("ans: SART refused {:#x}+{:#x}: {error:?}", buffer.iova, buffer.len);
            Error::NoResources
        })?;
        println!("ans: SART entry {entry} allows {:#x}+{:#x}", buffer.iova, buffer.len);
        Ok(buffer)
    }
}

struct Ans {
    nvme: u64,
    rt: Rtkit,
    quiet: Handle,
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
        if waited_ms < 2 {
            sys::yield_now();
        } else {
            let _ = sys::notify_wait(self.quiet, sys::after_ms(1));
        }
    }
    fn interrupts(&self) -> bool {
        false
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
    let fail = |what: &str, error: Error| (1, format!("{what}: {error:?}"));
    let (Ok(coprocessor), Ok(nvme), Ok(sart_at)) = (map(boot, "coprocessor"), map(boot, "nvme"), map(boot, "sart")) else {
        return (1, String::from("missing ANS register grants"));
    };
    let Some(authority) = boot.handle("dma") else {
        return (1, String::from("no physical DMA authority"));
    };
    let mailbox = coprocessor + boot.value_u64("mailbox-offset").unwrap_or(0x8000);
    if io::read32(coprocessor + CPU_CONTROL) & CPU_RUN != 0 {
        return (1, String::from("ANS coprocessor already running; refusing to take it over"));
    }
    let window = Window { at: sart_at };
    let sart = Sart::new(&window);
    for index in (0..sart::ENTRIES).filter(|i| sart.protected & 1 << i != 0) {
        let entry = Sart::entry(&window, index);
        println!("ans: boot firmware SART entry {index}: {:#x}+{:#x} flags {:#x}", entry.address, entry.bytes, entry.flags);
    }
    let allowed = Allowed { authority, sart, window: Window { at: sart_at } };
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
    let quiet = match sys::notify_create() {
        Ok(quiet) => quiet,
        Err(error) => return fail("notification", error),
    };
    let (control, window) = match (physical(authority, APPLE_CONTROL_BYTES), physical(authority, WINDOW)) {
        (Ok(control), Ok(window)) => (control, window),
        (Err(error), _) | (_, Err(error)) => return fail("DMA memory", error),
    };
    let memory = |buffer: &DmaBuffer| Memory { cpu: buffer.ptr as *mut u8, bus: buffer.iova, bytes: buffer.len };
    // SAFETY: both buffers stay mapped and pinned for the program's life; nothing else writes `control`.
    let mut controller = unsafe { Controller::new_apple(Ans { nvme, rt, quiet }, memory(&control), memory(&window)) };
    let started = controller.start();
    let mut code = 1;
    let mut line = match started {
        Ok(()) => {
            let id = controller.identity;
            println!("ans: {} firmware {}, NVMe {}.{}, namespace {}: {} blocks of {} bytes, at most {} a command, {}",
                text(&id.model), text(&id.firmware), id.version >> 16, id.version >> 8 & 0xff, id.namespace,
                id.blocks, id.block_bytes, id.most_blocks, if id.volatile_cache { "write cache" } else { "no write cache" });
            if boot.value("check") == Some("1") {
                match check(&mut controller) {
                    Ok(line) => { code = 0; line }
                    Err(line) => line,
                }
            } else if let Some(block) = boot.handle("block") {
                let writable = boot.value("writable") == Some("1");
                let range = match boot.value("partition").map(|text| partition::guid(text).ok_or(text)) {
                    None => Ok(None),
                    Some(Err(text)) => Err(format!("ans: not a GUID: {text}")),
                    Some(Ok(unique)) => partition::bind(&mut controller, &unique).map(Some)
                        .map_err(|error| format!("ans: partition {}: {error:?}", boot.value("partition").unwrap_or(""))),
                };
                match range {
                    Ok(None) if writable => String::from("ans: %writable=1 needs %partition"),
                    Ok(range) => {
                        if let Some(range) = range {
                            println!("ans: serving partition at block {} ({} blocks){}", range.first, range.blocks,
                                if writable { ", writable" } else { "" });
                        }
                        serve(&mut controller, block, window.mem, writable, range);
                        code = 0;
                        String::from("ans: client left")
                    }
                    Err(line) => line,
                }
            } else {
                String::from("ans: no block channel")
            }
        }
        Err(error) => format!("ans: controller start: {error:?}"),
    };
    let stopped = controller.stop();
    let rt = &mut controller.hw.rt;
    rt.send(0, (0xb << 52) | POWER_QUIESCED as u64);
    let iop = rt.iop;
    let quiesced = wait_power(rt, "AP quiesce", POWER_QUIESCED, iop, 2_000);
    rt.send(0, (6 << 52) | POWER_SLEEP as u64);
    let slept = quiesced.and_then(|()| wait_power(rt, "IOP sleep", POWER_QUIESCED, POWER_SLEEP, 2_000));
    io::write32(coprocessor + CPU_CONTROL, 0);
    io::device_fence();
    line = format!("{line}; stopped clean={} quiescent={} tcb_failures={} sleep={}", stopped.clean as u8,
        stopped.quiescent as u8, controller.tcb_failures, slept.as_ref().map_or_else(|e| e.as_str(), |()| "ok"));
    if !stopped.clean || slept.is_err() {
        code = 1;
    }
    // The SART entries stay: buffers are pinned until reboot and a sleeping coprocessor still holds their addresses.
    (code, line)
}

/// Answers block requests until the client goes, as nvmed does.
fn serve(controller: &mut Controller<Ans>, block: Handle, window: Handle, writable: bool, range: Option<partition::Range>) {
    let mut service = Service { writable: writable && range.is_some(), range, last_error: None };
    let mut shared = false;
    let mut request = [0u8; 16];
    let Ok(wake) = sys::notify_create() else { return };
    if sys::channel_bind(block, wake, 1).is_err() {
        return;
    }
    loop {
        let length = match sys::channel_read(block, &mut request, &mut [], 0) {
            Ok((length, _)) => length,
            Err(Error::TimedOut | Error::ShouldWait) => {
                controller.hw.rt.work();
                if let Err(error) = controller.check() {
                    println!("ans: controller failed: {error:?}");
                }
                let _ = sys::notify_wait(wake, sys::after_ms(IDLE_MS));
                continue;
            }
            Err(_) => return,
        };
        let sent = match service.answer(controller, &request[..length]) {
            Reply::Info { block_bytes, blocks } => {
                let mut reply = [0u8; 20];
                reply[8..12].copy_from_slice(&block_bytes.to_le_bytes());
                reply[12..20].copy_from_slice(&blocks.to_le_bytes());
                if shared {
                    sys::channel_write(block, &reply, &[])
                } else {
                    sys::dup(window, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER)
                        .and_then(|copy| sys::channel_write(block, &reply, &[copy]).inspect_err(|_| { let _ = sys::close(copy); }))
                        .inspect(|()| shared = true)
                }
            }
            Reply::Status(status) => sys::channel_write(block, &status.to_le_bytes(), &[]),
        };
        if let Some(error) = service.last_error.take() {
            println!("ans: request {} failed: {error:?}", request[0]);
        }
        if sent.is_err() {
            return;
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("apple-ans bootstrap");
    let (code, line) = run(&boot);
    println!("{line}");
    code
}
