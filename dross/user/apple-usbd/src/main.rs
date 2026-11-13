// SPDX-License-Identifier: GPL-2.0-or-later
//! Apple DWC3 platform glue, hosting the existing xHCI/USB/Ethernet engine, and the watcher of the
//! USB-C port controllers that tells each controller's owner about its cable.
// Reset sequence: U-Boot drivers/usb/host/xhci-dwc3.c (Mark Kettenis and U-Boot contributors), with a
// kernel-owned translated DART stream group. Bring-up order around the Type-C PHY: Linux
// drivers/usb/dwc3/dwc3-apple.c (Sven Peter).
#![no_std]
#![no_main]
extern crate alloc;
use apple_usbd::{cable::Cable, phy::{Mode, Phy, Regs}, typec};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, pci::{DmaSpace, IrqEvent, Mmio}, println, sys};
dross_rt::main!(main);

fn sleep(ms: u64) { dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms)); }

const GCTL: u32 = 0xc110;
const GUSB2PHYCFG: u32 = 0xc200;
const GUSB3PIPECTL: u32 = 0xc2c0;
const GUSB2PHYCFG_SUSPHY: u32 = 1 << 6;
const GUSB3PIPECTL_SUSPHY: u32 = 1 << 17;
// Apple's additions to DWC3; without them USB 3 devices sometimes fail (dwc3_apple_setup_cio).
const CIO_LFPS_OFFSET: u32 = 0xcd38;
const CIO_BW_NGT_OFFSET: u32 = 0xcd3c;
const CIO_LINK_TIMER: u32 = 0xcd40;

/// Resets the core and its PHY interfaces and makes it a host.
fn core_host(dwc: &Regs) {
    let revision = dwc.read(0xc120);
    assert!(matches!(revision & 0xffff0000, 0x55330000 | 0x33310000), "DWC3 revision {revision:#x}");
    dwc.set(GCTL, 1 << 11);
    dwc.set(GUSB3PIPECTL, 1 << 31);
    dwc.set(GUSB2PHYCFG, 1 << 31);
    sleep(100);
    dwc.clear(GUSB3PIPECTL, 1 << 31);
    dwc.clear(GUSB2PHYCFG, 1 << 31);
    sleep(100);
    dwc.mask(GCTL, (1 << 11) | (3 << 12) | (3 << 4) | (1 << 3), (1 << 12) | 1);
}

/// Stops the xHCI the engine is about to reset.
fn halt(dwc: &Regs) {
    let op = dwc.read(0) & 0xff;
    assert!((0x20..=0x100).contains(&op), "xHCI capability length");
    dwc.clear(op, 1);
    assert!(dwc.poll(op + 4, 1, 1, 1_000_000), "xHCI did not halt");
}

/// One USB-C port: its controller, its PHY and the watcher's reports of its cable.
struct Port { index: u64, dwc: Regs, phy: Phy, reports: Option<Handle>, cable: Cable }

impl Port {
    /// The newest report, if any arrived.
    fn latest(&self, deadline: u64) -> Option<Cable> {
        let mut latest = None;
        let mut deadline = deadline;
        let mut bytes = [0u8; 8];
        while let Ok((n, _)) = sys::channel_read(self.reports?, &mut bytes, &mut [], deadline) {
            latest = Cable::parse(&bytes[..n]).or(latest);
            deadline = 0;
        }
        latest
    }

    /// From controller in reset and PHY off to a halted xHCI host.
    fn up(&mut self) {
        let cable = self.cable;
        self.phy.configure(if cable.host && cable.superspeed { Mode::Usb3 } else { Mode::Usb2 }, cable.flipped);
        self.phy.usb2_host();
        self.phy.controller_reset_deassert();
        core_host(&self.dwc);
        self.dwc.write(CIO_LFPS_OFFSET, 0xf800f80);
        self.dwc.write(CIO_BW_NGT_OFFSET, 0xfc00fc0);
        self.dwc.mask(CIO_LINK_TIMER, 0xff_ffff, 0x14 << 16 | 0xa << 8 | 0x10);
        // The PIPE mux only switches with PHY suspend enabled.
        self.dwc.set(GUSB2PHYCFG, GUSB2PHYCFG_SUSPHY);
        self.dwc.set(GUSB3PIPECTL, GUSB3PIPECTL_SUSPHY);
        if !self.phy.connect_pipe() { println!("apple-usbd: port {}: PIPE mux refused USB 3", self.index); }
        halt(&self.dwc);
        println!("apple-usbd: port {}: {cable:?}, PHY {:?}", self.index, self.phy.mode());
    }
}

impl usbd::driver::Cable for Port {
    fn changed(&mut self) -> bool {
        match self.latest(0) {
            Some(cable) if cable != self.cable => { self.cable = cable; true }
            _ => false,
        }
    }
    fn rebuild(&mut self) {
        self.dwc.set(GUSB2PHYCFG, GUSB2PHYCFG_SUSPHY);
        self.dwc.set(GUSB3PIPECTL, GUSB3PIPECTL_SUSPHY);
        self.phy.shutdown();
        self.up();
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Apple USB bootstrap");
    if let Some(hardware) = b.handle("pd") { return typec::serve(&b, hardware); }
    let base = b.value_u64("base").expect("USB registers");
    let resource = b.handle("resource/mmio").expect("USB MMIO authority");
    let memory = sys::mem_physical(resource, base, 0x10000).expect("USB register memory");
    let mapping = sys::vm_map(memory, 0, 0x10000, 0, vm::READ | vm::WRITE).expect("USB register mapping");
    let dwc = Regs::at(mapping, 0x10000);
    let phy = b.handle("phy").and_then(|h| Bootstrap::read(h).ok()).and_then(|d| Phy::new(&d));
    let mut port = phy.map(|phy| Port { index: b.value_u64("port").unwrap_or(0), dwc: Regs::at(mapping, 0x10000), phy, reports: b.handle("typec"), cable: Cable::default() });
    if let Some(port) = &mut port {
        // The watcher reports at once when it starts. Without it the port runs at USB 2.
        if let Some(cable) = port.latest(sys::after_ms(2000)) { port.cable = cable; }
        // A port with no clients for a disk or network leaves the loader's state alone until we host something.
        while b.value("idle") == Some("wait") && !port.cable.host {
            match port.latest(dross_rt::FOREVER) {
                Some(cable) => port.cable = cable,
                None => sleep(100),
            }
        }
        println!("apple-usbd: DWC3 at {base:#x}, Type-C PHY{}", if port.phy.calibrated() { "" } else { " without calibration" });
        port.phy.reset();
        port.up();
    } else {
        println!("apple-usbd: DWC3 {:#x} at {base:#x}, inherited USB2 PHY", dwc.read(0xc120));
        // Stop the inherited gadget event path before changing controller role.
        dwc.clear(0xc704, 1 << 31);
        dwc.write(0xc408, 1 << 31); // gadget event buffer masked, size zero
        core_host(&dwc);
        dwc.clear(GUSB2PHYCFG, GUSB2PHYCFG_SUSPHY);
        halt(&dwc);
    }
    let space = DmaSpace::platform(b.handle("resource/dma").expect("USB stream-group authority"),
        b.value_u64("device").expect("USB stream group"), b.value_u64("granule").expect("USB DMA granule"))
        .expect("isolated USB DMA domain");
    let notification = sys::notify_create().expect("USB notification");
    let irq = IrqEvent::wired(b.handle("resource/irq").expect("USB IRQ authority"),
        b.value_u64("irq").expect("USB interrupt") as u32, notification, 1, 0).expect("USB IRQ binding");
    // SAFETY: the controller is halted; the only delegated streams and interrupt belong to this service.
    let mmio = unsafe { Mmio::from_mapping(memory, mapping, 0x10000) };
    match &mut port {
        Some(port) => {
            if let Some(reports) = port.reports { sys::channel_bind(reports, notification, usbd::driver::CABLE_EVENT).expect("cable reports"); }
            // SAFETY: as above; the port's PHY and reset belong to this controller alone.
            unsafe { usbd::driver::run_mmio_cable(b, mmio, space, irq, port) }
        }
        None => unsafe { usbd::driver::run_mmio(b, mmio, space, irq) },
    }
}
