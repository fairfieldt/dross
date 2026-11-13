// SPDX-License-Identifier: GPL-2.0-or-later
//! The owner's side of Bluetooth (01:00.1). The Bluetooth driver is its own
//! process (`apple-bluetoothd`), so a fault on its BARs cannot take Wi-Fi down.
//! Here the owner does only what needs its authority: it maps Bluetooth's DMA
//! region into the shared DART domain before any bus mastering, opens the root
//! port's memory window and requester route for the function, and speaks for
//! Bluetooth in the chip's power cycles. Nothing here touches a Bluetooth BAR
//! or the function's configuration space.
use super::*;
use super::chip_power::Function;
use apple_bluetooth::owner::{self, DMA_BYTES, DMA_IOVA, REQUESTER, ROOT_MEMORY};

/// How long the Bluetooth process has to send its DMA region before Wi-Fi goes on without it.
const MAP_WAIT: Duration = Duration::from_secs(3);

fn send(channel: Handle, operation: u32, argument: u32) -> bool {
    sys::channel_write(channel, &owner::message(operation, argument), &[]).is_ok()
}

/// Root port memory window and DART route for the function. Stateless: also
/// what the power owner re-applies after a power cycle.
fn root_setup(port: u64, root: u64) -> Result<(), Error> {
    io::write32(root + 0x20, ROOT_MEMORY);
    io::device_fence();
    // apple_pcie_add_device: the Bluetooth requester shares DART stream 0. Its own entry again
    // after a power cycle, else the first free one.
    let entry = |i: &u64| io::read32(port + apple::RID2SID as u64 + 4 * i);
    let slot = (0..apple::RID2SID_ENTRIES as u64)
        .find(|i| entry(i) == (1 << 31) | REQUESTER)
        .or_else(|| (0..apple::RID2SID_ENTRIES as u64).find(|i| entry(i) & (1 << 31) == 0))
        .ok_or(Error::NoResources)?;
    io::write32(port + apple::RID2SID as u64 + 4 * slot, (1 << 31) | REQUESTER);
    io::device_fence();
    let (route, window) = (entry(&slot), io::read32(root + 0x20));
    println!("apple-pcie-link: Bluetooth root memory={window:#x} RID2SID[{slot}]={route:#x}");
    if route != (1 << 31) | REQUESTER || window != ROOT_MEMORY {
        return Err(Error::Busy);
    }
    Ok(())
}

impl<P: PinCtrl> Native<P> {
    /// Maps the Bluetooth process's DMA region. The kernel's map check needs
    /// both functions' inherited configuration, so this precedes every BAR,
    /// route and bus-master change. True if Bluetooth may go on.
    pub(super) fn bluetooth_map(&mut self) -> bool {
        let Some(channel) = self.bluetooth.as_ref().map(|c| c.as_handle().as_raw()) else { return false };
        let result = (|| -> Result<(), Error> {
            let mut bytes = [0u8; 16];
            let mut handles = [Handle(0); 2];
            let (n, count) = sys::channel_read(channel, &mut bytes, &mut handles, Deadline::from_now(MAP_WAIT).as_monotonic_ns())?;
            let request = owner::parse(&bytes[..n]);
            if count != 1 || !matches!(request, Some((owner::MAP, _))) {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                return Err(Error::InvalidArgs);
            }
            // SAFETY: the handle just received is ours; it is kept for the life of the process,
            // so the region outlives the Bluetooth process while the device may still use it.
            let memory = unsafe { Memory::from_raw(handles[0]) };
            let mapped = self.dma.as_mut().ok_or(Error::NotFound).and_then(|d| d.map_extra(&memory, DMA_BYTES, DMA_IOVA));
            core::mem::forget(memory);
            mapped
        })();
        match result {
            Ok(()) => println!("apple-pcie-link: Bluetooth DMA {DMA_BYTES:#x} bytes at IOVA {DMA_IOVA:#x}"),
            Err(error) => println!("apple-pcie-link: Bluetooth DMA map failed {error:?}; Bluetooth stays off"),
        }
        send(channel, owner::MAPPED, result.is_err() as u32);
        result.is_ok()
    }

    /// Opens the root port for the function and starts the thread that speaks
    /// for Bluetooth in power cycles. Wi-Fi's firmware is up when this runs.
    pub(super) fn bluetooth_start(&mut self) {
        let Some(channel) = self.bluetooth.take() else { return };
        let (port, root) = (self.pages[0].view.address(), self.pages[2].view.address());
        if let Err(error) = root_setup(port, root) {
            println!("apple-pcie-link: Bluetooth STOP {error:?}");
            return;
        }
        // After a chip power cycle the power owner re-applies the same two writes.
        super::wifi::CHIP.on_restore(
            |_, port, root| match root_setup(port, root) {
                Ok(()) => true,
                Err(error) => {
                    println!("apple-pcie-link: Bluetooth root set-up after power cycle failed {error:?}");
                    false
                }
            },
            0,
        );
        let channel = channel.into_raw();
        if dross_rt::thread::spawn(dross_rt::thread::ANY_CPU, move || bridge(channel)).is_err() {
            println!("apple-pcie-link: Bluetooth bridge thread not started");
        }
    }
}

/// Speaks for the Bluetooth process in `ChipPower`: forwards its wishes, tells
/// it to stop before power goes and to start again when power is back.
fn bridge(channel: Handle) {
    let chip = &super::wifi::CHIP;
    let mut generation = chip.generation();
    // Waiting for power to return for this generation before telling Bluetooth to go.
    let mut returning = false;
    if !send(channel, owner::GO, generation) {
        return;
    }
    loop {
        let mut bytes = [0u8; 16];
        let mut handles = [Handle(0); 2];
        match sys::channel_read(channel, &mut bytes, &mut handles, sys::clock() + 20_000_000) {
            Ok((n, count)) => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                match owner::parse(&bytes[..n]) {
                    Some((owner::WANTED, on)) => chip.set_wanted(Function::Bluetooth, on != 0),
                    // Its BAR and DMA traffic has stopped: only now may the rail be cut.
                    Some((owner::QUIESCED, g)) => chip.quiesced(Function::Bluetooth, g),
                    _ => {}
                }
            }
            Err(Error::ShouldWait | Error::TimedOut) => {}
            Err(_) => {
                // The Bluetooth process is gone: nobody will answer a quiesce, so stop asking.
                println!("apple-pcie-link: Bluetooth process gone; chip power no longer waits for it");
                chip.set_wanted(Function::Bluetooth, false);
                return;
            }
        }
        let now = chip.generation();
        if now != generation {
            generation = now;
            returning = send(channel, owner::QUIESCE, generation);
        }
        if returning && chip.wait_powered(generation, sys::clock()) {
            returning = false;
            send(channel, owner::GO, generation);
        }
    }
}
