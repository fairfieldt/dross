//! Separate cold observer: at most two command-word writes, then READ-only MMIO.
//! Not the original read-only122 fixture. No readiness or power authority.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../command_guard.rs"]
mod command_guard;

use alloc::vec::Vec;
use deck_hdacheck::memory_observe::{self, Command, Facts, Observer, Stage};
use deck_hdacheck::{Error, Inventory, Reader, Register, Result};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    pci::{INFO_LEN, Info, Request, op},
    println, sys,
};

dross_rt::main!(main);

/// Deliberately narrower than Device: only the typed04/width2/0400-or0402 store.
/// No generic register write, IRQ, DMA, codec, reset or PMCSR operation.
/// All replies bounded; the quiet duplicate keeps pcid's owner index alive even
/// after a reply timeout makes the active endpoint permanently unusable.
struct Owner {
    active: Option<Handle>,
    _quiet: Handle,
    memory: Option<Handle>,
    base: Option<u64>,
    stopped: bool,
    writes: u8,
}
impl Owner {
    fn call(&mut self, request: Request) -> Result<(Vec<u8>, Vec<Handle>)> {
        if self.stopped {
            return Err(Error::Transport);
        }
        let command_write = request.op == op::CONFIG_WRITE
            && command_guard::write_allowed(
                request.bdf,
                request.a,
                request.b,
                request.c,
                self.writes,
            );
        if !matches!(
            request.op,
            op::LIST | op::OPEN | op::CONFIG_READ | op::MAP_BAR
        ) && !command_write
        {
            self.stopped = true;
            return Err(Error::Transport);
        }
        if command_write {
            self.writes += 1;
        }
        let active = self.active.ok_or(Error::Transport)?;
        sys::channel_write(active, &request.encode(), &[]).map_err(|_| Error::Transport)?;
        let mut bytes = alloc::vec![0u8;64*1024];
        let mut handles = [Handle(0); 4];
        let reply = sys::channel_read(active, &mut bytes, &mut handles, sys::after_ms(1000));
        let (n, count) = match reply {
            Ok(v) => v,
            Err(e) => {
                // No transaction IDs: stop all further traffic after uncertainty.
                self.active = None;
                let _ = sys::close(active);
                return Err(if e == dross_abi::Error::TimedOut {
                    Error::Timeout
                } else {
                    Error::Transport
                });
            }
        };
        if n < 16 || i64::from_le_bytes(bytes[..8].try_into().unwrap()) != 0 {
            for h in &handles[..count] {
                let _ = sys::close(*h);
            }
            return Err(Error::Transport);
        }
        bytes.truncate(n);
        Ok((bytes, handles[..count].to_vec()))
    }
    fn no_handles(&mut self, request: Request) -> Result<Vec<u8>> {
        let (bytes, handles) = self.call(request)?;
        if !handles.is_empty() {
            for h in handles {
                let _ = sys::close(h);
            }
            return Err(Error::Transport);
        }
        Ok(bytes)
    }
}
impl Reader for Owner {
    fn config(&mut self, at: u16, width: u8) -> Result<u32> {
        let bytes = self.no_handles(Request {
            op: op::CONFIG_READ,
            bdf: deck_hdacheck::BDF as u32,
            a: at as u64,
            b: width as u64,
            c: 0,
        })?;
        if bytes.len() != 16 {
            return Err(Error::Transport);
        }
        Ok(u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as u32)
    }
    fn map_read_only(&mut self, base: u64, size: usize) -> Result<()> {
        if base & 0xfff != 0 || size != deck_hdacheck::BAR_BYTES || self.memory.is_some() {
            return Err(Error::Bar);
        }
        let (bytes, handles) = self.call(Request {
            op: op::MAP_BAR,
            bdf: deck_hdacheck::BDF as u32,
            ..Default::default()
        })?;
        if bytes.len() != 16 || handles.len() != 1 {
            for h in handles {
                let _ = sys::close(h);
            }
            return Err(Error::Transport);
        }
        // Retain memory even if later sizing/mapping fails. Only READ is mapped.
        let memory = handles[0];
        self.memory = Some(memory);
        if sys::mem_size(memory).map_err(|_| Error::Transport)? != size as u64 {
            return Err(Error::Bar);
        }
        self.base = Some(
            sys::vm_map(memory, 0, size as u64, 0, dross_abi::vm::READ)
                .map_err(|_| Error::Transport)?,
        );
        println!(
            "deck-hda-mmio-observe: 0401 BAR0 read-only mapped {base:#x}/{size:#x}; no DMA/IRQ allocation"
        );
        Ok(())
    }
    fn mmio(&mut self, at: usize, width: u8) -> Result<u32> {
        if self.stopped {
            return Err(Error::Transport);
        }
        if at
            .checked_add(width as usize)
            .is_none_or(|end| end > deck_hdacheck::BAR_BYTES)
            || ![1, 2, 4].contains(&width)
            || !at.is_multiple_of(width as usize)
        {
            return Err(Error::Bar);
        }
        let ptr = (self.base.ok_or(Error::Bar)? + at as u64) as *const u8;
        // SAFETY: qualified, aligned, bounded READ-only mapping. The policy
        // rechecks D0/MSE before each read; scheduling excludes GPU PM races.
        Ok(unsafe {
            match width {
                1 => ptr.read_volatile() as u32,
                2 => ptr.cast::<u16>().read_volatile() as u32,
                4 => ptr.cast::<u32>().read_volatile(),
                _ => return Err(Error::Bar),
            }
        })
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn observed(&mut self, register: Register, value: u32) {
        println!("deck-hda-mmio-observe: 0401 {register:?}={value:#010x}");
    }
}

impl Observer for Owner {
    fn command(&mut self, command: Command) -> Result<()> {
        let value = command.value();
        let result = (|| {
            let bytes = self.no_handles(Request {
                op: op::CONFIG_WRITE,
                bdf: 0x0401,
                a: 4,
                b: 2,
                c: value as u64,
            })?;
            if !command_guard::reply_ok(&bytes) {
                return Err(Error::Transport);
            }
            Ok(())
        })();
        if result.is_err() {
            self.stopped = true;
        }
        result
    }
    fn stop(&mut self) {
        self.stopped = true;
    }
    fn stage(&mut self, stage: Stage, facts: Option<Facts>) {
        let planned = match stage {
            Stage::MaskRequested => Some(0x400u16),
            Stage::MemoryRequested => Some(0x402u16),
            _ => None,
        };
        if let Some(value) = planned {
            println!(
                "deck-hda-mmio-observe: planned PCI CONFIG_WRITE 0401 offset04 width2 value={value:#06x}; guards before dispatch, BME0 required"
            );
        }
        println!("deck-hda-mmio-observe: PCI decode observation {stage:?} {facts:?}");
    }
}

fn retained(owner: Owner) -> ! {
    // No deliberate exit/release, Drop cleanup, ready protocol or later polling.
    // Parent must keep this process/connection alive until planned full reset;
    // pcid's EOF cleanup after external death is not a validated recovery path.
    let _retained = owner;
    println!(
        "deck-hda-mmio-observe: retaining lease/mapping until reset; no inactivity or S3 authority"
    );
    match sys::notify_create() {
        Ok(n) => loop {
            let _ = sys::notify_wait(n, dross_rt::FOREVER);
        },
        Err(_) => loop {
            sys::yield_now();
        },
    }
}
fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("deck-hda-mmio-observe: bootstrap failed {e:?}");
            return 1;
        }
    };
    let _ = sys::close(handle);
    let Some(active) = bootstrap.handle("pci") else {
        println!("deck-hda-mmio-observe: pci required");
        return 1;
    };
    let quiet = match sys::dup(active, dross_abi::rights::ALL) {
        Ok(h) => h,
        Err(e) => {
            println!("deck-hda-mmio-observe: retain failed {e:?}");
            return 1;
        }
    };
    let mut owner = Owner {
        active: Some(active),
        _quiet: quiet,
        memory: None,
        base: None,
        stopped: false,
        writes: 0,
    };
    // Every path after this point retains the endpoint. In particular an OPEN
    // reply timeout can mean the server assigned the lease before reply loss.
    let result = (|| -> core::result::Result<(), memory_observe::Refusal> {
        let inventory = owner.no_handles(Request {
            op: op::LIST,
            ..Default::default()
        })?;
        if !(inventory.len() - 16).is_multiple_of(INFO_LEN) {
            return Err(Error::Transport.into());
        }
        let mut found = None;
        for bytes in inventory[16..].as_chunks::<INFO_LEN>().0 {
            let info = Info::decode(bytes).ok_or(Error::Transport)?;
            if info.bdf == deck_hdacheck::BDF && found.replace(info).is_some() {
                return Err(Error::Identity.into());
            }
        }
        let info = found.ok_or(Error::Identity)?;
        let identity = Inventory {
            bdf: info.bdf,
            vendor: info.vendor,
            device: info.device,
            class: info.class,
            bar_base: info.bars[0].phys,
            bar_size: info.bars[0].size,
            bar_flags: info.bars[0].flags,
        };
        identity.validate()?;
        println!(
            "deck-hda-mmio-observe: 0401 exact inventory; claiming for PCI INTx-mask/MSE-only observation; BME must stay off"
        );
        let opened = owner.no_handles(Request {
            op: op::OPEN,
            bdf: deck_hdacheck::BDF as u32,
            ..Default::default()
        })?;
        if opened.len() != 16 + INFO_LEN
            || Info::decode(&opened[16..]).is_none_or(|v| v.encode() != info.encode())
        {
            return Err(Error::Changed.into());
        }
        let snapshot = memory_observe::snapshot(&mut owner, identity)?;
        println!(
            "deck-hda-mmio-observe: config-mutation cold snapshot {snapshot:?}; observations only"
        );
        Ok(())
    })();
    if let Err(error) = result {
        println!(
            "deck-hda-mmio-observe: mutation/observation refused {error:?}; permanently stopped, no cleanup writes"
        );
    }
    owner.stop();
    retained(owner)
}
