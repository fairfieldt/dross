// SPDX-License-Identifier: GPL-2.0-or-later
//! Apple DWC3 platform glue, hosting the existing xHCI/USB/Ethernet engine, and the watcher of the
//! USB-C port controllers that tells each controller's owner about its cable.
// Reset sequence: U-Boot drivers/usb/host/xhci-dwc3.c (Mark Kettenis and U-Boot contributors), with a
// kernel-owned translated DART stream group. Bring-up order around the Type-C PHY: Linux
// drivers/usb/dwc3/dwc3-apple.c (Sven Peter).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_usbd::{cable::Cable, handoff, phy::{Mode, Phy, Regs}, typec, typed};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, pci::{DmaBuffer, DmaSpace, IrqEvent, Mmio}, println, service::Service, sys};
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
struct Port {
    index: u64,
    dwc: Regs,
    phy: Phy,
    reports: Option<Handle>,
    cable: Cable,
    service: Service,
    /// The kernel's description of the PHY as it arrived, for the next run.
    description: (Vec<u8>, Vec<Handle>),
}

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
        let superspeed = cable.host && cable.superspeed;
        self.phy.configure(if superspeed { Mode::Usb3 } else { Mode::Usb2 }, cable.flipped);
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

impl Port {
    /// Ends this run for a restart: PHY off and controller in reset, as the next run starts from.
    /// `disk`: the disk window the client maps, with its record, passed on so the next run uses the same memory.
    #[cfg_attr(any(feature = "fixture-crash", feature = "fixture-drop-handoff"), allow(unreachable_code, unused_variables))]
    fn hand_over(&mut self, domain: Option<(Handle, u64)>, disk: Option<(Handle, handoff::Disk)>) {
        #[cfg(feature = "fixture-crash")]
        panic!("apple-usbd: port {}: crashing at a stop (test fixture)", self.index);
        self.dwc.set(GUSB2PHYCFG, GUSB2PHYCFG_SUSPHY);
        self.dwc.set(GUSB3PIPECTL, GUSB3PIPECTL_SUSPHY);
        self.phy.shutdown();
        let w = typed::write_port(&typed::Port { cable: self.cable, domain, disk, description: self.description.clone() });
        let (bytes, handles) = (w.bytes, w.handles);
        #[cfg(feature = "fixture-drop-handoff")]
        {
            println!("apple-usbd: port {}: stopped with no handoff (test fixture)", self.index);
            return;
        }
        match self.service.stopped(&bytes, &handles) {
            Ok(()) => println!("apple-usbd: port {}: stopped for a restart", self.index),
            Err(e) => println!("apple-usbd: port {}: handoff refused: {e:?}", self.index),
        }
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
    fn stop_requested(&mut self) -> bool { self.service.stop_requested() }
    fn stopped(&mut self, domain: Handle, next: u64, disk: Option<usbd::driver::DiskHandover>) {
        let disk = disk.map(|d| (d.window, handoff::Disk { iova: d.iova, len: d.len as u64, generation: d.generation,
            shared: dross_rt::protocol::block::handoff_held(&d.state), identity: d.identity }));
        self.hand_over(Some((domain, next)), disk);
    }
}

/// A hardware description channel's one message, kept whole so it can be passed on.
fn description(channel: Handle, deadline: u64) -> Option<(Vec<u8>, Vec<Handle>)> {
    let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) = sys::channel_read(channel, &mut bytes, &mut handles, deadline).ok()?;
    bytes.truncate(n);
    Some((bytes, handles[..nh].to_vec()))
}

/// A run that cannot take the port: an earlier run ended without a handoff and the kernel could not release what
/// it held. Waits for a stop rather than starting again and again.
fn stranded(service: &Service, what: &str) -> i32 {
    println!("apple-usbd: start {} has no handoff, and {what} was taken by an earlier run; reboot to use this port", service.start());
    while !service.stop_requested() { sleep(1000); }
    0
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("Apple USB bootstrap");
    let mut service = Service::from(&b);
    let left = service.handoff();
    // The first run reads the kernel's description; a later one only gets it from the run before.
    let first = service.start() == 1;
    let wait = if first { dross_rt::FOREVER } else { sys::after_ms(100) };
    if let Some(hardware) = b.handle("pd") {
        let description = match left.as_ref().and_then(typed::read_watcher) {
            Some(d) => Some(d),
            None => description(hardware, wait),
        };
        let Some(description) = description else { return stranded(&service, "the port controllers' description"); };
        return typec::serve(&b, &service, description);
    }
    let base = b.value_u64("base").expect("USB registers");
    let resource = b.handle("resource/mmio").expect("USB MMIO authority");
    let memory = sys::mem_physical(resource, base, 0x10000).expect("USB register memory");
    let mapping = sys::vm_map(memory, 0, 0x10000, 0, vm::READ | vm::WRITE).expect("USB register mapping");
    let dwc = Regs::at(mapping, 0x10000);
    // What the run before left: its cable, its DMA domain (first handle) and the PHY description.
    let mut adopted = None;
    let mut handed_cable = None;
    // The disk window the run before passed on, with its record: the next handle after the domain.
    let mut handed_disk: Option<(Handle, handoff::Disk)> = None;
    // Whether a client can still hold a window this run won't get: any later start without a disk record that says
    // otherwise (a crash leaves no handoff; an older build's handoff carries no window).
    let mut disk_unknown = !first;
    let phy_description = match left.as_ref().and_then(|h| typed::read_port(h).map(|p| (p, h))) {
        Some((p, h)) => {
            handed_cable = Some(p.cable);
            disk_unknown = h.bytes.starts_with(b"USB1");
            adopted = p.domain;
            handed_disk = p.disk;
            Some(p.description)
        }
        None => b.handle("phy").and_then(|h| description(h, wait)),
    };
    if b.handle("phy").is_some() && phy_description.is_none() { return stranded(&service, "the PHY description"); }
    let phy = phy_description.as_ref().and_then(|(bytes, handles)| Phy::new(&Bootstrap::parse(bytes, handles)));
    let mut port = match (phy, phy_description) {
        (Some(phy), Some(description)) => Some(Port { index: b.value_u64("port").unwrap_or(0), dwc: Regs::at(mapping, 0x10000), phy,
            reports: b.handle("typec"), cable: Cable::default(), service, description }),
        _ => None,
    };
    if let Some(port) = &mut port {
        // The watcher reports at once when it starts, and only on a change after that. Without it the port runs at USB 2.
        match handed_cable {
            Some(cable) => port.cable = port.latest(0).unwrap_or(cable),
            None => {
                // A later start with no handoff: the watcher already told the run before, so ask again.
                if !first { if let Some(reports) = port.reports { let _ = sys::channel_write(reports, b"?", &[]); } }
                if let Some(cable) = port.latest(sys::after_ms(2000)) { port.cable = cable; }
            }
        }
        // A port with no clients for a disk or network leaves the loader's state alone until we host something.
        while b.value("idle") == Some("wait") && !port.cable.host {
            if port.service.stop_requested() {
                port.hand_over(adopted, handed_disk.take());
                return 0;
            }
            if let Some(cable) = port.latest(sys::after_ms(500)) { port.cable = cable; }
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
    let granule = b.value_u64("granule").expect("USB DMA granule");
    let space = match adopted {
        Some((domain, next)) => DmaSpace::adopt(domain, granule, next).expect("handed-over USB DMA domain"),
        // After a crash the kernel releases the group once it has seen the controller stop.
        None => match DmaSpace::platform(b.handle("resource/dma").expect("USB stream-group authority"),
            b.value_u64("device").expect("USB stream group"), granule) {
            Ok(space) => space,
            Err(e) if !first => {
                println!("apple-usbd: the USB DMA group is still held ({e:?})");
                return match &port { Some(port) => stranded(&port.service, "the DMA group"), None => 0 };
            }
            Err(e) => panic!("isolated USB DMA domain: {e:?}"),
        },
    };
    let notification = sys::notify_create().expect("USB notification");
    let irq = IrqEvent::wired(b.handle("resource/irq").expect("USB IRQ authority"),
        b.value_u64("irq").expect("USB interrupt") as u32, notification, 1, 0).expect("USB IRQ binding");
    // SAFETY: the controller is halted; the only delegated streams and interrupt belong to this service.
    let mmio = unsafe { Mmio::from_mapping(memory, mapping, 0x10000) };
    match &mut port {
        Some(port) => {
            if let Some(reports) = port.reports { sys::channel_bind(reports, notification, usbd::driver::CABLE_EVENT).expect("cable reports"); }
            if let Some(stop) = port.service.stop_channel() { sys::channel_bind(stop, notification, usbd::driver::CABLE_EVENT).expect("stop channel"); }
            // SAFETY: as above; the port's PHY and reset belong to this controller alone.
            // The disk window fsd still maps, mapped again in the same domain at the same address.
            let kept = match handed_disk {
                Some((window, d)) => match DmaBuffer::adopt(window, space.domain(), d.iova, d.len as usize) {
                    Ok(window) => usbd::driver::DiskStart::Kept(usbd::driver::KeptDisk { window, generation: d.generation,
                        state: dross_rt::protocol::block::handoff_state_of(d.shared), identity: d.identity }),
                    Err(e) => {
                        println!("apple-usbd: the disk window from the run before could not be mapped: {e:?}");
                        usbd::driver::DiskStart::Replaced
                    }
                },
                // Only a first start knows no client holds a window: any later run without one handed over may have a
                // client that still maps an earlier run's (one before a run that never had a disk, say), so it is served
                // only after its INFO. A `Fresh` start would serve its queued writes from new memory.
                None if disk_unknown || !first => usbd::driver::DiskStart::Replaced,
                None => usbd::driver::DiskStart::Fresh,
            };
            let run = port.service.generation(0);
            unsafe { usbd::driver::run_mmio_cable(b, mmio, space, irq, port, kept, run) }
        }
        None => unsafe { usbd::driver::run_mmio(b, mmio, space, irq) },
    }
}
