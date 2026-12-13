//! usbd's OHCI engine: a USB 1.1 host controller (class 0c0310), such as the Sony VAIO PCG-C1MSX's two ALi M5237s,
//! with what usbd's xHCI engine offers on it: root and hub ports with devices coming and going, HID boot keyboards
//! and mice delivered to the seat, and bulk-only (or the Memory Stick reader's UFI over control/bulk) disks served on
//! the block protocol, and Ethernet adapters (the AX88179, unproven: no QEMU model; CDC-ECM, such as a Linux gadget)
//! on the `ethernet` and `ethernet2` channels (`network.rs`, `crate::nic`), and a Bluetooth controller's HCI function
//! on the `hci` channel (`bluetooth.rs`, `crate::btusb`). One usbd runs per controller (`%controller=BDF`).
//!
//! `bios-usb`, if given, gets one message (`taken`) once the controller is taken from the BIOS and its keyboard
//! emulation is off: on the VAIO, init waits for it from both runs before i8042d and acpid touch the keyboard
//! controller and the EC (vaio/HARDWARE.md, quirk 2).
//!
//! Devices are set up one at a time, and every wait for a transfer serves the controller: keyboard and mouse reports
//! are delivered where they arrive, while hub reports and root port changes wait for the main loop. A device plugged in
//! after the start is found by its hub's report or by the root hub's interrupt, and the main loop also looks at the
//! root ports itself, so a controller whose root hub doesn't raise that interrupt still has its devices found (and
//! the log says so). `engine.rs` is the controller; this file is the bus.
mod bluetooth;
pub mod engine;
mod network;
mod storage;
mod sleep;

use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::io::{dma_acquire, dma_release};
use dross_rt::pci::{DmaBuffer, Info, Pci};
use dross_rt::{Error, Handle, println, seat, sys};
use oscar_desktop::hid::{MouseFormat, MouseReport, parse_mouse};

use crate::ohci_hw::cc;
use crate::topology::{Path, changed_ports, hub_status_endpoint, port_plan};
use crate::usb_config::Configuration;
use crate::nic::Kind as NicKind;
use engine::{Done, EdId, Endpoint, Engine, Kind};

pub const CLASS: u32 = 0x0c0310;

/// As usbd's xHCI engine and Linux's PORT_INIT_TRIES: a device that fails to answer after its reset gets more resets.
const ATTACH_TRIES: u32 = 4;
const ATTACH_RETRY_MS: u64 = 200;
const CONTROL_MS: u64 = 5000;
/// Init's stop request, on the controller's notification.
const STOP_EVENT: u64 = 1 << 58;
const BLOCK_EVENT: u64 = 1 << 62;
/// The last USB address.
const ADDRESSES: usize = 128;
/// DMA groups of devices: this plus the address.
const GROUP: u32 = 0x100;

/// Each device's page of DMA memory: the setup packet, a hub's change report, up to four input reports, and control
/// transfers' data.
const SETUP: usize = 0;
const HUB_REPORT: usize = 8;
const INPUT_AT: usize = 64;
const INPUT_BYTES: usize = 64;
const INPUTS: usize = 4;
const DATA: usize = 512;
const DATA_MAX: usize = 4096 - DATA;
/// The root port bits the log follows: connection, enable, suspend, over-current, reset, power and speed, and their
/// changes.
const ROOT_SHOWN: u32 = 0x001f_031f;
/// Lines of root port status a port logs before it goes quiet (a port that bounces would fill the log).
const ROOT_LOG_LINES: u32 = 16;
/// A root port change seen by looking that no root hub interrupt has announced this long is acted on anyway.
const ROOT_UNANNOUNCED_NS: u64 = 200_000_000;

/// Why a wait ended without its transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unfinished {
    Late,
    Dead,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hid {
    Keyboard,
    Mouse,
}

struct Device {
    path: Path,
    low_speed: bool,
    /// The hub and its port, for a device behind a hub.
    parent: Option<(u8, u8)>,
    ep0: EdId,
    page: DmaBuffer,
    descriptor: [u8; 18],
    hub: bool,
    inputs: usize,
}

/// A keyboard's or mouse's interrupt IN endpoint, always with one transfer queued.
struct Input {
    address: u8,
    ed: EdId,
    buffer: DmaBuffer,
    at: usize,
    len: usize,
    kind: Hid,
    format: Option<MouseFormat>,
    last: [u8; 8],
    drain_until: u64,
    xfer: u32,
    reports: u32,
    errors: u32,
}

/// A hub's status change endpoint.
struct HubPipe {
    address: u8,
    ed: EdId,
    ports: u8,
    len: usize,
    xfer: u32,
    errors: u32,
}

pub struct Usb {
    e: Engine,
    pci: dross_rt::pci::Device,
    devices: Vec<Option<Device>>,
    inputs: Vec<Input>,
    hubs: Vec<HubPipe>,
    /// Transfers that ended while another was being waited for: hub reports, and what outer waits are for.
    deferred: VecDeque<Done>,
    /// Deferred hub reports `gone` has already looked at the port of.
    looked: Vec<u32>,
    seat: Option<seat::Seat>,
    storage: Option<storage::Storage>,
    /// The window of a disk that left, for its client, and which disk it was.
    storage_kept: Option<(DmaBuffer, Option<storage::Identity>)>,
    storage_generation: u32,
    block: dross_rt::protocol::block::Handshake,
    /// The Ethernet channels (OETH) and the adapter each serves (`network.rs`).
    channels: Vec<network::Channel>,
    /// The `hci` channel (HCI link) and the Bluetooth controller it serves (`bluetooth.rs`).
    bluetooth: Option<bluetooth::Bluetooth>,
    /// Each root port (by number) as the main loop last saw it: its status bits (`ROOT_SHOWN`), whether it was
    /// connected when `root_ports` last acted on it, since when a change has waited without the root hub's
    /// interrupt, and the status lines it has logged.
    root_status: Vec<u32>,
    root_connected: Vec<bool>,
    root_unannounced: Vec<Option<u64>>,
    root_logged: Vec<u32>,
    /// Root port changes found by looking, without the interrupt.
    root_found: u32,
    seen: (bool, bool, bool, bool),
    name: String,
}

/// Where a device is, as QEMU names it: the root port, then each hub port.
fn location(path: Path) -> String {
    let mut s = format!("{}", path.root);
    for i in 0..path.depth {
        s.push_str(&format!(".{}", path.route >> (4 * i) & 0xf));
    }
    s
}

/// A root port's status bits in words, for the log.
fn port_words(status: u32) -> String {
    use crate::ohci_hw::root::*;
    let words: Vec<&str> = [(PORT_CCS, "connected"), (PORT_PES, "enabled"), (PORT_PSS, "suspended"),
        (PORT_POCI, "over-current"), (PORT_PRS, "resetting"), (PORT_PPS, "powered"), (PORT_LSDA, "low speed"),
        (PORT_CSC, "connection changed"), (PORT_PESC, "enable changed"), (PORT_PSSC, "suspend changed"),
        (PORT_OCIC, "over-current changed"), (PORT_PRSC, "reset done")]
        .into_iter().filter(|&(bit, _)| status & bit != 0).map(|(_, word)| word).collect();
    if words.is_empty() { String::from("nothing") } else { words.join(", ") }
}

impl Usb {
    fn device(&self, address: u8) -> Option<&Device> {
        self.devices.get(address as usize)?.as_ref()
    }

    fn at(&self, address: u8) -> String {
        match self.device(address) {
            Some(d) => format!("{} port {}", self.name, location(d.path)),
            None => format!("{} address {address}", self.name),
        }
    }

    /// Waits for transfer `xfer` until `end`, serving the controller meanwhile; Err if the time ran out, the
    /// controller died, or the device at `watch` left. The transfer is then still queued: `abandon` its endpoint.
    fn wait_for(&mut self, xfer: u32, end: u64, watch: Option<u8>) -> Result<Done, Unfinished> {
        loop {
            self.e.service();
            // A wait further in (a hub port looked at by `gone`, say) may have set this transfer's end aside.
            let mut found = match self.deferred.iter().position(|d| xfer != 0 && d.xfer == xfer) {
                Some(i) => self.deferred.remove(i),
                None => None,
            };
            while let Some(d) = self.e.done.pop_front() {
                if d.xfer == xfer {
                    found = Some(d);
                } else {
                    self.dispatch(d, true);
                }
            }
            if let Some(done) = found {
                return Ok(done);
            }
            if self.e.dead.is_some() {
                return Err(Unfinished::Dead);
            }
            if sys::clock() >= end {
                return Err(Unfinished::Late);
            }
            if let Some(address) = watch && self.gone(address) {
                println!("{}: left during a transfer", self.at(address));
                return Err(Unfinished::Left);
            }
            let _ = self.e.irq.wait(end.min(sys::after_ms(20)));
        }
    }

    /// Lets time pass, serving the controller.
    fn delay_ms(&mut self, ms: u64) {
        let _ = self.wait_for(0, sys::after_ms(ms), None);
    }

    /// Stops what is queued on an endpoint whose transfer is no longer waited for, and forgets its completions.
    fn abandon(&mut self, ed: EdId) {
        let ended = self.e.cancel(ed, false);
        self.e.done.retain(|d| !ended.contains(&d.xfer));
        self.deferred.retain(|d| !ended.contains(&d.xfer));
    }

    /// A finished transfer the current wait isn't for: an input report is delivered now. Inside a wait (`inline`),
    /// anything else is set aside: a hub's report for the main loop, any other transfer for the wait further out
    /// that is for it. In the main loop, a hub's report is acted on, and anything else was abandoned.
    fn dispatch(&mut self, d: Done, inline: bool) {
        if self.bluetooth_takes(&d) {
            self.bluetooth_done(d);
            return;
        }
        if let Some(ch) = self.network_of(d.ed) {
            self.network_done(ch, d);
            return;
        }
        if let Some(i) = self.inputs.iter().position(|p| p.ed == d.ed) {
            if self.inputs[i].xfer == d.xfer {
                self.input_done(i, d);
            }
            return;
        }
        if inline {
            self.deferred.push_back(d);
        } else if self.hubs.iter().any(|h| h.ed == d.ed && h.xfer == d.xfer) {
            self.hub_done(d);
        }
    }

    /// Whether a device has left: its root port lost its connection (or changed it), or a hub it hangs from (at any
    /// depth) reported its port, and the port has nothing connected or had its connection change. Each such report
    /// costs one look at the port, not one per wait.
    fn gone(&mut self, address: u8) -> bool {
        let Some(d) = self.device(address) else { return true };
        let (root, mut parent) = (d.path.root as usize, d.parent);
        let p = self.e.port(root);
        if !p.connected || p.connect_changed {
            return true;
        }
        while let Some((hub, port)) = parent {
            let named: Vec<u32> = self.deferred.iter().filter(|x| !self.looked.contains(&x.xfer)
                && self.hubs.iter().any(|h| h.address == hub && h.ed == x.ed && h.xfer == x.xfer
                    && self.device(hub).is_some_and(|d| {
                        let bitmap = &d.page.slice()[HUB_REPORT..HUB_REPORT + x.actual.min(8)];
                        changed_ports(bitmap, h.ports).any(|changed| changed == port)
                    })))
                .map(|x| x.xfer).collect();
            if !named.is_empty() {
                self.looked.extend(named);
                match self.hub_port_status(hub, port) {
                    Some((status, changes)) if status & 1 != 0 && changes & 1 == 0 => {}
                    _ => return true,
                }
            }
            parent = self.device(hub).and_then(|h| h.parent);
        }
        false
    }

    /// A control transfer on a device's default pipe, its data stage in the device's page at DATA (OUT data written
    /// there first). The bytes the data stage moved, or the condition code that ended it (NOT_ACCESSED: no answer).
    fn control(&mut self, address: u8, setup: [u8; 8], ms: u64) -> Result<usize, u8> {
        let Some(d) = self.device(address) else { return Err(cc::DEVICE_NOT_RESPONDING) };
        let (ed, page) = (d.ep0, d.page.iova as u32);
        let len = u16::from_le_bytes([setup[6], setup[7]]) as usize;
        if len > DATA_MAX {
            return Err(cc::BUFFER_OVERRUN);
        }
        d.page.slice()[SETUP..SETUP + 8].copy_from_slice(&setup);
        dma_release();
        let data = (len > 0).then_some((page + DATA as u32, len, setup[0] & 0x80 != 0));
        let Ok(x) = self.e.control(ed, page + SETUP as u32, data) else { return Err(cc::NOT_ACCESSED) };
        match self.wait_for(x, sys::after_ms(ms), None) {
            Ok(done) if done.cc == 0 => {
                dma_acquire();
                Ok(done.actual.saturating_sub(8))
            }
            Ok(done) => Err(done.cc),
            Err(_) => {
                self.abandon(ed);
                Err(cc::NOT_ACCESSED)
            }
        }
    }

    /// The device's page from DATA: what the last control transfer read.
    fn data(&self, address: u8, len: usize) -> Vec<u8> {
        self.device(address).map(|d| d.page.slice()[DATA..DATA + len.min(DATA_MAX)].to_vec()).unwrap_or_default()
    }

    fn get_descriptor(&mut self, address: u8, kind: u8, index: u8, len: u16) -> Option<Vec<u8>> {
        let [lo, hi] = len.to_le_bytes();
        let got = self.control(address, [0x80, 6, index, kind, 0, 0, lo, hi], CONTROL_MS).ok()?;
        Some(self.data(address, got))
    }

    fn free_address(&self) -> Option<u8> {
        (1..ADDRESSES).find(|&a| self.devices[a].is_none()).map(|a| a as u8)
    }

    /// Sets up the device just reset at `path`: its address, descriptors, and the class driver that takes it. False if
    /// it never answered, which is worth another reset.
    fn enumerate(&mut self, path: Path, low_speed: bool, parent: Option<(u8, u8)>) -> bool {
        let Some(address) = self.free_address() else {
            println!("{}: no free USB address", self.name);
            return true;
        };
        let ed = match self.e.open(Endpoint { address: 0, number: 0, kind: Kind::Control, input: false, low_speed,
            max_packet: 8, interval: 0 }) {
            Ok(ed) => ed,
            Err(e) => {
                println!("{}: no descriptors for a new device: {e:?}", self.name);
                return true;
            }
        };
        let group = self.e.space.set_group(GROUP + address as u32);
        let page = self.e.space.alloc(4096);
        self.e.space.set_group(group);
        let Ok(page) = page else {
            self.e.close(ed);
            println!("{}: no memory for a new device", self.name);
            return true;
        };
        self.devices[address as usize] = Some(Device { path, low_speed, parent, ep0: ed, page, descriptor: [0; 18],
            hub: false, inputs: 0 });
        let place = format!("{} port {}", self.name, location(path));
        // The first 8 bytes of the device descriptor at address 0 give the default pipe's packet size (USB 2.0 5.5.3).
        let Some(head) = self.get_descriptor(address, 1, 0, 8).filter(|d| d.len() == 8) else {
            println!("{place}: no device descriptor");
            self.remove_device(address);
            return false;
        };
        let mps0 = head[7] as u16;
        if !matches!(mps0, 8 | 16 | 32 | 64) {
            println!("{place}: default pipe packet size {mps0}");
            self.remove_device(address);
            return true;
        }
        if let Err(code) = self.control(address, [0, 5, address, 0, 0, 0, 0, 0], CONTROL_MS) {
            println!("{place}: SET_ADDRESS {address} failed: {}", crate::ohci_hw::cc_name(code));
            self.remove_device(address);
            return false;
        }
        // Set address recovery (USB 2.0 9.2.6.3: 2 ms; Linux waits 10).
        self.delay_ms(10);
        self.e.retarget(ed, address, mps0);
        let Some(d) = self.get_descriptor(address, 1, 0, 18).filter(|d| d.len() == 18 && d[1] == 1) else {
            println!("{place}: incomplete device descriptor");
            self.remove_device(address);
            return true;
        };
        self.devices[address as usize].as_mut().unwrap().descriptor.copy_from_slice(&d);
        self.configure(address, &place);
        self.report_usage();
        true
    }

    fn configure(&mut self, address: u8, place: &str) {
        let d = self.device(address).unwrap().descriptor;
        let (vendor, product) = (u16::from_le_bytes([d[8], d[9]]), u16::from_le_bytes([d[10], d[11]]));
        let low_speed = self.device(address).unwrap().low_speed;
        let speed = if low_speed { "low" } else { "full" };
        let Some(head) = self.get_descriptor(address, 2, 0, 9).filter(|h| h.len() == 9) else {
            println!("{place}: address {address}, {vendor:04x}:{product:04x}, {speed} speed, no configuration");
            return;
        };
        let total = u16::from_le_bytes([head[2], head[3]]).min(DATA_MAX as u16);
        let Some(cfg) = self.get_descriptor(address, 2, 0, total) else {
            println!("{place}: configuration descriptor unreadable");
            return;
        };
        let Some(config) = Configuration::parse(&cfg) else {
            println!("{place}: configuration descriptor malformed");
            return;
        };
        if d[4] == 9 || config.defaults().any(|i| i.class == 9) {
            println!("{place}: address {address}, {vendor:04x}:{product:04x}, {speed} speed, hub");
            if self.set_configuration(address, config.value) {
                self.configure_hub(address, place, hub_status_endpoint(&cfg));
            }
            return;
        }
        let hids: Vec<(u8, Hid, crate::usb_config::EndpointDescriptor, Option<u16>)> = config.defaults()
            .filter_map(|i| {
                let kind = match i.triple() {
                    (3, 1, 1) => Hid::Keyboard,
                    (3, 1, 2) => Hid::Mouse,
                    _ => return None,
                };
                Some((i.number, kind, i.interrupt_in()?, i.report_length))
            })
            .take(INPUTS)
            .collect();
        // The AX88179's vendor interface, served if a channel takes one and has none yet.
        let ax88179 = config.defaults().find_map(|i| {
            if !crate::ax88179::matches(vendor, product, i.class, i.subclass, i.protocol) {
                return None;
            }
            Some((i.bulk(true)?, i.bulk(false)?, i.interrupt_in()?))
        });
        let ethernet = ax88179.zip(self.free_channel(NicKind::Ax88179));
        let disk = if self.storage.is_none() {
            config.defaults().find_map(|i| {
                let transport = crate::msc::transport(vendor, product, i.class, i.subclass, i.protocol)?;
                Some((transport, i.number, i.bulk(true)?, i.bulk(false)?))
            })
        } else {
            None
        };
        // A CDC-ECM function, in this configuration or another one (QEMU's usb-net and Linux's g_ether put RNDIS
        // first), for a device nothing else here takes, if this run has an Ethernet channel at all.
        let ecm = if hids.is_empty() && disk.is_none() && ax88179.is_none() && !self.channels.is_empty() {
            self.find_ecm(address, &cfg, d[17])
        } else {
            None
        };
        let ecm_channel = ecm.and(self.free_channel(NicKind::CdcEcm));
        // A Bluetooth controller's HCI function, for a device nothing else here takes.
        let hci = if hids.is_empty() && disk.is_none() && ax88179.is_none() && ecm.is_none() {
            crate::btusb::find(vendor, product, &config)
        } else {
            None
        };
        let bluetooth = hci.filter(|_| self.bluetooth_free());
        println!("{place}: address {address}, {vendor:04x}:{product:04x}, {speed} speed, {} supported HID interface(s){}{}{}{}",
            hids.len(), match disk.map(|d| d.0) {
                Some(crate::msc::Transport::BulkOnly) => ", mass storage",
                Some(crate::msc::Transport::ControlBulkUfi) => ", mass storage (UFI over control/bulk)",
                None => "",
            }, match (ax88179, ethernet) {
                (Some(_), Some(_)) => ", AX88179 Ethernet",
                (Some(_), None) => ", AX88179 Ethernet, which no free Ethernet channel takes",
                _ => "",
            }, match (ecm, ecm_channel) {
                (Some(c), Some(_)) => format!(", CDC-ECM Ethernet (configuration {})", c.value),
                (Some(c), None) => format!(", CDC-ECM Ethernet (configuration {}), which no free Ethernet channel takes",
                    c.value),
                _ => String::new(),
            }, match (hci, bluetooth) {
                (Some(_), Some(_)) => ", Bluetooth HCI",
                (Some(_), None) => ", Bluetooth HCI, which no free hci channel takes",
                _ => "",
            });
        let ecm = ecm.zip(ecm_channel);
        if hids.is_empty() && disk.is_none() && ethernet.is_none() && ecm.is_none() && bluetooth.is_none() {
            self.describe_undriven(address, place, &config);
            return;
        }
        if !self.set_configuration(address, ecm.map_or(config.value, |(c, _)| c.value)) {
            return;
        }
        for (iface, kind, endpoint, report_length) in hids {
            self.start_input(address, place, iface, kind, endpoint, report_length);
        }
        if let Some((transport, iface, bulk_in, bulk_out)) = disk {
            self.storage = self.storage_start(address, transport, iface, bulk_in, bulk_out);
        }
        if let Some(((bulk_in, bulk_out, status), ch)) = ethernet {
            self.network_start(ch, address, place, bulk_in, bulk_out, status);
        }
        if let Some((c, ch)) = ecm {
            self.ecm_start(ch, address, place, c);
        }
        if let Some(f) = bluetooth {
            self.bluetooth_start(address, place, f);
        }
    }

    /// The CDC-ECM function of the device's first configuration (`first`, read already), else of the next ones.
    fn find_ecm(&mut self, address: u8, first: &[u8], configurations: u8) -> Option<crate::ecm::Config> {
        if let Some(c) = crate::ecm::Config::parse(first) {
            return Some(c);
        }
        for index in 1..configurations.min(8) {
            let Some(head) = self.get_descriptor(address, 2, index, 9).filter(|h| h.len() == 9 && h[1] == 2) else {
                continue;
            };
            let total = u16::from_le_bytes([head[2], head[3]]).min(DATA_MAX as u16);
            if let Some(c) = self.get_descriptor(address, 2, index, total).and_then(|b| crate::ecm::Config::parse(&b)) {
                return Some(c);
            }
        }
        None
    }

    /// A device no driver here takes is still on the bus, addressed and unconfigured: its classes say what it is.
    fn describe_undriven(&self, address: u8, place: &str, config: &Configuration) {
        let d = self.device(address).unwrap().descriptor;
        let triple = |c: u8, s: u8, p: u8| format!("{c:02x}/{s:02x}/{p:02x}");
        let interfaces: Vec<String> = config.defaults().map(|i| triple(i.class, i.subclass, i.protocol)).collect();
        // Wireless controller, RF, Bluetooth programming interface (USB class codes, base class E0h).
        let bluetooth = (d[4], d[5], d[6]) == (0xe0, 1, 1) || interfaces.iter().any(|i| i == "e0/01/01");
        println!("{place}: address {address}: class {}, interfaces {}: nothing here drives it{}", triple(d[4], d[5], d[6]),
            if interfaces.is_empty() { String::from("none") } else { interfaces.join(" ") },
            if bluetooth { " (a Bluetooth controller)" } else { "" });
    }

    fn set_configuration(&mut self, address: u8, value: u8) -> bool {
        match self.control(address, [0, 9, value, 0, 0, 0, 0, 0], CONTROL_MS) {
            Ok(_) => true,
            Err(code) => {
                println!("{}: SET_CONFIGURATION {value} failed: {}", self.at(address), crate::ohci_hw::cc_name(code));
                false
            }
        }
    }

    /// A boot keyboard or mouse: boot protocol (or report protocol for a mouse whose report layout was read, as the
    /// xHCI engine does), no idle repeats, and its interrupt endpoint polled.
    fn start_input(&mut self, address: u8, place: &str, iface: u8, kind: Hid, endpoint: crate::usb_config::EndpointDescriptor,
        report_length: Option<u16>) {
        let format = match (kind, report_length) {
            (Hid::Mouse, Some(len)) if len > 0 && len as usize <= DATA_MAX => {
                let [lo, hi] = len.to_le_bytes();
                match self.control(address, [0x81, 6, 0, 0x22, iface, 0, lo, hi], CONTROL_MS) {
                    Ok(got) => parse_mouse(&self.data(address, got)),
                    Err(_) => None,
                }
            }
            _ => None,
        };
        if let Some(f) = &format {
            println!("{place}: mouse format read, wheel: {}", f.has_wheel());
        }
        let _ = self.control(address, [0x21, 0x0b, u8::from(format.is_some()), 0, iface, 0, 0, 0], CONTROL_MS);
        let _ = self.control(address, [0x21, 0x0a, 0, 0, iface, 0, 0, 0], CONTROL_MS);
        let d = self.device(address).unwrap();
        let (low_speed, slot) = (d.low_speed, d.inputs);
        let buffer = d.page.view();
        let ed = match self.e.open(Endpoint { address, number: endpoint.number(), kind: Kind::Interrupt, input: true,
            low_speed, max_packet: endpoint.max_packet, interval: endpoint.interval }) {
            Ok(ed) => ed,
            Err(e) => {
                println!("{place}: input endpoint not opened: {e:?}");
                return;
            }
        };
        self.devices[address as usize].as_mut().unwrap().inputs += 1;
        let mut input = Input { address, ed, buffer, at: INPUT_AT + slot * INPUT_BYTES,
            len: (endpoint.max_packet as usize).clamp(1, INPUT_BYTES), kind, format, last: [0; 8],
            // Startup reports are drained before held keys are tracked, as in Linux usbhid_open (and the xHCI engine).
            drain_until: if kind == Hid::Keyboard { sys::clock() + 50_000_000 } else { 0 },
            xfer: 0, reports: 0, errors: 0 };
        match self.e.transfer(ed, input.buffer.iova as u32 + input.at as u32, input.len) {
            Ok(x) => input.xfer = x,
            Err(e) => {
                println!("{place}: input transfer not queued: {e:?}");
                self.e.close(ed);
                return;
            }
        }
        self.inputs.push(input);
        println!("{place}: {} ready", if kind == Hid::Keyboard { "keyboard" } else { "mouse" });
    }

    /// A report from a keyboard or mouse: delivered, and the next transfer queued.
    fn input_done(&mut self, i: usize, d: Done) {
        let observed = sys::clock();
        let e = &mut self.inputs[i];
        if d.cc == 0 {
            e.errors = 0;
            e.reports += 1;
            dma_acquire();
            let report = &e.buffer.slice()[e.at..e.at + d.actual.min(e.len)];
            let mut r = [0u8; 8];
            let n = report.len().min(8);
            r[..n].copy_from_slice(&report[..n]);
            let draining = e.kind == Hid::Keyboard && observed < e.drain_until;
            match e.kind {
                Hid::Keyboard if draining => {}
                Hid::Keyboard => {
                    if let Some(s) = &mut self.seat {
                        s.keyboard(&r, &e.last);
                    }
                    for k in crate::hid_boot::pressed(&r, &e.last) {
                        if self.seat.is_none() {
                            println!("key {}", crate::hid_boot::key_name(k, r[0]));
                        }
                        self.seen.0 |= k == 0x04;
                        self.seen.1 |= k == 0x05;
                    }
                }
                Hid::Mouse => {
                    let parsed = match &e.format {
                        Some(format) => format.read(report),
                        None => Some(MouseReport { buttons: r[0], dx: r[1] as i8 as i32, dy: r[2] as i8 as i32, wheel: 0 }),
                    };
                    if let Some(MouseReport { buttons, dx, dy, wheel }) = parsed {
                        match &mut self.seat {
                            Some(s) => s.mouse(buttons, dx, dy, wheel),
                            None => println!("mouse dx {dx} dy {dy} wheel {wheel} buttons {buttons:#x}"),
                        }
                        self.seen.2 |= dx != 0 || dy != 0;
                        self.seen.3 |= buttons & 1 != 0;
                    }
                }
            }
            if !draining {
                e.last = r;
            }
        } else {
            e.errors += 1;
            if e.errors <= 3 {
                println!("{} address {}: input transfer ended with {} ({})", self.name, e.address,
                    crate::ohci_hw::cc_name(d.cc), d.cc);
            }
        }
        let e = &mut self.inputs[i];
        // A device that fails every report is leaving: its removal stops this, and until then it is asked less.
        if e.errors > 16 {
            return;
        }
        let (ed, at, len) = (e.ed, e.buffer.iova as u32 + e.at as u32, e.len);
        match self.e.transfer(ed, at, len) {
            Ok(x) => self.inputs[i].xfer = x,
            Err(error) => println!("{}: input transfer not queued: {error:?}", self.name),
        }
    }

    /// A hub: its ports powered, its status change endpoint polled, and what's already on it attached.
    fn configure_hub(&mut self, address: u8, place: &str, status_endpoint: Option<(u8, u16, u8)>) {
        let Some(d) = self.get_descriptor_class(address, 0x29, 9) else {
            println!("{place}: no hub descriptor");
            return;
        };
        if d.len() < 7 || d[1] != 0x29 || d[2] == 0 || d[2] > 15 {
            println!("{place}: unsupported hub descriptor {d:02x?}");
            return;
        }
        let ports = d[2];
        let power_delay = (d[5] as u64 * 2).max(100);
        self.devices[address as usize].as_mut().unwrap().hub = true;
        for port in 1..=ports {
            let _ = self.hub_port_feature(address, port, 8, true);
        }
        self.delay_ms(power_delay);
        match status_endpoint {
            Some((number, mps, interval)) => {
                let len = (mps as usize).clamp(1, 8);
                match self.e.open(Endpoint { address, number, kind: Kind::Interrupt, input: true, low_speed: false,
                    max_packet: mps, interval }) {
                    Ok(ed) => {
                        let mut pipe = HubPipe { address, ed, ports, len, xfer: 0, errors: 0 };
                        let at = self.device(address).unwrap().page.iova as u32 + HUB_REPORT as u32;
                        match self.e.transfer(ed, at, len) {
                            Ok(x) => {
                                pipe.xfer = x;
                                self.hubs.push(pipe);
                            }
                            Err(e) => println!("{place}: hub status transfer not queued: {e:?}"),
                        }
                    }
                    Err(e) => println!("{place}: hub status endpoint not opened: {e:?}"),
                }
            }
            None => println!("{place}: no status change endpoint; its ports won't report plugging"),
        }
        println!("{place}: hub with {ports} ports ready");
        for port in 1..=ports {
            let Some((status, changes)) = self.hub_port_status(address, port) else { continue };
            self.hub_clear_changes(address, port, changes);
            if status & 1 != 0 {
                self.hub_attach(address, port);
            }
        }
    }

    fn get_descriptor_class(&mut self, address: u8, kind: u8, len: u16) -> Option<Vec<u8>> {
        let [lo, hi] = len.to_le_bytes();
        let got = self.control(address, [0xa0, 6, 0, kind, 0, 0, lo, hi], CONTROL_MS).ok()?;
        Some(self.data(address, got))
    }

    fn hub_port_feature(&mut self, hub: u8, port: u8, feature: u8, set: bool) -> bool {
        self.control(hub, [0x23, if set { 3 } else { 1 }, feature, 0, port, 0, 0, 0], CONTROL_MS).is_ok()
    }

    /// A hub port's status and change bits.
    fn hub_port_status(&mut self, hub: u8, port: u8) -> Option<(u16, u16)> {
        let got = self.control(hub, [0xa3, 0, 0, 0, port, 0, 4, 0], CONTROL_MS).ok()?;
        let b = self.data(hub, got);
        (b.len() == 4).then(|| (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]])))
    }

    fn hub_clear_changes(&mut self, hub: u8, port: u8, changes: u16) {
        for (bit, feature) in [(0, 16), (1, 17), (2, 18), (3, 19), (4, 20)] {
            if changes & (1 << bit) != 0 {
                self.hub_port_feature(hub, port, feature, false);
            }
        }
    }

    /// Resets a hub port with a device on it and sets the device up, with more tries if it doesn't answer.
    fn hub_attach(&mut self, hub: u8, port: u8) {
        for attempt in 0..ATTACH_TRIES {
            if self.hub_attach_once(hub, port) {
                return;
            }
            match self.hub_port_status(hub, port) {
                Some((status, _)) if status & 1 != 0 => {}
                _ => return,
            }
            println!("{} hub {hub} port {port}: device didn't answer, attempt {}", self.name, attempt + 1);
            self.delay_ms(ATTACH_RETRY_MS);
        }
    }

    fn hub_attach_once(&mut self, hub: u8, port: u8) -> bool {
        if !self.hub_port_feature(hub, port, 4, true) {
            return true;
        }
        let end = sys::after_ms(1000);
        let mut ready = None;
        while sys::clock() < end {
            self.delay_ms(10);
            let Some((status, changes)) = self.hub_port_status(hub, port) else { break };
            if status & 1 == 0 || status & 8 != 0 {
                break;
            }
            if status & 0x10 == 0 && status & 2 != 0 {
                ready = Some((status, changes));
                break;
            }
        }
        let Some((status, changes)) = ready else {
            println!("{} hub {hub} port {port}: reset did not enable the device", self.name);
            return false;
        };
        self.hub_clear_changes(hub, port, changes);
        // Reset recovery before the first control transfer (USB 2.0 7.1.7.5).
        self.delay_ms(10);
        let low_speed = status & 0x200 != 0;
        let Some(path) = self.device(hub).and_then(|h| h.path.child(hub, 1, port, if low_speed { 2 } else { 1 })) else {
            println!("{} hub {hub} port {port}: maximum USB depth reached", self.name);
            return true;
        };
        self.enumerate(path, low_speed, Some((hub, port)))
    }

    /// A hub's status change report: its ports looked at, and the next report asked for.
    fn hub_done(&mut self, d: Done) {
        let Some(i) = self.hubs.iter().position(|h| h.ed == d.ed && h.xfer == d.xfer) else { return };
        let (hub, ports, len) = (self.hubs[i].address, self.hubs[i].ports, self.hubs[i].len);
        if d.cc == 0 {
            self.hubs[i].errors = 0;
            dma_acquire();
            let bitmap = self.device(hub).map(|h| h.page.slice()[HUB_REPORT..HUB_REPORT + d.actual.min(len)].to_vec())
                .unwrap_or_default();
            if bitmap.first().is_some_and(|b| b & 1 != 0) {
                self.hub_status_change(hub);
            }
            for port in changed_ports(&bitmap, ports).collect::<Vec<_>>() {
                self.hub_port_change(hub, port);
            }
        } else {
            self.hubs[i].errors += 1;
            println!("{} hub {hub}: status report ended with {} ({})", self.name, crate::ohci_hw::cc_name(d.cc), d.cc);
            if self.hubs[i].errors > 3 {
                println!("{} hub {hub}: not watching its ports", self.name);
                return;
            }
        }
        // The hub may have left meanwhile (a port change removed it, or it was behind one).
        let Some(i) = self.hubs.iter().position(|h| h.ed == d.ed) else { return };
        let Some(at) = self.device(hub).map(|h| h.page.iova as u32 + HUB_REPORT as u32) else { return };
        match self.e.transfer(self.hubs[i].ed, at, len) {
            Ok(x) => self.hubs[i].xfer = x,
            Err(e) => println!("{} hub {hub}: status transfer not queued: {e:?}", self.name),
        }
    }

    /// A hub-wide local power or over-current change: acknowledged, or the hub reports it forever.
    fn hub_status_change(&mut self, hub: u8) {
        let Ok(4) = self.control(hub, [0xa0, 0, 0, 0, 0, 0, 4, 0], CONTROL_MS) else { return };
        let b = self.data(hub, 4);
        let changes = u16::from_le_bytes([b[2], b[3]]);
        for (bit, feature) in [(0, 0), (1, 1)] {
            if changes & (1 << bit) != 0 {
                let _ = self.control(hub, [0x20, 1, feature, 0, 0, 0, 0, 0], CONTROL_MS);
            }
        }
    }

    /// A hub port changed: the device there left, a new one came, or both.
    fn hub_port_change(&mut self, hub: u8, port: u8) {
        if self.device(hub).is_none() {
            return;
        }
        let Some((status, changes)) = self.hub_port_status(hub, port) else { return };
        self.hub_clear_changes(hub, port, changes);
        let child = (1..ADDRESSES).find(|&c| self.devices[c].as_ref().is_some_and(|d| d.parent == Some((hub, port))));
        let plan = port_plan(child.is_some(), status & 1 != 0, changes & 1 != 0);
        if plan.remove {
            self.remove_device(child.unwrap() as u8);
        }
        if plan.attach {
            // Contacts settle before the reset (USB 2.0 7.1.7.3).
            self.delay_ms(100);
            if self.hub_port_status(hub, port).is_some_and(|(status, _)| status & 1 != 0) {
                self.hub_attach(hub, port);
            }
        }
    }

    /// Root ports: what changed (or, at `first`, what is there) is removed and attached.
    fn root_ports(&mut self, first: bool) {
        for port in 1..=self.e.ports {
            for _ in 0..8 {
                let p = self.e.port(port);
                if p.changes == 0 && !first {
                    break;
                }
                self.e.clear_port_changes(port);
                let present = (1..ADDRESSES).find(|&a| self.devices[a].as_ref()
                    .is_some_and(|d| d.parent.is_none() && d.path.root as usize == port));
                // A connection the port shows differently from when it was last acted on is a change too, whether or
                // not the port's change bit says so.
                let changed = p.connect_changed || p.connected != self.root_connected[port] || first && present.is_none();
                let plan = port_plan(present.is_some(), p.connected, changed);
                if plan.remove {
                    self.remove_device(present.unwrap() as u8);
                }
                if plan.attach {
                    self.delay_ms(100);
                    if self.e.port(port).connected {
                        self.root_attach(port);
                    }
                }
                self.root_connected[port] = p.connected;
                if self.e.port(port).changes == 0 {
                    break;
                }
            }
            self.root_unannounced[port] = None;
        }
        self.e.root_rearm();
    }

    /// The main loop's look at the root ports: a status that changed is logged, and a change that the root hub's
    /// interrupt hasn't announced for `ROOT_UNANNOUNCED_NS` is acted on as if it had.
    fn watch_root_ports(&mut self) {
        let now = sys::clock();
        for port in 1..=self.e.ports {
            let raw = self.e.port_raw(port);
            let shown = raw & ROOT_SHOWN;
            if shown != self.root_status[port] {
                self.root_logged[port] += 1;
                if self.root_logged[port] <= ROOT_LOG_LINES {
                    println!("{} root port {port}: {:#x} -> {shown:#x} ({}){}", self.name, self.root_status[port],
                        port_words(shown), if self.root_logged[port] == ROOT_LOG_LINES {
                            "; no more of this port's changes are logged" } else { "" });
                }
                self.root_status[port] = shown;
            }
            let p = crate::ohci_hw::Port::read(raw);
            if p.changes == 0 && p.connected == self.root_connected[port] {
                self.root_unannounced[port] = None;
                continue;
            }
            if self.e.root_changed {
                continue;
            }
            match self.root_unannounced[port] {
                None => self.root_unannounced[port] = Some(now),
                Some(at) if now - at >= ROOT_UNANNOUNCED_NS => {
                    self.root_found += 1;
                    if self.root_found <= 8 {
                        println!("{} root port {port}: a change found by looking, without the root hub's interrupt \
                            ({raw:#x}, {} so far)", self.name, self.root_found);
                    }
                    self.e.root_changed = true;
                }
                Some(_) => {}
            }
        }
    }

    fn root_attach(&mut self, port: usize) {
        for attempt in 0..ATTACH_TRIES {
            match self.e.reset_port(port) {
                Some(p) => {
                    self.delay_ms(10);
                    if self.enumerate(Path::root(port as u8).unwrap(), p.low_speed, None) {
                        return;
                    }
                }
                None => println!("{} port {port}: reset did not enable the device (status {:#x})", self.name, self.e.port_raw(port)),
            }
            if !self.e.port(port).connected {
                return;
            }
            println!("{} port {port}: device didn't answer, attempt {}", self.name, attempt + 1);
            self.delay_ms(ATTACH_RETRY_MS);
        }
    }

    /// Takes a device off the bus records, with everything behind it, children first.
    fn remove_device(&mut self, address: u8) -> bool {
        let mut clean = true;
        let children: Vec<u8> = (1..ADDRESSES)
            .filter(|&c| self.devices[c].as_ref().is_some_and(|d| d.parent.is_some_and(|p| p.0 == address)))
            .map(|c| c as u8).collect();
        for child in children {
            clean &= self.remove_device(child);
        }
        let Some(d) = self.devices[address as usize].take() else { return clean };
        let place = format!("{} port {}", self.name, location(d.path));
        let (mut keyboard, mut mouse) = (false, false);
        for input in self.inputs.iter().filter(|i| i.address == address) {
            keyboard |= input.kind == Hid::Keyboard;
            mouse |= input.kind == Hid::Mouse;
            self.e.close(input.ed);
        }
        self.inputs.retain(|i| i.address != address);
        for hub in self.hubs.iter().filter(|h| h.address == address) {
            self.e.close(hub.ed);
        }
        self.hubs.retain(|h| h.address != address);
        if let Some(ch) = self.network_at(address) {
            self.network_removed(ch);
        }
        if self.bluetooth_at(address) {
            self.bluetooth_removed();
        }
        if self.storage.as_ref().is_some_and(|s| s.address() == address) {
            let s = self.storage.take().unwrap();
            self.e.close(s.endpoints().0);
            self.e.close(s.endpoints().1);
            self.storage_kept = Some(s.keep());
            println!("disk: removed; its window is kept for its client");
        }
        self.e.close(d.ep0);
        self.deferred.retain(|x| self.e.spec(x.ed).is_some());
        drop(d.page);
        // SAFETY: every endpoint of the device is out of the schedule and past the controller (`Engine::close`), so
        // nothing reaches its memory, and the views above were its last users.
        if let Err(e) = unsafe { self.e.space.free_group(GROUP + address as u32) } {
            clean = false;
            println!("{place}: freeing DMA: {e:?}");
        }
        if let Some(seat) = &mut self.seat && (keyboard || mouse) {
            // A device can leave with a key or button down.
            if let Err(e) = seat.release_reset_hid(keyboard, mouse, sys::after_ms(50)) {
                clean = false;
                println!("{place}: input release: {e:?}");
            }
        }
        println!("{place}: address {address} removed");
        self.report_usage();
        clean
    }

    fn report_usage(&self) {
        let (buffers, bytes) = self.e.space.usage();
        println!("{}: {} devices, {} endpoints, {} hubs, {} descriptors, {buffers} DMA buffers ({} KiB)", self.name,
            self.devices.iter().flatten().count(), self.e.endpoints(), self.hubs.len(), self.e.slots_used(), bytes >> 10);
    }

    /// The controller reset (no DMA, no interrupt), its pin off its line and bus mastering off, and with no IOMMU,
    /// its memory given back.
    fn shut_down(&mut self) {
        let quiet = self.e.stop();
        let _ = self.pci.disable_irqs();
        let _ = sys::close(self.e.irq.irq);
        let reclaimed = match self.pci.config_read(4, 2) {
            Ok(command) => self.pci.config_write(4, 2, command & !4).is_ok(),
            Err(_) => false,
        };
        #[allow(unused_mut)]
        let mut given_back = false;
        #[cfg(any(target_arch = "x86", target_arch = "riscv64"))]
        if quiet && reclaimed && self.e.physical {
            // SAFETY: the controller is in reset with bus mastering off, and nothing here touches its memory again.
            given_back = unsafe { self.e.space.reclaim_physical_quiescent() }.is_ok();
        }
        println!("{}: stopped, reset {quiet}, bus mastering off {reclaimed}, memory given back {given_back}", self.name);
    }
}

pub fn run(b: Bootstrap, pci: Pci, info: Info) -> i32 {
    let name = format!("ohci {}", dross_rt::pci::bdf_string(info.bdf));
    let dev = match pci.open(info.bdf) {
        Ok(d) => d,
        Err(e) => {
            println!("{name}: not opened: {e:?}");
            return 1;
        }
    };
    // Memory decoding on; bus mastering as the BIOS left it until the handoff, as Linux's early quirk leaves it: a
    // BIOS still running its schedule when asked to let go would otherwise see its controller fail mid-frame.
    let command = dev.config_read(4, 2).expect("PCI command");
    dev.config_write(4, 2, command | 2).expect("memory decoding");
    // The VAIO's BIOS parks one controller's registers at 0xe0000, below 1 MiB and in no memory map entry
    // (vaio/HARDWARE.md): if they can't be mapped, say where they were.
    let m = match dev.map_bar(0) {
        Ok(m) => m,
        Err(e) => {
            let bar = dev.config_read(0x10, 4).unwrap_or(0);
            println!("{name}: registers at {bar:#x} not mapped: {e:?}");
            return 1;
        }
    };
    println!("{name}: {:04x}:{:04x}, registers {:#x} bytes, command was {command:#x}", info.vendor, info.device, m.len());
    let physical = b.handle("resource/dma-physical");
    let started = unsafe {
        // SAFETY: this run owns the controller's bus mastering through pcid, which turns it off when the run ends; the
        // controller is reset before bus mastering is turned on (`Engine::start`), so nothing an earlier run or the
        // BIOS left runs on the new memory.
        Engine::start(name.clone(), info.vendor, info.device, m, || {
            let space = match physical {
                #[cfg(any(target_arch = "x86", target_arch = "riscv64"))]
                Some(authority) => (dross_rt::pci::DmaSpace::trusted_physical(authority), true),
                _ => (dev.dma_space()?, false),
            };
            let n = sys::notify_create()?;
            let irq = dev.enable_msi(n, 1)?;
            println!("{name}: {} interrupt, {} DMA", if irq.is_wired() { "wired" } else { "message-signalled" },
                if space.1 { "physical" } else { "translated" });
            Ok((space.0, space.1, irq))
        }, || dev.enable().expect("bus mastering"))
    };
    let e = match started {
        Ok(e) => e,
        Err(error) => {
            println!("{name}: not started: {error:?}");
            return 1;
        }
    };
    if let Some(taken) = b.handle("bios-usb") {
        let _ = sys::channel_write(taken, b"taken", &[]);
    }
    let program = b.value("program").unwrap_or("usbd");
    // Each controller's run is its own writer on the seat.
    let writer = match b.value("controller") {
        Some(_) => format!("{program}-{:04x}", info.bdf),
        None => String::from(program),
    };
    let supervisor = dross_rt::service::Service::from(&b);
    let mut usb = Usb {
        e,
        pci: dev,
        devices: (0..ADDRESSES).map(|_| None).collect(),
        inputs: Vec::new(),
        hubs: Vec::new(),
        deferred: VecDeque::new(),
        looked: Vec::new(),
        seat: seat::Seat::from_bootstrap(&b, &writer),
        storage: None,
        storage_kept: None,
        storage_generation: 0,
        block: dross_rt::protocol::block::Handshake::of_run(supervisor.start()),
        channels: network::Channel::from_bootstrap(&b),
        bluetooth: bluetooth::Bluetooth::from_bootstrap(&b),
        root_status: Vec::new(),
        root_connected: Vec::new(),
        root_unannounced: Vec::new(),
        root_logged: Vec::new(),
        root_found: 0,
        seen: (false, false, false, false),
        name,
    };
    usb.serve(&b, &supervisor)
}

impl Usb {
    fn serve(&mut self, b: &Bootstrap, supervisor: &dross_rt::service::Service) -> i32 {
        let report = b.handle("report");
        let mut block = b.handle("block");
        let notification = self.e.irq.notification;
        if let Some(ch) = block {
            let _ = sys::channel_bind(ch, notification, BLOCK_EVENT);
            // A run after a crash may owe the client an answer (see the xHCI engine's serve).
            let _ = dross_rt::protocol::block::announce_with(&self.block, ch);
        }
        if supervisor.start() > 1 {
            println!("disk: an earlier run's client gets ESTALE until it asks for this run's window");
        }
        if let Some(stop) = supervisor.stop_channel() {
            let _ = sys::channel_bind(stop, notification, STOP_EVENT);
        }
        for c in &self.channels {
            let _ = sys::channel_bind(c.handle(), notification, network::ETHERNET_EVENT);
        }
        if !self.channels.is_empty() {
            println!("{}: Ethernet channels: {}", self.name,
                self.channels.iter().map(|c| c.describe()).collect::<Vec<_>>().join(", "));
        }
        if let Some(b) = &self.bluetooth {
            let _ = sys::channel_bind(b.handle(), notification, bluetooth::BLUETOOTH_EVENT);
            println!("{}: hci channel: Bluetooth controllers (class e0/01/01)", self.name);
        }
        let ports = self.e.ports;
        self.root_status = (0..=ports).map(|port| if port == 0 { 0 } else { self.e.port_raw(port) & ROOT_SHOWN }).collect();
        self.root_connected = alloc::vec![false; ports + 1];
        self.root_unannounced = alloc::vec![None; ports + 1];
        self.root_logged = alloc::vec![0; ports + 1];
        println!("{}: root ports at the start: {}", self.name, (1..=ports)
            .map(|port| format!("{port} {:#x} ({})", self.root_status[port], port_words(self.root_status[port])))
            .collect::<Vec<_>>().join(", "));
        self.e.enable_interrupts();
        self.root_ports(true);
        println!("input ready");
        let mut sleep = b.handle("s3-owner");
        let mut gate = dross_rt::protocol::vaio_sleep::Gate::default();
        let mut saved = sleep::Snapshot::default();
        let mut reported = false;
        loop {
            if let Some(ch) = sleep {
                if let Err(e) = gate.poll(ch, |r| self.sleep_request(r, &mut saved, b.handle("block").is_some())) {
                    println!("{}: sleep channel: {e:?}", self.name);
                    sleep = None;
                }
            }
            if gate.parked() {
                // No PCI/MMIO, client work, hotplug or replacement. The retained shared line
                // must still be answered when the interrupt is someone else's.
                let _ = self.e.irq.wait(sys::after_ms(20));
                continue;
            }
            if supervisor.supervised() && supervisor.stop_requested() {
                println!("USB: stopping (run {})", supervisor.start());
                self.network_stop();
                self.bluetooth_stop();
                self.flush_disk_for_stop();
                self.shut_down();
                return 0;
            }
            if let Some(why) = self.e.dead {
                println!("{}: controller failed ({why}); stopping", self.name);
                self.shut_down();
                return 1;
            }
            self.e.service();
            while let Some(d) = self.deferred.pop_front().or_else(|| self.e.done.pop_front()) {
                self.dispatch(d, false);
            }
            self.looked.clear();
            self.watch_root_ports();
            if self.e.root_changed {
                self.root_ports(false);
            }
            if let (Some(r), false, (true, true, true, true)) = (report, reported, self.seen) {
                let _ = sys::channel_write(r, b"keyboard and mouse ok", &[]);
                let _ = sys::close(r);
                reported = true;
            }
            self.network_poll();
            self.bluetooth_poll();
            if let Some(ch) = block && let Err(e) = self.storage_serve(ch) {
                println!("block: {e:?}; closing");
                block = None;
            }
            let next = self.seat.as_mut().and_then(|s| s.flush());
            if !self.e.done.is_empty() || !self.deferred.is_empty() || self.e.root_changed {
                continue;
            }
            let _ = self.e.irq.wait(next.unwrap_or(sys::after_ms(100)).min(sys::after_ms(100)));
        }
    }
}

/// usbd's engine for the controller `%controller` names, or the first xHCI, else the first OHCI.
pub fn choose(b: &Bootstrap, pci: &Pci) -> Option<Info> {
    let functions = pci.list().ok()?;
    match b.value_u64("controller") {
        Some(bdf) => functions.into_iter().find(|f| f.bdf as u64 == bdf && f.class == CLASS),
        None if functions.iter().any(|f| f.class == 0x0c0330) => None,
        None => functions.into_iter().find(|f| f.class == CLASS),
    }
}
