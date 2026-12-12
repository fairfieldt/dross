//! usbd: an xHCI driver for USB keyboards, mice (HID boot protocol) and one mass storage device.
//!
//! It takes the controller from the firmware, sets up the command and event rings, enumerates the devices on
//! the root ports and configures the HID boot interfaces it finds. Given a `seat` channel (init.conf), it sends
//! keys and pointer moves to the display server as the desktop's input packets (`dross_rt::seat`); otherwise it logs
//! them. A bulk-only mass storage device is served as a block device on `block` (`storage.rs`). Boot-attached
//! USB 2 and SuperSpeed hubs are traversed and watched: devices come and go on root and hub ports (`hub.rs`,
//! `Xhci::remove_device`). The Mac Pro 6,1's rear ports are on a Fresco Logic FL1100 xHCI (1b73:1100).

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use dross_rt::io::{dma_acquire, dma_release};
use oscar_desktop::hid::{MouseFormat, MouseReport, parse_mouse};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{DmaBuffer, DmaSpace, IrqEvent, Mmio, Pci};
use dross_rt::{println, sys, Error, Handle};
use crate::topology::{Path, port_plan};
use crate::ep0;

use dross_rt::seat;
#[path = "storage.rs"]
mod storage;
#[path = "hub.rs"]
mod hub;
#[path = "ethernet.rs"]
mod ethernet;
#[path = "power.rs"]
mod power;
#[path = "hid_resume.rs"]
mod hid_resume;


// Operational registers (from CAPLENGTH).
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;
const PORTSC: usize = 0x400;

const CMD_RUN: u32 = 1;
const CMD_RESET: u32 = 1 << 1;
const CMD_INTE: u32 = 1 << 2;
const STS_HALTED: u32 = 1;
const STS_NOT_READY: u32 = 1 << 11;

const PORT_CONNECTED: u32 = 1;
const PORT_ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
#[cfg(target_arch="riscv64")]
const PORT_POWER: u32 = 1 << 9;
const PORT_CONNECT_CHANGE: u32 = 1 << 17;
const PORT_RESET_CHANGE: u32 = 1 << 21;
/// PORTSC bits that read back what they write (the rest are write-1-to-clear or self-clearing).
const PORT_KEEP: u32 = 0x4e00_ffe9 & !PORT_ENABLED;
const PORT_CHANGES: u32 = 0x00fe_0000;

const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_EP: u32 = 12;
const TRB_EVALUATE: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_SET_DEQUEUE: u32 = 16;
const TRB_RESET_DEVICE: u32 = 17;
const EV_TRANSFER: u32 = 32;
const EV_COMMAND: u32 = 33;
const EV_PORT: u32 = 34;

const RING_TRBS: usize = 256;
/// A device just plugged in can fail its first Address Device with a transaction error: 3 of the stick's
/// 5 physical replugs did (results/rv64-usb-hotplug-20261106/session-3-session.log). Each try resets the port again,
/// as Linux hub_port_connect does with its PORT_INIT_TRIES of 4.
const ATTACH_TRIES: u32 = 4;
const ATTACH_RETRY_MS: u64 = 200;

type Trb = [u32; 4];

fn trb_type(t: &Trb) -> u32 {
    t[3] >> 10 & 0x3f
}

fn code(t: &Trb) -> u32 {
    t[2] >> 24
}

/// A producer ring (commands, transfers), one page with a link TRB at the end.
struct Ring {
    buf: DmaBuffer,
    idx: usize,
    cycle: u32,
}

impl Ring {
    fn clear(&mut self) {
        for off in (0..RING_TRBS*16).step_by(4) {self.buf.write32(off,0);}
        self.idx=0;self.cycle=1;
        let link=(RING_TRBS-1)*16;
        self.buf.write32(link,self.buf.iova as u32);
        self.buf.write32(link+4,(self.buf.iova>>32) as u32);
        self.buf.write32(link+12,TRB_LINK<<10|1<<1);
    }
    fn new(space: &mut DmaSpace) -> Ring {
        let buf = space.alloc(RING_TRBS * 16).expect("ring");
        let r = Ring { buf, idx: 0, cycle: 1 };
        let link = (RING_TRBS - 1) * 16;
        r.buf.write32(link, r.buf.iova as u32);
        r.buf.write32(link + 4, (r.buf.iova >> 32) as u32);
        r.buf.write32(link + 12, TRB_LINK << 10 | 1 << 1);
        r
    }

    /// Adds a TRB (the cycle bit is set here) and returns its device address.
    fn push(&mut self, t: Trb) -> u64 {
        let at = self.idx * 16;
        self.buf.write32(at, t[0]);
        self.buf.write32(at + 4, t[1]);
        self.buf.write32(at + 8, t[2]);
        dma_release();
        self.buf.write32(at + 12, t[3] & !1 | self.cycle);
        let addr = self.buf.iova + at as u64;
        self.idx += 1;
        if self.idx == RING_TRBS - 1 {
            let link = (RING_TRBS - 1) * 16;
            self.buf.write32(link + 12, TRB_LINK << 10 | 1 << 1 | self.cycle);
            self.cycle ^= 1;
            self.idx = 0;
        }
        addr
    }
}

struct Endpoint {
    slot: u8,
    dci: u8,
    ring: Ring,
    buf: DmaBuffer,
    len: u32,
    kind: Hid,
    last: [u8; 8],
    keyboard_drain_until: u64,
    /// Reports received, for tests.
    #[cfg_attr(not(target_arch="riscv64"),allow(dead_code))]
    reports: u32,
    /// A mouse's report format, if it's using its own rather than the boot format.
    format: Option<MouseFormat>,
    controller: Option<deck_input::Controller>,
    controller_seen: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hid {
    Keyboard,
    Mouse,
    DeckMouse,
    DeckController,
}

// Captured 28de:1205 interface 1: two buttons, signed byte X/Y, wheel and pan,
// with no report ID. This interface is not boot subclass; do not send SET_PROTOCOL.
// Keep unfamiliar report layouts out of the fixed boot-mouse decoder.
// Descriptor evidence: results/deck-20261103/hid-reports.json.
const DECK_MOUSE_DESCRIPTOR: &[u8] = b"\x05\x01\x09\x02\xa1\x01\x09\x01\xa1\x00\x05\x09\x19\x01\x29\x02\x15\x00\x25\x01\x75\x01\x95\x02\x81\x02\x75\x06\x95\x01\x81\x01\x05\x01\x09\x30\x09\x31\x15\x81\x25\x7f\x75\x08\x95\x02\x81\x06\x95\x01\x09\x38\x81\x06\x05\x0c\x0a\x38\x02\x95\x01\x81\x06\xc0\xc0";

struct Xhci {
    m: Mmio,
    op: usize,
    rt: usize,
    db: usize,
    ctx_size: usize,
    space: DmaSpace,
    cmd: Ring,
    events: DmaBuffer,
    ev_idx: usize,
    ev_cycle: u32,
    dcbaa: DmaBuffer,
    /// The event ring segment table, kept so a restart can reuse it.
    erst: DmaBuffer,
    contexts: Vec<Option<DmaBuffer>>,
    irq: IrqEvent,
    pending: VecDeque<Trb>,
    ep0: Vec<Option<Ring>>,
    endpoints: Vec<Endpoint>,
    seen: (bool, bool, bool, bool),
    /// The display server's input, when init.conf gives usbd a `seat` channel.
    seat: Option<seat::Seat>,
    /// A mass storage device, served on the `block` channel.
    storage: Option<storage::Storage>,
    /// The window of a disk that went away and who it was: its client keeps both.
    storage_kept: Option<(DmaBuffer, Option<storage::Identity>)>,
    /// How many times a disk has come up, so a client can tell it came back (block protocol GENERATION).
    storage_generation: u64,
    /// The block channel's handshake (dross_rt::protocol::block::Handshake): whether the client holds this run's
    /// window, and this run's GENERATION, whose run half a restarted driver never repeats, so its client mounts again
    /// even when the disk count starts over.
    pub(crate) block: dross_rt::protocol::block::Handshake,
    ethernet: Option<Handle>,
    network: Option<ethernet::Network>,
    /// Keep exact hub/port ancestry, which a route-string nibble can lose for
    /// ports above15. Used to resume downstream links before any TD refill.
    devices: Vec<Option<hub::Device>>,
    /// Status change endpoints of the hubs in `devices`.
    hub_pipes: Vec<hub::Pipe>,
    /// A control transfer on this slot timed out: its ring may be stuck until the slot goes.
    control_lost: Vec<bool>,
    /// Input completions are served inside every wait, so typing goes on while a device sets up. Off where
    /// endpoints must stay as they are: controller power transitions and a slot being disabled.
    input_live: bool,
    /// While a device attaches: when events were last looked at, and the longest time between looks.
    attach_gap: Option<(u64, u64)>,
    /// While a device attaches: the last input report (or the start), the longest time between them, and how many.
    attach_input: (u64, u64, u32),
    /// Disable Slot failed, so the controller may still own a slot's memory: keep it all, attach nothing new.
    wedged: bool,
    /// Probe data can still be controller-owned after a bounded failure.
    resume_scratch: Option<DmaBuffer>,
    hid_leaves: Vec<Option<hid_resume::Leaf>>,
    /// Set only by a completed, exactly matched STALL whose host cleanup passed.
    completed_control_stall: Option<(u8,[u8;8])>,
    last_control_length: Option<u32>,
    input_only: bool,
    /// SET_IDLE's duration for new HID devices, in 4 ms units; zero sends reports only on change. A test
    /// sets it so that a keyboard reports with no one typing, which proves its transfers really flow.
    idle_reports: u8,
    /// Native platforms can enable disks independently of networking.
    storage_enabled: bool,
}

struct Ep0Host<'a> { x: &'a mut Xhci, slot: u8, end: u64 }
impl ep0::Host for Ep0Host<'_> {
    fn state(&self) -> u8 { self.x.ep0_context(self.slot).0 }
    fn dequeue(&self) -> u64 { self.x.ep0_context(self.slot).1 }
    fn reset(&mut self) -> Option<u8> {
        self.x.command_until([0,0,0,TRB_RESET_EP<<10|1<<16|(self.slot as u32)<<24],self.end)
            .map(|e|code(&e) as u8)
    }
    fn set_dequeue(&mut self, dequeue: u64) -> Option<u8> {
        self.x.command_until([dequeue as u32,(dequeue>>32) as u32,0,
            TRB_SET_DEQUEUE<<10|1<<16|(self.slot as u32)<<24],self.end).map(|e|code(&e) as u8)
    }
}

impl Xhci {
    fn wait(&self, what: &str, done: impl FnMut() -> bool) {
        self.wait_ms(what, 1000, done);
    }

    fn wait_ms(&self, what: &str, ms: u64, mut done: impl FnMut() -> bool) {
        let start = sys::clock();
        let end = sys::after_ms(ms);
        loop {
            // Read the clock first: a pause of this thread between the two must not look like the device's delay.
            let late = sys::clock() > end;
            if done() {
                break;
            }
            if late {
                panic!("timed out waiting for {what}: USBCMD {:#x} USBSTS {:#x}", self.opr(USBCMD), self.opr(USBSTS));
            }
            sys::yield_now();
        }
        let took = (sys::clock() - start) / 1_000_000;
        if took >= 100 {
            println!("{what} took {took} ms");
        }
    }

    fn opr(&self, r: usize) -> u32 {
        self.m.read32(self.op + r)
    }
    fn opw(&self, r: usize, v: u32) {
        self.m.write32(self.op + r, v)
    }
    fn opw64(&self, r: usize, v: u64) {
        self.m.write32(self.op + r, v as u32);
        self.m.write32(self.op + r + 4, (v >> 32) as u32);
    }
    fn portsc(&self, port: usize) -> u32 {
        self.opr(PORTSC + 0x10 * (port - 1))
    }
    fn set_portsc(&self, port: usize, v: u32) {
        self.opw(PORTSC + 0x10 * (port - 1), v)
    }
    fn doorbell(&self, slot: u8, target: u8) {
        self.m.write32(self.db + slot as usize * 4, target as u32);
    }

    /// The next event, if the controller has posted one.
    fn poll_event(&mut self) -> Option<Trb> {
        if let Some((last, longest)) = &mut self.attach_gap {
            let now = sys::clock();
            *longest = (*longest).max(now - *last);
            *last = now;
        }
        let at = self.ev_idx * 16;
        let c = self.events.read32(at + 12);
        if c & 1 != self.ev_cycle {
            return None;
        }
        dma_acquire();
        let t = [self.events.read32(at), self.events.read32(at + 4), self.events.read32(at + 8), c];
        self.ev_idx += 1;
        if self.ev_idx == RING_TRBS {
            self.ev_idx = 0;
            self.ev_cycle ^= 1;
        }
        // Dequeue pointer, clearing Event Handler Busy.
        let erdp = self.events.iova + (self.ev_idx * 16) as u64 | 1 << 3;
        self.m.write32(self.rt + 0x20 + 0x18, erdp as u32);
        self.m.write32(self.rt + 0x20 + 0x1c, (erdp >> 32) as u32);
        Some(t)
    }

    /// Acknowledges the interrupter before the event ring is read, as Linux's xhci_irq does: USBSTS.EINT, then
    /// IMAN.IP. Clearing IP after reading instead lost every event that arrived in between: IP cleared with the event
    /// unread, and Event Handler Busy, set with IP, stays set until that event is consumed, so no later event raised
    /// the interrupt either until a timer woke the loop (hallow: an event waiting at every 100 ms timeout).
    fn acknowledge(&self) {
        self.opw(USBSTS, 1 << 3);
        self.m.write32(self.rt + 0x20, 0b11);
    }

    /// The first event `want` accepts, before `end` (other events wait in `pending`).
    fn try_wait_event(&mut self, end: u64, want: impl Fn(&Trb) -> bool) -> Option<Trb> {
        loop {
            // Read the clock first: a pause of this thread must not lose an event that arrived during it.
            let late = sys::clock() > end;
            self.acknowledge();
            while let Some(t) = self.poll_event() {
                if want(&t) {
                    return Some(t);
                }
                // Serving input or the network touches only its own endpoints and channel, and never waits.
                // Everything else, port changes above all, waits for the main loop: no device goes mid-setup.
                if self.input_live && self.is_input(&t) {
                    self.input_event(&t);
                } else if self.input_live && self.is_network(&t) {
                    self.network_event(&t);
                } else {
                    self.pending.push_back(t);
                }
            }
            // Frames netd has queued go out during the wait too: a disk command takes hundreds of milliseconds,
            // and the network stopped for all of it while only the main loop served it.
            if self.input_live && let Some(mut network) = self.network.take() {
                network.poll(self);
                self.network = Some(network);
            }
            if late {
                return None;
            }
            if self.input_live && let Some(seat) = &mut self.seat {seat.flush();}
            // Anything that arrived since the acknowledgement has raised the interrupt again.
            let _ = self.irq.wait(sys::after_ms(10).min(end));
        }
    }

    /// Waits without stopping input.
    pub(crate) fn delay_ms(&mut self, ms: u64) {
        let _ = self.try_wait_event(sys::after_ms(ms), |_| false);
    }

    /// A device can vanish at any point of its setup, so a command that fails is not fatal.
    fn command(&mut self, t: Trb) -> Option<Trb> {
        let Some(ev)=self.try_command(t,1000) else {
            println!("command type {} timed out",trb_type(&t));
            return None;
        };
        if code(&ev) != 1 {
            println!("command type {} failed with code {}", trb_type(&t), code(&ev));
            return None;
        }
        Some(ev)
    }

    fn try_command(&mut self,t:Trb,ms:u64)->Option<Trb> {
        self.command_until(t,sys::after_ms(ms))
    }

    fn command_until(&mut self,t:Trb,end:u64)->Option<Trb> {
        if sys::clock()>=end {return None;}
        let addr = self.cmd.push(t);
        self.doorbell(0, 0);
        self.try_wait_event(end,|e| trb_type(e)==EV_COMMAND && (e[0] as u64 |(e[1] as u64)<<32)==addr)
    }

    /// `physical`: a board with no IOMMU (riscv64) grants physical DMA itself; there is no domain to ask pcid for.
    fn init(pci: &Pci, bdf: u16, physical: Option<Handle>) -> Xhci {
        let dev = pci.open(bdf).expect("open");
        // Enable MMIO, keeping firmware DMA stopped until our domain and rings exist.
        // Linux pci_enable_device also leaves bus mastering for the later host start.
        let command = dev.config_read(4, 2).expect("PCI command");
        dev.config_write(4, 2, (command | 2) & !4).expect("enable MMIO");
        let m = dev.map_bar(0).expect("bar 0");
        let xh = Self::init_host(Some(dev.info),m,|| {
            #[cfg(target_arch="riscv64")]
            if let Some(authority) = physical {
                // SAFETY: this run owns the controller's bus mastering through pcid; a crash leaves its pins in the
                // kernel, and the next run resets the controller before it enables DMA (ARCHITECTURE.md, five).
                let space = unsafe { DmaSpace::trusted_physical(authority) };
                let n = sys::notify_create().unwrap();
                // QEMU's ECAM has no MSI receiver: the main loop's bounded waits poll instead.
                let irq = dev.enable_msi(n,1).or_else(|error| {
                    println!("xhci: no MSI ({error:?}); polling");
                    IrqEvent::demultiplexed(n,1)
                }).expect("interrupt");
                return (space, irq);
            }
            let _ = physical;
            let space = dev.dma_space().expect("dma space");
            println!("xhci: DMA domain ready");
            let n = sys::notify_create().unwrap();
            let irq = dev.enable_msi(n,1).expect("msi");(space,irq)
        },||dev.enable().expect("enable bus mastering"));
        core::mem::forget(dev);xh
    }

    fn init_host(info: Option<dross_rt::pci::Info>, m:Mmio,
        resources:impl FnOnce()->(DmaSpace,IrqEvent), enable:impl FnOnce()) -> Self {
        let caplen = m.read8(0) as usize;
        let hcs1 = m.read32(0x04);
        let hcs2 = m.read32(0x08);
        let hcc1 = m.read32(0x10);
        let (db, rt) = ((m.read32(0x14) & !3) as usize, (m.read32(0x18) & !0x1f) as usize);
        let max_slots = (hcs1 & 0xff) as usize;
        let ports = (hcs1 >> 24) as usize;
        let scratch = ((hcs2 >> 21 & 0x1f) << 5 | hcs2 >> 27) as usize;
        if let Some(info) = info { println!(
            "xhci {:02x}:{:02x}.{} {:04x}:{:04x} version {:#x}: {} slots, {} ports, {} scratchpad pages, {}-byte contexts",
            info.bdf >> 8, info.bdf >> 3 & 31, info.bdf & 7,
            info.vendor,
            info.device,
            m.read32(0) >> 16,
            max_slots,
            ports,
            scratch,
            if hcc1 & 4 != 0 { 64 } else { 32 }
        ); } else {
            println!("xhci MMIO version {:#x}: {max_slots} slots, {ports} ports, {scratch} scratchpad pages, {}-byte contexts",
                m.read32(0) >> 16, if hcc1 & 4 != 0 { 64 } else { 32 });
        }

        // Take the controller from the firmware (USB legacy support capability).
        let mut x = (hcc1 >> 16) as usize * 4;
        while x != 0 {
            assert!(x.checked_add(8).is_some_and(|end| end <= m.len()), "xHCI extended capability outside BAR");
            let cap = m.read32(x);
            if cap & 0xff == 1 {
                // pci-quirks.c requests ownership only when BIOS-owned is set.
                if cap & 1 << 16 != 0 {
                    println!("xhci: requesting firmware ownership");
                    m.write32(x, cap | 1 << 24);
                    let end = sys::after_ms(1000);
                    while m.read32(x) & 1 << 16 != 0 && sys::clock() < end {
                        sys::yield_now();
                    }
                    if m.read32(x) & 1 << 16 != 0 {
                        println!("firmware kept the controller; taking it anyway");
                        m.write32(x, (cap | 1 << 24) & !(1 << 16));
                    }
                }
                // SMIs off, RW1C events cleared, as in Linux's early handoff.
                m.write32(x + 4, m.read32(x + 4) & 0x000e_1fee | 0xe000_0000);
            }
            let next = (cap >> 8 & 0xff) as usize * 4;
            x = if next == 0 { 0 } else { x + next };
        }
        println!("xhci: firmware handoff complete");

        let (mut space,irq) = resources();
        let cmd = Ring::new(&mut space);
        let events = space.alloc(RING_TRBS * 16).unwrap();
        let erst = space.alloc(4096).unwrap();
        let dcbaa = space.alloc(4096).unwrap();
        let mut xh = Xhci {
            m,
            op: caplen,
            rt,
            db,
            ctx_size: if hcc1 & 4 != 0 { 64 } else { 32 },
            space,
            cmd,
            events,
            ev_idx: 0,
            ev_cycle: 1,
            dcbaa,
            erst,
            contexts: (0..=max_slots).map(|_|None).collect(),
            irq,
            pending: VecDeque::new(),
            ep0: (0..=max_slots).map(|_| None).collect(),
            endpoints: Vec::new(),
            seen: (false, false, false, false),
            seat: None,
            storage: None,
            storage_kept: None,
            storage_generation: 0,
            block: dross_rt::protocol::block::Handshake::of_run(0),
            ethernet: None,
            network: None,
            devices: (0..=max_slots).map(|_| None).collect(),
            hub_pipes: Vec::new(),
            control_lost: alloc::vec![false; max_slots + 1],
            input_live: true,
            attach_gap: None,
            attach_input: (0, 0, 0),
            wedged: false,
            hid_leaves: (0..=max_slots).map(|_| None).collect(),
            completed_control_stall: None,
            last_control_length: None,
            input_only: false,
            idle_reports: 0,
            storage_enabled: true,
            resume_scratch: None,
        };

        // Stop, reset, wait until ready.
        xh.wait("ready", || xh.opr(USBSTS) & STS_NOT_READY == 0);
        xh.opw(USBCMD, xh.opr(USBCMD) & !CMD_RUN);
        xh.wait("halt", || xh.opr(USBSTS) & STS_HALTED != 0);
        xh.opw(USBCMD, CMD_RESET);
        // Linux allows 10 s; one measured Mac Pro reset exceeded 1 s.
        xh.wait_ms("reset", 10_000, || xh.opr(USBCMD) & CMD_RESET == 0 && xh.opr(USBSTS) & STS_NOT_READY == 0);
        // Firmware's rings are gone and the new DMA domain is attached.
        enable();

        xh.opw(CONFIG, max_slots as u32);
        if scratch > 0 {
            let array = xh.space.alloc(4096).unwrap();
            for i in 0..scratch {
                let page = xh.space.alloc(4096).unwrap();
                array.write32(i * 8, page.iova as u32);
                array.write32(i * 8 + 4, (page.iova >> 32) as u32);
                core::mem::forget(page);
            }
            xh.dcbaa.write32(0, array.iova as u32);
            xh.dcbaa.write32(4, (array.iova >> 32) as u32);
            core::mem::forget(array);
        }
        xh.program();
        xh.wait("run", || xh.opr(USBSTS) & STS_HALTED == 0);
        xh
    }

    /// Points a reset controller at the command ring, the device contexts and one event ring segment
    /// for interrupter 0, then runs it.
    fn program(&mut self) {
        self.opw64(DCBAAP, self.dcbaa.iova);
        self.opw64(CRCR, self.cmd.buf.iova | 1);
        self.erst.write32(0, self.events.iova as u32);
        self.erst.write32(4, (self.events.iova >> 32) as u32);
        self.erst.write32(8, RING_TRBS as u32);
        let ir = self.rt + 0x20;
        self.m.write32(ir + 0x08, 1);
        self.m.write32(ir + 0x18, self.events.iova as u32);
        self.m.write32(ir + 0x1c, (self.events.iova >> 32) as u32);
        self.m.write32(ir + 0x10, self.erst.iova as u32);
        self.m.write32(ir + 0x14, (self.erst.iova >> 32) as u32);
        // At most one interrupt per 250 us; interrupter on.
        self.m.write32(ir + 0x04, 1000);
        self.m.write32(ir, 0b11);
        self.opw(USBCMD, CMD_RUN | CMD_INTE);
    }

    /// The cable on a port whose PHY follows the cable changed (`Cable`). Everything on the bus leaves as
    /// if unplugged, the platform rebuilds the PHY and controller for the new cable, and the bus starts
    /// again on the same rings, DMA domain, interrupt and client channels.
    /// Every device leaves as if unplugged, then the controller halts with its interrupter off.
    fn empty_and_halt(&mut self) {
        let roots: Vec<u8> = (1..self.devices.len()).filter(|&slot| self.devices[slot].is_some_and(|d| d.parent.is_none()))
            .map(|slot| slot as u8).collect();
        for slot in roots { self.remove_device(slot); }
        self.opw(USBCMD, self.opr(USBCMD) & !CMD_RUN);
        let end = sys::after_ms(100);
        while self.opr(USBSTS) & STS_HALTED == 0 && sys::clock() < end { core::hint::spin_loop(); }
        self.m.write32(self.rt + 0x20, 0);
    }

    /// For a restart: no device left, and a reset controller that holds no pointer into this run's memory.
    /// A disk's cache to its medium (SYNCHRONIZE CACHE) before a stop takes the controller down: what the client
    /// wrote and didn't flush is on the disk even if the next thing is the machine's reset. Logged.
    fn flush_disk_for_stop(&mut self) {
        if let Some(mut s) = self.storage.take() {
            let status = self.storage_sync(&mut s);
            self.storage = Some(s);
            println!("disk: flushed for the stop ({})", if status == 0 { "ok" } else { "failed" });
        }
    }

    fn quiesce(&mut self) -> Result<(), Error> {
        self.empty_and_halt();
        self.opw(USBCMD, CMD_RESET);
        let end = sys::after_ms(1_000);
        while self.opr(USBCMD) & CMD_RESET != 0 {
            if sys::clock() >= end { return Err(Error::TimedOut); }
            sys::yield_now();
        }
        Ok(())
    }

    fn cable_changed(&mut self, cable: &mut dyn Cable) -> Result<(), Error> {
        self.empty_and_halt();
        cable.rebuild();
        // A slot that would not disable may still own memory: start over without reusing any of it.
        if self.wedged || self.devices.iter().any(|d| d.is_some()) { return self.reinitialize(); }
        self.opw(USBCMD, CMD_RESET);
        let end = sys::after_ms(10_000);
        while self.opr(USBCMD) & CMD_RESET != 0 || self.opr(USBSTS) & STS_NOT_READY != 0 {
            if sys::clock() >= end { return Err(Error::TimedOut); }
            sys::yield_now();
        }
        self.pending.clear();
        self.cmd.clear();
        self.events.slice().fill(0);
        self.ev_idx = 0;
        self.ev_cycle = 1;
        self.opw(CONFIG, (self.contexts.len() - 1) as u32);
        self.program();
        let end = sys::after_ms(100);
        while self.opr(USBSTS) & STS_HALTED != 0 {
            if sys::clock() >= end { return Err(Error::TimedOut); }
            core::hint::spin_loop();
        }
        let _ = self.irq.wait(sys::after_ms(50));
        for port in 1..=(self.m.read32(0x04) >> 24) as usize {
            if self.portsc(port) & PORT_CONNECTED != 0 { self.enumerate(port); }
        }
        Ok(())
    }

    /// Reset the controller after it lost its state and enumerate again, keeping the
    /// DMA domain, interrupt and client channels. Old ring memory stays allocated.
    fn reinitialize(&mut self) -> Result<(), Error> {
        let halted = |x: &Xhci| x.opr(USBSTS) & STS_HALTED != 0;
        self.opw(USBCMD, self.opr(USBCMD) & !CMD_RUN);
        let end = sys::after_ms(100);
        while !halted(self) && sys::clock() < end {
            core::hint::spin_loop();
        }
        self.opw(USBCMD, CMD_RESET);
        let end = sys::after_ms(10_000);
        while self.opr(USBCMD) & CMD_RESET != 0 || self.opr(USBSTS) & STS_NOT_READY != 0 {
            if sys::clock() >= end {
                return Err(Error::TimedOut);
            }
            sys::yield_now();
        }
        let slots = self.contexts.len();
        self.contexts = (0..slots).map(|_| None).collect();
        self.ep0 = (0..slots).map(|_| None).collect();
        self.devices = (0..slots).map(|_| None).collect();
        self.hid_leaves = (0..slots).map(|_| None).collect();
        self.hub_pipes.clear();
        self.control_lost = alloc::vec![false; slots];
        self.wedged = false;
        self.endpoints.clear();
        self.pending.clear();
        self.network = None;
        self.space.forget_groups();
        if let Some(s) = self.storage.take() {
            self.storage_kept = Some(s.keep());
        }
        self.completed_control_stall = None;
        self.last_control_length = None;
        self.resume_scratch = None;
        self.cmd = Ring::new(&mut self.space);
        self.events = self.space.alloc(RING_TRBS * 16)?;
        self.ev_idx = 0;
        self.ev_cycle = 1;
        // The old table stays allocated like the old rings.
        core::mem::forget(core::mem::replace(&mut self.erst, self.space.alloc(4096)?));
        // Slot 0 keeps the firmware-required scratchpad array.
        for slot in 1..slots {
            self.dcbaa.write32(slot * 8, 0);
            self.dcbaa.write32(slot * 8 + 4, 0);
        }
        self.opw(CONFIG, (slots - 1) as u32);
        self.program();
        let end = sys::after_ms(100);
        while halted(self) {
            if sys::clock() >= end {
                return Err(Error::TimedOut);
            }
            core::hint::spin_loop();
        }
        // Give devices time to connect after the reset, as at startup.
        let _ = self.irq.wait(sys::after_ms(50));
        for port in 1..=(self.m.read32(0x04) >> 24) as usize {
            if self.portsc(port) & PORT_CONNECTED != 0 {
                self.enumerate(port);
            }
        }
        Ok(())
    }

    fn input_context(&mut self) -> DmaBuffer {
        self.space.alloc(4096).unwrap()
    }

    /// Dword `dw` of context `index` (0: input control, 1: slot, 2..: endpoint DCI-1) in an input context.
    fn ctx_w(&self, b: &DmaBuffer, index: usize, dw: usize, v: u32) {
        b.write32(index * self.ctx_size + dw * 4, v);
    }

    fn control(&mut self, slot: u8, setup: [u8; 8], data: Option<&DmaBuffer>) -> bool {
        self.last_control_length=None;
        if self.control_lost[slot as usize] {return false;}
        let len = u16::from_le_bytes([setup[6], setup[7]]) as u32;
        let dir_in = setup[0] & 0x80 != 0;
        let trt = if len == 0 { 0 } else if dir_in { 3 } else { 2 };
        let Some(ring) = self.ep0[slot as usize].as_mut() else {return false;};
        let first=ring.push([u32::from_le_bytes(setup[..4].try_into().unwrap()), u32::from_le_bytes(setup[4..].try_into().unwrap()), 8, TRB_SETUP << 10 | 1 << 6 | trt << 16]);
        let data_trb=data.filter(|_|len>0).map(|b|ring.push([b.iova as u32, (b.iova >> 32) as u32, len, TRB_DATA << 10 | (dir_in as u32) << 16 |1<<2]));
        let status_in = len == 0 || !dir_in;
        let addr = ring.push([0, 0, 0, TRB_STATUS << 10 | 1 << 5 | (status_in as u32) << 16]);
        self.doorbell(slot, 1);
        let td=ep0::Transfer{slot,setup:first,data:data_trb,status:addr};
        let end=sys::after_ms(2000);
        let mut progress=ep0::Progress::new(len);
        loop {
            let Some(ev)=self.try_wait_event(end,|e|td.matches(e)) else {
                println!("USB EP0 slot {slot}: timed out, setup{:02x?}",setup);
                self.control_lost[slot as usize]=true;
                return false;
            };
            match progress.observe(td,&ev).unwrap() {
                ep0::Outcome::Complete(actual)=>{self.last_control_length=actual;return actual.is_some();}
                ep0::Outcome::Pending=>continue,
                ep0::Outcome::Error(_)=>{},
            }
            if code(&ev)==6 {
                println!("USB EP0 slot {slot}: cold STALL setup{:02x?} state{}",setup,self.ep0_context(slot).0);
                if self.recover_ep0_stall(slot,sys::after_ms(1000)).is_err() {self.control_lost[slot as usize]=true;}
            }
            return false;
        }
    }

    fn get_descriptor(&mut self, slot: u8, kind: u8, index: u8, len: u16, buf: &DmaBuffer) -> bool {
        let l = len.to_le_bytes();
        self.control(slot, [0x80, 6, index, kind, 0, 0, l[0], l[1]], Some(buf))
    }

    /// Resume-only control transfer. The caller retains `data` even on error:
    /// a timeout does not cancel the TD or license reusing/freeing its backing.
    fn control_bounded(&mut self, slot: u8, setup: [u8; 8], data: Option<&DmaBuffer>, end: u64)
        -> Result<(), dross_rt::Error>
    {
        use dross_rt::Error;
        self.completed_control_stall=None;
        if sys::clock() >= end { return Err(Error::TimedOut); }
        let len = u16::from_le_bytes([setup[6], setup[7]]) as u32;
        if data.is_none() != (len == 0) || data.is_some_and(|b| b.slice().len() < len as usize) {
            return Err(Error::InvalidArgs);
        }
        let dir_in = setup[0] & 0x80 != 0;
        let trt = if len == 0 { 0 } else if dir_in { 3 } else { 2 };
        let ring = self.ep0.get_mut(slot as usize).and_then(Option::as_mut).ok_or(Error::NotFound)?;
        let first = ring.push([u32::from_le_bytes(setup[..4].try_into().unwrap()),
            u32::from_le_bytes(setup[4..].try_into().unwrap()),8,TRB_SETUP<<10|1<<6|trt<<16]);
        let data_trb = data.map(|b| ring.push([b.iova as u32,(b.iova>>32) as u32,len,
            TRB_DATA<<10|(dir_in as u32)<<16|1<<2]));
        let last = ring.push([0,0,0,TRB_STATUS<<10|1<<5|((len == 0 || !dir_in) as u32)<<16]);
        let td=ep0::Transfer{slot,setup:first,data:data_trb,status:last};
        self.doorbell(slot,1);
        let mut progress=ep0::Progress::new(len);
        loop {
            let event = self.try_wait_event(end,|event|td.matches(event)).ok_or(Error::TimedOut)?;
            match progress.observe(td,&event).unwrap() {
                ep0::Outcome::Complete(Some(actual)) if actual==len=>return Ok(()),
                ep0::Outcome::Complete(actual)=>{
                    println!("USB resume EP0 slot {slot}: length{actual:?} expected{len} setup{:02x?}",setup);
                    return Err(Error::Busy);
                }
                ep0::Outcome::Pending=>continue,
                ep0::Outcome::Error(_)=>{},
            }
            println!("USB resume EP0 slot {slot}: completion{} state{} setup{:02x?} event{:08x?} dequeue{:#x}",code(&event),
                self.ep0_context(slot).0,setup,event,self.ep0_context(slot).1);
            // A completed protocol STALL still fails the mandatory probe. Only
            // its known failed TD may be skipped; no retry or reset-resume.
            if code(&event)==6 {
                self.recover_ep0_stall(slot,end)?;
                self.completed_control_stall=Some((slot,setup));
            }
            return Err(Error::Busy);
        }
    }

    fn ep0_context(&self,slot:u8)->(u8,u64) {
        let Some(c)=self.contexts.get(slot as usize).and_then(Option::as_ref) else{return (0,0);};
        (c.read32(self.ctx_size) as u8&7,
            c.read32(self.ctx_size+8) as u64|(c.read32(self.ctx_size+12) as u64)<<32)
    }
    fn recover_ep0_stall(&mut self,slot:u8,end:u64)->Result<(),dross_rt::Error> {
        let ring=self.ep0.get(slot as usize).and_then(Option::as_ref).ok_or(dross_rt::Error::NotFound)?;
        let producer=ring.buf.iova+ring.idx as u64*16|ring.cycle as u64;
        if let Err(failure)=ep0::recover_stall(&mut Ep0Host{x:self,slot,end},producer) {
            println!("USB EP0 slot {slot}: STALL cleanup failed {failure:?} dequeue{:#x} producer{producer:#x}",self.ep0_context(slot).1);
            return Err(if failure.completion.is_none() && sys::clock()>=end {dross_rt::Error::TimedOut}else{dross_rt::Error::Busy});
        }
        println!("USB EP0 slot {slot}: STALL cleaned, state3 dequeue{:#x}",self.ep0_context(slot).1);
        Ok(())
    }

    fn enumerate(&mut self, port: usize) {
        for attempt in 0..ATTACH_TRIES {
            if self.enumerate_once(port) || self.portsc(port) & PORT_CONNECTED == 0 {return;}
            println!("port {port}: device didn't answer, attempt {}", attempt + 1);
            self.delay_ms(ATTACH_RETRY_MS);
        }
    }

    /// True unless the device failed to answer after a reset.
    fn enumerate_once(&mut self, port: usize) -> bool {
        let mut sc = self.portsc(port);
        // A firmware-enabled port can still contain a device at its old USB
        // address. Reset every device before Address Device, as Linux hub.c does.
        self.set_portsc(port, sc & PORT_KEEP | PORT_CHANGES);
        self.set_portsc(port, sc & PORT_KEEP | PORT_RESET);
        let end = sys::after_ms(500);
        while (self.portsc(port) & PORT_RESET != 0 || self.portsc(port) & PORT_RESET_CHANGE == 0) && sys::clock() < end {
            self.delay_ms(1);
        }
        sc = self.portsc(port);
        self.set_portsc(port, sc & PORT_KEEP | PORT_CHANGES);
        sc = self.portsc(port);
        if sc & PORT_ENABLED == 0 || sc & PORT_RESET != 0 {
            println!("port {port}: not enabled after reset (portsc {sc:#x})");
            return false;
        }
        self.delay_ms(10); // USB reset recovery before control transfers.
        let speed = sc >> 10 & 0xf;
        self.enumerate_device(Path::root(port as u8).expect("root port"), speed, None)
    }

    /// False if the device never answered as one, which is worth another reset (see `ATTACH_TRIES`).
    fn enumerate_device(&mut self, path: Path, speed: u32, parent: Option<(u8,u8)>) -> bool {
        if self.wedged {return true;}
        let Some(ev) = self.command([0, 0, 0, TRB_ENABLE_SLOT << 10]) else {return true;};
        let slot = (ev[3] >> 24) as u8;
        // All the memory this device uses goes when its slot does.
        let group = self.space.set_group(slot as u32);
        let addressed = self.configure_device(slot, path, speed, parent);
        self.space.set_group(group);
        // A device with an address keeps its slot until it leaves, even without a driver:
        // the controller could otherwise give another device the same address.
        if !addressed {self.release_slot(slot);}
        addressed
    }

    /// Sets up a device in a fresh slot. False if it never answered as a device.
    fn configure_device(&mut self, slot: u8, path: Path, speed: u32, parent: Option<(u8,u8)>) -> bool {
        let port = path.root;
        // Address the device: slot context and the default control endpoint.
        let mps0: u32 = match speed {
            1 | 2 => 8,
            3 => 64,
            _ => 512,
        };
        let out = self.space.alloc(4096).unwrap();
        self.dcbaa.write32(slot as usize * 8, out.iova as u32);
        self.dcbaa.write32(slot as usize * 8 + 4, (out.iova >> 32) as u32);
        self.contexts[slot as usize]=Some(out);
        let ring = Ring::new(&mut self.space);
        let input = self.input_context();
        self.ctx_w(&input, 0, 1, 0b11);
        self.ctx_w(&input, 1, 0, path.slot0(speed, 1));
        self.ctx_w(&input, 1, 1, path.slot1());
        self.ctx_w(&input, 1, 2, path.slot2());
        self.ctx_w(&input, 2, 1, 3 << 1 | 4 << 3 | mps0 << 16);
        self.ctx_w(&input, 2, 2, ring.buf.iova as u32 | 1);
        self.ctx_w(&input, 2, 3, (ring.buf.iova >> 32) as u32);
        self.ctx_w(&input, 2, 4, 8);
        self.ep0[slot as usize] = Some(ring);
        if self.command([input.iova as u32, (input.iova >> 32) as u32, 0, TRB_ADDRESS_DEVICE << 10 | (slot as u32) << 24]).is_none() {
            return false;
        }

        let buf = self.space.alloc(4096).unwrap();
        if !self.get_descriptor(slot, 1, 0, 8, &buf) {
            println!("port {port}: no device descriptor");
            return false;
        }
        let mps = buf.slice()[7] as u32;
        let mps = if speed >= 4 { 1 << mps } else { mps };
        if mps != mps0 && mps != 0 {
            self.ctx_w(&input, 0, 1, 0b10);
            self.ctx_w(&input, 2, 1, 3 << 1 | 4 << 3 | mps << 16);
            if self.command([input.iova as u32, (input.iova >> 32) as u32, 0, TRB_EVALUATE << 10 | (slot as u32) << 24]).is_none() {
                return false;
            }
        }
        if !self.get_descriptor(slot, 1, 0, 18, &buf) || buf.slice()[0] < 18 || buf.slice()[1] != 1 {
            println!("port {port}: incomplete device descriptor");
            return false;
        }
        let d = buf.slice()[..18].to_vec();
        let device_complete=self.last_control_length==Some(18);
        self.devices[slot as usize] = Some(hub::Device { path, speed, parent,
            hub: d[4]==9, descriptor: d.as_slice().try_into().unwrap() });
        let (vendor, product) = (u16::from_le_bytes([d[8], d[9]]), u16::from_le_bytes([d[10], d[11]]));
        if !self.input_only && self.find_ethernet(slot, path, speed, d[17]) { return true; }
        if !self.get_descriptor(slot, 2, 0, 9, &buf) {
            return true;
        }
        let total = u16::from_le_bytes([buf.slice()[2], buf.slice()[3]]).min(4096);
        let config_complete=self.get_descriptor(slot, 2, 0, total, &buf) && self.last_control_length==Some(total as u32);
        let cfg = buf.slice()[..total as usize].to_vec();
        let config_value = cfg[5];
        if d[4] == 9 {
            println!("port {port}: slot {slot}, {vendor:04x}:{product:04x}, hub route {:#x}, speed {speed}", path.route);
            if self.control(slot, [0, 9, config_value, 0, 0, 0, 0, 0], None) {
                self.enumerate_hub(slot, path, speed, crate::topology::hub_status_endpoint(&cfg));
            }
            return true;
        }

        // HID boot interfaces and their interrupt IN endpoints.
        let mut found: Vec<(u8, Hid, u8, u16, u8)> = Vec::new();
        // The length of each interface's HID report descriptor.
        let mut report_lengths: Vec<(u8, u16)> = Vec::new();
        // And a bulk-only SCSI mass storage interface (class 8, subclass 6, protocol 0x50): its bulk OUT and IN.
        let (mut msc, mut bulk_out, mut bulk_in, mut last_in) = (false, None, None, None);
        // Its interface number, which its reset request names.
        let mut msc_iface = 0;
        let mut i = 0;
        let mut current: Option<(u8, Hid)> = None;
        while i + 2 <= cfg.len() && cfg[i] >= 2 {
            let (len, kind) = (cfg[i] as usize, cfg[i + 1]);
            if kind == 4 && i + 9 <= cfg.len() {
                current = match (cfg[i + 5], cfg[i + 6], cfg[i + 7]) {
                    (3, 1, 1) => Some((cfg[i + 2], Hid::Keyboard)),
                    (3, 1, 2) => Some((cfg[i + 2], Hid::Mouse)),
                    (3, 0, 2) if (vendor, product, cfg[i + 2]) == (0x28de, 0x1205, 1) => Some((1, Hid::DeckMouse)),
                    (3, 0, 0) if (vendor, product, cfg[i + 2]) == (0x28de, 0x1205, 2) => Some((2, Hid::DeckController)),
                    _ => None,
                };
                msc = self.storage_enabled && (cfg[i + 5], cfg[i + 6], cfg[i + 7]) == (8, 6, 0x50) && self.storage.is_none();
                if msc && bulk_out.zip(bulk_in).is_none() { msc_iface = cfg[i + 2]; }
            }
            // A HID descriptor, right after its interface: the first descriptor it lists is the report's.
            if kind == 0x21 && i + 9 <= cfg.len() && cfg[i + 6] == 0x22 {
                if let Some((iface, _)) = current {
                    report_lengths.push((iface, u16::from_le_bytes([cfg[i + 7], cfg[i + 8]])));
                }
            }
            if msc && kind == 5 && i + 7 <= cfg.len() && cfg[i + 3] & 3 == 2 {
                let ep = (cfg[i + 2] & 0xf, u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) & 0x7ff, 0u8);
                last_in = Some(cfg[i + 2] & 0x80 != 0);
                if cfg[i + 2] & 0x80 != 0 { bulk_in = Some(ep) } else { bulk_out = Some(ep) }
            }
            // A SuperSpeed endpoint companion: the max burst of the endpoint just before it.
            if msc && kind == 0x30 && i + 3 <= cfg.len() {
                let e = match last_in.take() {
                    Some(true) => bulk_in.as_mut(),
                    Some(false) => bulk_out.as_mut(),
                    None => None,
                };
                if let Some(e) = e { e.2 = cfg[i + 2] & 0xf; }
            }
            if kind == 5 && i + 7 <= cfg.len() {
                if let Some((iface, hid)) = current.take() {
                    let (addr, attr) = (cfg[i + 2], cfg[i + 3]);
                    if addr & 0x80 != 0 && attr & 3 == 3 {
                        found.push((iface, hid, addr & 0xf, u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) & 0x7ff, cfg[i + 6]));
                    }
                }
            }
            i += len;
        }
        let bulk = bulk_out.zip(bulk_in);
        println!("port {port}: slot {slot}, {:04x}:{:04x}, speed {speed}, {} supported HID interface(s){}", vendor, product, found.len(), if bulk.is_some() { ", mass storage" } else { "" });
        if found.is_empty() && bulk.is_none() {
            return true;
        }
        if !self.control(slot, [0, 9, config_value, 0, 0, 0, 0, 0], None) { return true; }

        let input = self.input_context();
        let mut add = 1u32;
        let mut max_dci = 1;
        let reset_config=parent.filter(|_|device_complete && config_complete)
            .and_then(|_|crate::hid_pm::Config::parse(&d.as_slice().try_into().unwrap(),speed,&cfg));
        let mut reset_reports=Vec::new();
        let mut reset_reports_ok=reset_config.is_some();
        if let Some(c)=&reset_config {
            for iface in &c.interfaces {
                let [lo,hi]=iface.report_length.to_le_bytes();
                if self.control(slot,[0x81,6,0,0x22,iface.number,0,lo,hi],Some(&buf))
                    && self.last_control_length==Some(iface.report_length as u32) {
                    reset_reports.push((iface.number,buf.slice()[..iface.report_length as usize].to_vec()));
                } else {reset_reports_ok=false;break;}
            }
        }
        let mut reset_class=Vec::new();
        let first_endpoint=self.endpoints.len();
        for &(iface, hid, ep, mps, interval) in &found {
            if hid == Hid::DeckController {
                let desc=deck_input::CONTROLLER_DESCRIPTOR;
                if mps!=64 || !self.control(slot,[0x81,6,0,0x22,iface,0,desc.len() as u8,0],Some(&buf))
                    || &buf.slice()[..desc.len()]!=desc {
                    println!("Deck controller: unsupported report descriptor");continue;
                }
            }
            let format = if hid == Hid::DeckMouse {
                let len = DECK_MOUSE_DESCRIPTOR.len();
                if !self.control(slot, [0x81, 6, 0, 0x22, iface, 0, len as u8, 0], Some(&buf))
                    || &buf.slice()[..len] != DECK_MOUSE_DESCRIPTOR {
                    println!("Deck mouse: unsupported report descriptor");
                    continue;
                }
                parse_mouse(DECK_MOUSE_DESCRIPTOR)
            } else if hid == Hid::Mouse {
                report_lengths.iter().find(|r| r.0 == iface).and_then(|r| self.mouse_format(slot, iface, r.1))
            } else { None };
            if hid == Hid::DeckMouse && format.is_none() { continue; }
            if let Some(f) = &format { println!("port {port}: mouse format read, wheel: {}", f.has_wheel()); }
            // Deck's mouse is not a boot-subclass interface: no SET_PROTOCOL.
            if matches!(hid,Hid::Keyboard | Hid::Mouse) {
                let setup=[0x21, 0x0b, u8::from(format.is_some()), 0, iface, 0, 0, 0];
                if self.control(slot,setup,None){reset_class.push(setup);}else{reset_reports_ok=false;}
            }
            if hid != Hid::DeckController {
                let setup=[0x21, 0x0a, 0, self.idle_reports, iface, 0, 0, 0];
                if self.control(slot,setup,None){reset_class.push(setup);}
            }
            let dci = ep * 2 + 1;
            add |= 1 << dci;
            max_dci = max_dci.max(dci);
            let ivl = interval_exponent(speed, interval);
            let ring = Ring::new(&mut self.space);
            let c = dci as usize + 1;
            self.ctx_w(&input, c, 0, ivl << 16);
            self.ctx_w(&input, c, 1, 3 << 1 | 7 << 3 | (mps as u32) << 16);
            self.ctx_w(&input, c, 2, ring.buf.iova as u32 | 1);
            self.ctx_w(&input, c, 3, (ring.buf.iova >> 32) as u32);
            self.ctx_w(&input, c, 4, (mps as u32) << 16 | mps as u32);
            let buf = self.space.alloc(64).unwrap();
            self.endpoints.push(Endpoint { slot, dci, ring, buf, len: mps.min(64) as u32, kind: hid, format, controller: None, controller_seen: false, last: [0; 8], keyboard_drain_until: 0, reports: 0 });
        }
        let storage = bulk.map(|b| {
            let (out, inp) = self.storage_endpoints(&input, b);
            add |= 1 << out.1 | 1 << inp.1;
            max_dci = max_dci.max(out.1).max(inp.1);
            (out, inp, b.1.1 as u32, msc_iface)
        });
        // Temporary cold oracle for the exact leaf that STALLed the mandatory
        // resume GET_STATUS in results/deck-20261104/boot88/camera/frame-0340.jpg.
        // It neither bypasses that resume proof nor resets the device/port.
        if (vendor,product)==(0x04d9,0x2013) {
            let before=self.ep0_context(slot);
            buf.write32(0,0xa5a5_a5a5);
            let answered=self.control(slot,[0x80,0,0,0,0,0,2,0],Some(&buf));
            let status=answered.then(||u16::from_le_bytes([buf.slice()[0],buf.slice()[1]]));
            println!("USB keyboard cold status slot{slot}: before{before:x?} answered{answered} status{status:x?} after{:x?}",self.ep0_context(slot));
        }
        self.ctx_w(&input, 0, 1, add);
        self.ctx_w(&input, 1, 0, path.slot0(speed, max_dci));
        self.ctx_w(&input, 1, 1, path.slot1());
        self.ctx_w(&input, 1, 2, path.slot2());
        if self.command([input.iova as u32, (input.iova >> 32) as u32, 0, TRB_CONFIGURE_EP << 10 | (slot as u32) << 24]).is_none() {
            return true;
        }
        if reset_reports_ok {
            if let Some(config)=reset_config {
                self.retain_hid_leaf(slot,config,cfg.clone(),reset_reports,reset_class,first_endpoint,&input);
            }
        }
        for e in self.endpoints.iter_mut().filter(|e| e.slot == slot) {
            queue(e);
        }
        for i in 0..self.endpoints.len() {
            let e = &mut self.endpoints[i];
            if e.slot != slot { continue; }
            if e.kind == Hid::Keyboard {
                // Drain startup reports before tracking held keys, as in Linux usbhid_open.
                // Native 0/50 ms comparison: results/deck-startup-drain-f60e-20261108/.
                e.keyboard_drain_until = sys::clock() + 50_000_000;
            }
            let (s, d, kind) = (e.slot, e.dci, e.kind);
            self.doorbell(s, d);
            println!("port {port}: {} ready", match kind {Hid::Keyboard=>"keyboard",Hid::DeckController=>"controller",_=>"mouse"});
        }
        if let Some((out, inp, max_packet, iface)) = storage {
            self.storage = self.storage_start(slot, speed, max_packet, iface, out, inp);
        }
        true
    }

    /// Reads a mouse's report descriptor, to learn where its wheel is.
    fn mouse_format(&mut self, slot: u8, iface: u8, length: u16) -> Option<MouseFormat> {
        if length == 0 || length > 1024 {
            return None;
        }
        let buf = self.space.alloc(length as usize).ok()?;
        let [low, high] = length.to_le_bytes();
        if !self.control(slot, [0x81, 6, 0, 0x22, iface, 0, low, high], Some(&buf)) {
            return None;
        }
        parse_mouse(&buf.slice()[..length as usize])
    }

    fn report(&mut self, ev: &Trb) {
        if let Some(mut network) = self.network.take() {
            let handled = network.event(self, ev);
            self.network = Some(network);
            if handled { return; }
        }
        // Input TDs are retained by Stop Endpoint with Suspend. The network
        // driver instead consumes its own expected cancellation completions.
        if matches!(code(ev),26..=28) {return;}
        let (slot, dci) = ((ev[3] >> 24) as u8, (ev[3] >> 16 & 0x1f) as u8);
        if self.hub_pipes.iter().any(|p| p.owns(slot, dci)) {
            self.hub_event(slot, dci, ev);
            return;
        }
        self.input_event(ev);
    }

    fn is_network(&self, ev: &Trb) -> bool {
        let (slot, dci) = ((ev[3] >> 24) as usize, (ev[3] >> 16 & 0x1f) as usize);
        trb_type(ev) == EV_TRANSFER && self.network.as_ref().is_some_and(|n| n.owns_endpoint(slot, dci))
    }

    /// A completion on the network's endpoints, served where it arrives (`try_wait_event`).
    fn network_event(&mut self, ev: &Trb) {
        if let Some(mut network) = self.network.take() {
            network.event(self, ev);
            self.network = Some(network);
        }
    }

    fn is_input(&self, ev: &Trb) -> bool {
        let (slot, dci) = ((ev[3] >> 24) as u8, (ev[3] >> 16 & 0x1f) as u8);
        trb_type(ev) == EV_TRANSFER && self.endpoints.iter().any(|e| e.slot == slot && e.dci == dci)
    }

    /// A keyboard, mouse or controller report: delivered, and the endpoint's next transfer queued.
    fn input_event(&mut self, ev: &Trb) {
        let observed = sys::clock();
        // Stopped with Suspend: the transfer stays queued. See `report`.
        if matches!(code(ev),26..=28) {return;}
        if self.attach_gap.is_some() {
            let now = sys::clock();
            let (last, longest, count) = self.attach_input;
            self.attach_input = (now, longest.max(now - last), count + 1);
        }
        let (slot, dci) = ((ev[3] >> 24) as u8, (ev[3] >> 16 & 0x1f) as u8);
        let Some(i) = self.endpoints.iter().position(|e| e.slot == slot && e.dci == dci) else { return };
        let e = &mut self.endpoints[i];
        if matches!(code(ev), 1 | 13) {
            e.reports += 1;
            let got = e.len - (ev[2] & 0xff_ffff);
            let mut r = [0u8; 8];
            let n = (got as usize).min(8);
            r[..n].copy_from_slice(&e.buf.slice()[..n]);
            let draining = e.kind == Hid::Keyboard && observed < e.keyboard_drain_until;
            match e.kind {
                Hid::DeckController => {
                    if !e.controller_seen {
                        println!("Deck controller: first interrupt {got} bytes, header {:02x?}",&r[..4]);
                        e.controller_seen=true;
                    }
                    if let Some(state)=deck_input::Controller::report(&e.buf.slice()[..(got as usize).min(64)]) {
                        if e.controller.is_none(){println!("Deck controller: state reports active");}
                        if e.controller!=Some(state) {
                            if let Some(s)=&mut self.seat {s.gamepad(state.buttons, state.axes);}
                            e.controller=Some(state);
                        }
                    }
                }
                Hid::Keyboard if draining => {}
                Hid::Keyboard => {
                    if let Some(s) = &mut self.seat {
                        s.keyboard(&r, &e.last);
                    }
                    for &k in &r[2..8] {
                        if k != 0 && !e.last[2..8].contains(&k) {
                            // Keys typed into a program are not logged.
                            if self.seat.is_none() {
                                println!("key {}", key_name(k, r[0]));
                            }
                            if k == 0x04 {
                                self.seen.0 = true;
                            }
                            if k == 0x05 {
                                self.seen.1 = true;
                            }
                        }
                    }
                }
                Hid::Mouse | Hid::DeckMouse => {
                    let report = match &e.format {
                        Some(format) => format.read(&e.buf.slice()[..(got as usize).min(64)]),
                        None => Some(MouseReport {
                            buttons: r[0],
                            dx: r[1] as i8 as i32,
                            dy: r[2] as i8 as i32,
                            wheel: 0,
                        }),
                    };
                    // Another of the device's reports, or one too short, isn't a move.
                    let MouseReport { buttons: b, dx, dy, wheel } = report.unwrap_or_default();
                    if report.is_some() {
                        match &mut self.seat {
                            Some(s) => s.mouse(b, dx, dy, wheel),
                            None => println!("mouse dx {dx} dy {dy} wheel {wheel} buttons {b:#x}"),
                        }

                    }
                    if dx != 0 || dy != 0 {
                        self.seen.2 = true;
                    }
                    if b & 1 != 0 {
                        self.seen.3 = true;
                    }
                }
            }
            if !draining { e.last = r; }
        } else {
            println!("transfer on slot {slot} ep {dci} ended with code {}", code(ev));
        }
        let e = &mut self.endpoints[i];
        queue(e);
        let (s, d) = (e.slot, e.dci);
        self.doorbell(s, d);
    }

    fn event(&mut self, t: &Trb) {
        match trb_type(t) {
            EV_TRANSFER => self.report(t),
            EV_PORT => self.port_event((t[0] >> 24) as usize),
            _ => {}
        }
    }

    /// A root port changed: the device there left, a new one came, or both.
    fn port_event(&mut self, port: usize) {
        if port == 0 || port > (self.m.read32(0x04) >> 24) as usize {return;}
        // The controller posts no new event while a change bit stays set, so leave none behind.
        for _ in 0..8 {
            let sc = self.portsc(port);
            self.set_portsc(port, sc & PORT_KEEP | sc & PORT_CHANGES);
            let root = (1..self.devices.len()).find(|&slot| self.devices[slot]
                .is_some_and(|d| d.parent.is_none() && d.path.root as usize == port));
            let plan = port_plan(root.is_some(), sc & PORT_CONNECTED != 0, sc & PORT_CONNECT_CHANGE != 0);
            if plan.remove {self.remove_device(root.unwrap() as u8);}
            if plan.attach {
                self.attach_started();
                self.settle();
                if self.portsc(port) & PORT_CONNECTED != 0 {self.enumerate(port);}
                self.attach_finished();
            }
            if self.portsc(port) & PORT_CHANGES == 0 {break;}
        }
    }

    /// Lets contacts settle after a connect (USB 2.0 7.1.7.3: at least 100 ms before reset).
    fn settle(&mut self) {
        self.delay_ms(100);
    }

    fn attach_started(&mut self) {
        self.attach_gap = Some((sys::clock(), 0));
        self.attach_input = (sys::clock(), 0, 0);
    }

    fn attach_finished(&mut self) {
        if let Some((_, longest)) = self.attach_gap.take() {
            let (_, input, reports) = self.attach_input;
            println!("USB attach: events waited at most {} us; {reports} input reports, at most {} us apart", longest / 1000, input / 1000);
        }
        self.report_usage();
    }

    /// Takes a device off the bus records, with everything behind it, children first.
    pub(crate) fn remove_device(&mut self, slot: u8) {
        let children: Vec<u8> = (1..self.devices.len())
            .filter(|&c| self.devices[c].is_some_and(|d| d.parent.is_some_and(|p| p.0 == slot)))
            .map(|c| c as u8).collect();
        for child in children {self.remove_device(child);}
        self.release_slot(slot);
        self.report_usage();
    }

    /// Disables a slot and frees what it used. Until the controller confirms, its memory stays where it is.
    fn release_slot(&mut self, slot: u8) {
        // No doorbells for this slot from here: other devices' reports wait the moment this takes.
        let live = core::mem::replace(&mut self.input_live, false);
        let disabled = self.try_command([0, 0, 0, TRB_DISABLE_SLOT << 10 | (slot as u32) << 24], 1000);
        self.input_live = live;
        match disabled {
            Some(ev) if matches!(code(&ev), 1 | 11) => {}
            other => {
                println!("USB slot {slot}: disable failed {:?}; keeping its memory, attaching nothing new", other.map(|e| code(&e)));
                self.wedged = true;
                return;
            }
        }
        // Everything the controller posted for this slot came before that completion.
        self.pending.retain(|e| trb_type(e) != EV_TRANSFER || (e[3] >> 24) as u8 != slot);
        self.dcbaa.write32(slot as usize * 8, 0);
        self.dcbaa.write32(slot as usize * 8 + 4, 0);

        let (mut keyboard, mut mouse) = (false, false);
        let mut removed = Vec::new();
        for (i, e) in self.endpoints.iter().enumerate() {
            if e.slot == slot {
                keyboard |= e.kind == Hid::Keyboard;
                mouse |= matches!(e.kind, Hid::Mouse | Hid::DeckMouse);
                removed.push(i);
            }
        }
        self.endpoints.retain(|e| e.slot != slot);
        self.hid_leaves[slot as usize] = None;
        for leaf in self.hid_leaves.iter_mut().flatten() {leaf.endpoints_removed(&removed);}
        self.hub_pipes.retain(|p| p.slot() != slot);
        if self.network.as_ref().is_some_and(|n| n.slot() == slot) {
            self.network.take().unwrap().unplugged();
        }
        if self.storage.as_ref().is_some_and(|s| s.slot() == slot) {
            self.storage_kept = Some(self.storage.take().unwrap().keep());
        }
        self.contexts[slot as usize] = None;
        self.ep0[slot as usize] = None;
        self.devices[slot as usize] = None;
        self.control_lost[slot as usize] = false;
        // SAFETY: the slot is disabled, so the controller holds no pointer to its memory, and
        // the views above were its last users. Input buffers are locals of its finished setup.
        if let Err(e) = unsafe {self.space.free_group(slot as u32)} {println!("USB slot {slot}: freeing DMA: {e:?}");}
        if let Some(seat) = &mut self.seat && (keyboard || mouse) {
            // A device can leave with a key or button down.
            if let Err(e) = seat.release_reset_hid(keyboard, mouse, sys::after_ms(50)) {println!("USB slot {slot}: input release: {e:?}");}
        }
        println!("USB slot {slot}: removed");
    }

    fn usage(&self) -> Usage {
        let (buffers, bytes) = self.space.usage();
        Usage { devices: self.devices.iter().flatten().count(), endpoints: self.endpoints.len(), hubs: self.hub_pipes.len(), buffers, bytes }
    }

    fn report_usage(&self) {
        let u = self.usage();
        println!("USB usage: {} devices, {} input endpoints, {} hubs, {} DMA buffers, {} bytes", u.devices, u.endpoints, u.hubs, u.buffers, u.bytes);
    }
}

/// The driver's own accounting, in the log after every change and for tests through `Native`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub devices: usize,
    pub endpoints: usize,
    pub hubs: usize,
    pub buffers: usize,
    pub bytes: u64,
}

/// A periodic endpoint context's Interval field from a descriptor's bInterval.
fn interval_exponent(speed: u32, interval: u8) -> u32 {
    if speed >= 3 {
        (interval.clamp(1, 16) - 1) as u32
    } else {
        (31 - ((interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10)
    }
}

fn queue(e: &mut Endpoint) {
    e.ring.push([e.buf.iova as u32, (e.buf.iova >> 32) as u32, e.len, TRB_NORMAL << 10 | 1 << 5 | 1 << 2]);
}

fn key_name(k: u8, mods: u8) -> String {
    let shift = mods & 0x22 != 0;
    let c = match k {
        0x04..=0x1d => (b'a' + k - 0x04) as char,
        0x1e..=0x26 => (b'1' + k - 0x1e) as char,
        0x27 => '0',
        0x28 => return String::from("enter"),
        0x29 => return String::from("escape"),
        0x2a => return String::from("backspace"),
        0x2b => return String::from("tab"),
        0x2c => return String::from("space"),
        _ => return alloc::format!("{k:#04x}"),
    };
    let mut s = String::new();
    s.push(if shift { c.to_ascii_uppercase() } else { c });
    s
}

pub fn run(boot: Handle) -> i32 {
    run_bootstrap(Bootstrap::read(boot).expect("bootstrap"))
}

/// `run`, with the bootstrap already read (`crate::entry` reads it to choose the engine).
pub fn run_bootstrap(b: Bootstrap) -> i32 {
    let pci = Pci::new(b.handle("pci").expect("pci"));
    let bdf = if b.value("controller").is_some() {
        let bdf = u16::try_from(b.value_u64("controller").expect("controller must be a PCI BDF number")).expect("PCI BDF range");
        assert!(pci.list().expect("PCI list").iter().any(|f| f.bdf == bdf && f.class == 0x0c0330), "controller is not xHCI");
        bdf
    } else {
        let Ok(bdf) = pci.find_class(0x0c0330) else {
            println!("no xHCI controller");
            return 0;
        };
        bdf
    };
    let mut x = Xhci::init(&pci, bdf, b.handle("resource/dma-physical"));
    // Under a `service` line each run numbers its disk above every earlier run's, and a client that may still map an
    // earlier run's window gets ESTALE until it takes this run's (as `DiskStart::Replaced`): pcid released the old
    // domain, so nothing of that window reaches the disk.
    let run = dross_rt::service::Service::from(&b);
    x.block = dross_rt::protocol::block::Handshake::of_run(run.start());
    if run.start() > 1 {
        println!("disk: an earlier run's client gets ESTALE until it asks for this run's window");
    }
    let power=b.handle("power").map(|ch|power::Power::new(ch,pci.open(bdf).expect("power PCI owner")));
    serve(b, x, power, None)
}

/// An already halted MMIO controller and an isolated DMA domain, supplied by the platform glue service.
/// # Safety
/// Caller owns this controller, its stream group and IRQ exclusively; no inherited DMA remains active.
pub unsafe fn run_mmio(b: Bootstrap, mmio: Mmio, space: DmaSpace, irq: IrqEvent) -> i32 {
    let x = Xhci::init_host(None, mmio, || (space, irq), || {});
    serve(b, x, None, None)
}

/// A root port whose PHY has to be rebuilt, with the controller, each time its cable changes: Apple's
/// Type-C ports see only the first device otherwise (Linux drivers/usb/dwc3/dwc3-apple.c).
pub trait Cable {
    /// Whether the cable changed since the last call. The watcher signals `CABLE_EVENT` on the
    /// notification of the controller's interrupt when it may have.
    fn changed(&mut self) -> bool;
    /// The controller is halted and no device is left. Rebuild the PHY and the controller for the cable
    /// there now and leave the controller halted, as `run_mmio_cable` first found it.
    fn rebuild(&mut self);
    /// Whether this run is asked to end, so a new build of the driver can take the port (init's `service`
    /// lines). The owner signals `CABLE_EVENT` when it may be.
    fn stop_requested(&mut self) -> bool { false }
    /// No device is left and the controller is reset. Leave the domain and its next free address for the next
    /// run (`DmaSpace::adopt`), and the disk window its client still maps (`disk`), and put the port's hardware where
    /// the next run starts from; the run then ends.
    fn stopped(&mut self, _domain: Handle, _next: u64, _disk: Option<DiskHandover>) {}
}

/// The disk's window and what its client knows, carried from one run of a restarted driver to the next. fsd maps the
/// window once and keeps it, so the next run must read and write through that same memory, and must count the disk's
/// return as a new generation so fsd mounts again. A fresh window would send fsd's writes to the disk as zeros.
pub struct DiskHandover {
    /// The window's memory (TRANSFER), its device address and size, in the handed-over domain.
    pub window: Handle,
    pub iova: u64,
    pub len: usize,
    /// The block protocol's GENERATION so far; the disk's return in the next run makes it one more.
    pub generation: u64,
    /// Whether the client holds the window (dross_rt::protocol::block::Handshake::handoff_state).
    pub state: [u8; 8],
    /// The disk the client mounted, so the next run refuses another (storage::Identity::encode).
    pub identity: Option<Vec<u8>>,
}

/// How a restarted driver's disk service starts.
pub enum DiskStart {
    /// No client can hold a window from an earlier run: the first start, or one whose run before served no disk.
    Fresh,
    /// The run before handed its window on.
    Kept(KeptDisk),
    /// A client may still map a window this run cannot have (a crash, an older build's handoff, a window that would not
    /// map again). The disk is served through a new window, but READ, WRITE and FLUSH get ESTALE until the client's
    /// INFO has taken it: serving the old window's requests from the new one would write its bytes where the client's
    /// writes belong.
    Replaced,
}

/// A handed-over disk, as the next run takes it: the window mapped again, with the rest of `DiskHandover`.
pub struct KeptDisk {
    pub window: DmaBuffer,
    pub generation: u64,
    pub state: [u8; 8],
    pub identity: Option<Vec<u8>>,
}
pub const CABLE_EVENT: u64 = 1 << 59;
/// Init's stop request on a PCI `service` line, signalled on the controller interrupt's notification.
const STOP_EVENT: u64 = 1 << 58;

/// `run_mmio` for a port with a `Cable`.
/// # Safety
/// As `run_mmio`; `cable` touches only what belongs to this controller.
pub unsafe fn run_mmio_cable(b: Bootstrap, mmio: Mmio, space: DmaSpace, irq: IrqEvent, cable: &mut dyn Cable,
    disk: DiskStart, run: u64) -> i32 {
    use dross_rt::protocol::block::Handshake;
    let mut x = Xhci::init_host(None, mmio, || (space, irq), || {});
    x.block = Handshake::of_run(run);
    if let DiskStart::Replaced = disk {
        println!("disk: a client may still map an earlier run's window, which this run does not have: ESTALE until it asks for the new one");
        x.block.owe();
    }
    if let DiskStart::Kept(disk) = disk {
        let identity = disk.identity.as_deref().and_then(storage::Identity::decode);
        println!("disk: taking over the window at {:#x} from the run before (generation {})", disk.window.iova, disk.generation);
        x.storage_kept = Some((disk.window, identity));
        x.storage_generation = disk.generation;
        // Served at once only if the run before's client held this window; otherwise ESTALE until it asks for it.
        x.block = Handshake::resumed_of_run(run, &disk.state);
        if !x.block.holds_window() {
            println!("disk: the client never took this window from the run before: ESTALE until it asks for it");
        }
    }
    serve(b, x, None, Some(cable))
}

fn serve(b: Bootstrap, mut x: Xhci, mut power: Option<power::Power>, mut cable: Option<&mut dyn Cable>) -> i32 {
    let report = b.handle("report");
    let block_view=match(b.value("block-start"),b.value("block-count")){
        (None,None)=>None,
        (Some(start),Some(count))=>match(start.parse::<u64>(),count.parse::<u64>()){
            (Ok(start),Ok(count))if count!=0 && start.checked_add(count).is_some()=>Some((start,count)),
            _=>{println!("invalid block range");return 1}
        },
        _=>{println!("supply block-start and block-count together");return 1}
    };
    if let Some(p)=&power {sys::channel_bind(p.channel,x.irq.notification,1<<60).expect("power channel");}
    x.ethernet = b.handle("ethernet");
    if let Some(ch) = x.ethernet { sys::channel_bind(ch, x.irq.notification, 1 << 61).expect("Ethernet channel"); }
    // The disk's clients ask on `block`; their requests wake the loop like the controller's interrupts.
    let mut block = b.handle("block");
    if let Some(ch) = block {
        let _ = sys::channel_bind(ch, x.irq.notification, 1 << 62);
        // The last run may have taken a request and never answered it (a crash): ESTALE unasked, so a client waiting
        // for that answer goes on. One that wasn't waiting takes it as a stray before its next request (fsd `strays`).
        let _ = dross_rt::protocol::block::announce_with(&x.block, ch);
    }
    // Under a `service` line on PCI (x86), init's stop request: the controller is halted and reset, and the run
    // ends without a handoff; pcid then turns off bus mastering and releases the domain. (A `Cable` owner hands over
    // instead, below.)
    let supervisor = dross_rt::service::Service::from(&b);
    let stop_here = cable.is_none() && supervisor.supervised();
    if stop_here && let Some(stop) = supervisor.stop_channel() {
        let _ = sys::channel_bind(stop, x.irq.notification, STOP_EVENT);
    }
    // One writer per line on the seat: apple-usbd runs a line per port.
    let program = b.value("program").unwrap_or("usbd");
    let writer = match b.value_u64("port") {
        Some(port) => alloc::format!("{program}-port{port}"),
        None => String::from(program),
    };
    x.seat = seat::Seat::from_bootstrap(&b, &writer);
    let ports = (x.m.read32(0x04) >> 24) as usize;
    // Give devices time to connect after the reset.
    let _ = x.irq.wait(sys::after_ms(50));
    for port in 1..=ports {
        if x.portsc(port) & PORT_CONNECTED != 0 {
            x.enumerate(port);
        }
    }
    // A DWC3 role change can publish its root-port connection after the first scan.
    // Process those events before declaring an attached hub's Ethernet absent.
    // Undocked boots still reach the local-only network service after this bound.
    let enumeration_end = sys::after_ms(2000);
    while x.ethernet.is_some() && x.network.is_none() && sys::clock() < enumeration_end {
        while let Some(event) = x.pending.pop_front().or_else(|| x.poll_event()) {
            x.event(&event);
        }
        if x.network.is_none() { let _ = x.irq.wait(sys::after_ms(50).min(enumeration_end)); }
    }
    if x.network.is_none() {
        if let Some(ch) = x.ethernet.take() {
            println!("no CDC-ECM Ethernet port found");
            let _ = sys::close(ch);
        }
    }
    println!("input ready");
    let mut reported = false;
    loop {
        if let Some(p)=&mut power {
            x.input_live=false;
            p.poll(&mut x);
            x.input_live=true;
            if p.paused() {let _=x.irq.wait(sys::after_ms(10));continue;}
        }
        if stop_here && supervisor.stop_requested() {
            println!("USB: stopping (run {})", supervisor.start());
            x.flush_disk_for_stop();
            match x.quiesce() {
                // No IOMMU on riscv64: the controller is reset, so its physical buffers can go back.
                #[cfg(target_arch = "riscv64")]
                Ok(()) => if let Err(e) = unsafe { x.space.reclaim_physical_quiescent() } { println!("USB: DMA kept: {e:?}"); },
                #[cfg(not(target_arch = "riscv64"))]
                Ok(()) => {}
                Err(e) => println!("USB: controller did not reset: {e:?}"),
            }
            return 0;
        }
        #[cfg(target_arch = "aarch64")]
        if let Some(cable) = cable.as_deref_mut() && cable.stop_requested() {
            println!("USB: stopping for a restart");
            x.flush_disk_for_stop();
            if let Err(e) = x.quiesce() { println!("USB: controller did not reset: {e:?}"); }
            // Every device has left, so a disk's window is in storage_kept; its client keeps mapping it.
            let disk = x.storage_kept.as_ref().and_then(|(window, identity)| {
                let handle = sys::dup(window.mem, dross_abi::rights::ALL).ok()?;
                Some(DiskHandover { window: handle, iova: window.iova, len: window.len, generation: x.storage_generation,
                    state: x.block.handoff_state(), identity: identity.as_ref().map(storage::Identity::encode) })
            });
            cable.stopped(x.space.domain(), x.space.next(), disk);
            return 0;
        }
        if let Some(cable) = cable.as_deref_mut() && cable.changed() {
            println!("USB cable changed");
            if let Err(e) = x.cable_changed(cable) { println!("USB cable: controller did not restart: {e:?}"); }
            x.report_usage();
        }
        x.acknowledge();
        while let Some(t) = x.pending.pop_front().or_else(|| x.poll_event()) {
            x.event(&t);
        }
        if let (Some(r), false, (true, true, true, true)) = (report, reported, x.seen) {
            let _ = sys::channel_write(r, b"keyboard and mouse ok", &[]);
            let _ = sys::close(r);
            reported = true;
        }
        if let Some(ch) = block {
            if let Err(e) = x.storage_serve(ch, block_view) {
                println!("block: {e:?}; closing");
                block = None;
            }
        }
        if let Some(mut network) = x.network.take() {
            network.poll(&x);
            x.network = Some(network);
        }
        // Input a full channel held back is tried again soon; otherwise wait for the controller.
        let next = x.seat.as_mut().and_then(|s| s.flush());
        // The controller's interrupt ends this wait; the timer is only a fallback. Before the interrupter was
        // acknowledged ahead of reading the ring, every idle wait ran out with an event waiting, and wired idle pings
        // took 72 ms; after, no wait ran out under the lanes' SSH load and idle pings take 0.54 ms
        // (results/apple-m2/m2-usb3/irq-order-291).
        let _ = x.irq.wait(next.unwrap_or(sys::after_ms(100)).min(sys::after_ms(100)));
    }
}

/// Existing xHCI engine hosted by an explicitly trusted coherent platform.
/// The platform retains config/MMIO ownership and proves BME-off at shutdown.
#[cfg(target_arch="riscv64")]
pub struct Native { x: Xhci }
#[cfg(target_arch="riscv64")]
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Place {Root(u8),Hub(u8,u8)}
#[cfg(target_arch="riscv64")]
#[derive(Clone,Copy,Debug)]
pub struct Attached {pub slot:u8,pub place:Place,pub hub:bool,pub id:u32,pub switchable:bool}
/// Native block operations distinguish bad requests from a lost device/transport.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum StorageError { NoDevice, InvalidRange, Transport }
#[cfg(target_arch="riscv64")]
impl Native {
    /// The display's size is no longer used: the window server keeps the pointer on the display.
    /// # Safety
    /// Exclusive MMIO, DMA and IRQ ownership remains valid through stop(). The
    /// enable callback must enable only this function's trusted bus mastering.
    pub unsafe fn start(info:dross_rt::pci::Info,m:Mmio,space:DmaSpace,irq:IrqEvent,
        enable:impl FnOnce(),seat:Option<Handle>,_width:u32,_height:u32) -> Self {
        unsafe { Self::start_with_storage(info,m,space,irq,enable,seat,false) }
    }
    /// Starts HID and bulk-only storage; the caller explicitly opts into disks.
    /// # Safety
    /// Same ownership and quiescence requirements as start().
    pub unsafe fn start_storage(info:dross_rt::pci::Info,m:Mmio,space:DmaSpace,irq:IrqEvent,
        enable:impl FnOnce(),seat:Option<Handle>,_width:u32,_height:u32) -> Self {
        unsafe {Self::start_with_storage(info,m,space,irq,enable,seat,true)}
    }
    /// Starts the same HID engine and optionally enumerates bulk-only disks.
    /// Networking remains disabled. Safety requirements are those of start().
    unsafe fn start_with_storage(info:dross_rt::pci::Info,m:Mmio,space:DmaSpace,irq:IrqEvent,
        enable:impl FnOnce(),seat:Option<Handle>,storage:bool) -> Self {
        let mut x = Xhci::init_host(Some(info),m,||(space,irq),enable);
        x.input_only=true;
        x.storage_enabled=storage;
        x.idle_reports=option_env!("DROSS_RV_USB_IDLE_REPORTS").and_then(|v|v.parse().ok()).unwrap_or(0);
        // five's native USB host: one run a boot.
        x.seat=seat.map(|ch|seat::Seat::new(ch,"usbd",1));
        let _=x.irq.wait(sys::after_ms(50));
        for port in 1..=(x.m.read32(4)>>24) as usize {
            if x.portsc(port)&PORT_CONNECTED !=0 {x.enumerate(port);}
        }
        println!("rv-usb: native HID ready, {} interrupt endpoints",x.endpoints.len());
        Self{x}
    }
    pub fn poll(&mut self) {
        self.x.acknowledge();
        while let Some(t)=self.x.pending.pop_front().or_else(||self.x.poll_event()) {
            self.x.event(&t);
        }
        if let Some(seat)=&mut self.x.seat {seat.flush();}
    }
    pub fn wait(&self,deadline:u64) {let _=self.x.irq.wait(deadline);}
    pub fn seen(&self)->(bool,bool,bool,bool) {self.x.seen}
    pub fn usage(&self)->Usage {self.x.usage()}
    /// Reports delivered by each input endpoint: (slot, endpoint, count).
    pub fn input_reports(&self)->Vec<(u8,u8,u32)> {self.x.endpoints.iter().map(|e|(e.slot,e.dci,e.reports)).collect()}
    /// Every device on the bus, for tests that make them come and go.
    pub fn attached(&self)->Vec<Attached> {
        self.x.devices.iter().enumerate().filter_map(|(slot,d)|d.map(|d|Attached{slot:slot as u8,
            place:match d.parent {Some((hub,port))=>Place::Hub(hub,port),None=>Place::Root(d.path.root)},
            hub:d.hub,id:u32::from(u16::from_le_bytes([d.descriptor[8],d.descriptor[9]]))<<16
                |u32::from(u16::from_le_bytes([d.descriptor[10],d.descriptor[11]])),
            switchable:match d.parent {
                Some((hub,_))=>self.x.hub_pipes.iter().find(|p|p.slot()==hub).is_some_and(|p|p.power_switching==1),
                None=>self.x.m.read32(0x10)&1<<3!=0,
            }})).collect()
    }
    /// Switches a port's power, so tests can unplug things without a person.
    pub fn set_power(&mut self,place:Place,on:bool) {
        match place {
            Place::Root(port)=>{
                let port=port as usize;
                let sc=self.x.portsc(port)&PORT_KEEP&!PORT_POWER;
                self.x.set_portsc(port,if on {sc|PORT_POWER} else {sc});
            }
            Place::Hub(hub,port)=>{self.x.hub_port_feature(hub,port,8,on);}
        }
    }
    /// Looks at a port without waiting for its event: some hubs post none when power goes.
    pub fn check_port(&mut self,place:Place) {
        match place {
            Place::Root(port)=>self.x.port_event(port as usize),
            Place::Hub(hub,port)=>{
                let Some(pipe)=self.x.hub_pipes.iter().find(|p|p.slot()==hub) else {return;};
                let scratch=pipe.scratch_view();
                self.x.hub_port_change(hub,port,&scratch);
            }
        }
    }
    /// Physical disk geometry (logical block bytes, number of logical blocks).
    pub fn storage_geometry(&self)->Option<(u32,u64)> {
        self.x.storage.as_ref().map(|s|(s.block_size,s.blocks))
    }
    /// Perform a bounded whole-block transfer through the existing BOT engine.
    /// The supplied slice must fit the 1 MiB block window. A transport timeout
    /// poisons the disk until controller teardown; its DMA is never reused.
    pub fn storage_read(&mut self,lba:u64,out:&mut [u8])->Result<(),StorageError> {
        self.x.storage_transfer(lba,out)
    }
    pub fn storage_write(&mut self,lba:u64,data:&[u8])->Result<(),StorageError> {
        // The block window owns the transfer data; do not expose caller memory
        // to DMA, and do not keep an immutable alias of that window.
        self.x.storage_write(lba,data)
    }
    pub fn storage_flush(&mut self)->Result<(),StorageError> {self.x.storage_flush()}
    /// Bind a block channel to the same notification used by wait().
    pub fn storage_bind(&self,ch:Handle)->Result<(),Error> {
        sys::channel_bind(ch,self.x.irq.notification,1<<62)
    }
    /// The delegated view is checked before translating any client LBA.
    pub fn storage_serve(&mut self,ch:Handle,view:Option<(u64,u64)>)->Result<(),Error> {
        self.x.storage_serve(ch,view)
    }
    pub fn stop(mut self,disable:impl FnOnce()) {
        self.x.opw(USBCMD,0);
        self.x.wait("native halt",||self.x.opr(USBSTS)&STS_HALTED!=0);
        disable();
        self.x.m.write32(self.x.rt+0x20,0);
        sys::close(self.x.irq.irq).unwrap();sys::close(self.x.irq.notification).unwrap();
        // No further use of rings or views after this point.
        unsafe {self.x.space.reclaim_physical_quiescent().unwrap();}
        println!("rv-usb: HID controller halted and all DMA reclaimed PASS");
    }
}
