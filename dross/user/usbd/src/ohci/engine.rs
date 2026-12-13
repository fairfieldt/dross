//! The OHCI host controller itself: its registers, the schedule in memory, transfers queued and retired, and the
//! root hub's ports. The class code (`super`) drives it; this file knows nothing of devices beyond endpoints.
//!
//! Memory, all physical (the controller's descriptors hold bus addresses, which on the VAIO are physical):
//! - the HCCA, 256 bytes in a page of its own;
//! - one pool of 32-byte slots for endpoint and transfer descriptors (16 bytes each, 16-byte aligned);
//! - anchors, endpoint descriptors that are always skipped: one at the head of the control list, one at the head of the
//!   bulk list, and the 63 nodes of the interrupt tree (OHCI 1.0a figure 3-5). Every real endpoint hangs behind an
//!   anchor, so neither list head register is ever rewritten while the controller runs.
//!
//! An endpoint's queue ends in a dummy TD (its TailP): a transfer fills the dummy and appends a new one, then moves
//! TailP, as Linux's `td_fill` does. Retired TDs come back on the done queue, newest first. A TD the controller has
//! retired but whose done queue has not been written back yet still links that queue, so it is never reused before it
//! is seen there ("orphan"); a TD the controller never reached is freed once its endpoint is skipped and two frames
//! have passed.
use alloc::{collections::VecDeque, vec::Vec};
use dross_rt::io::{dma_acquire, dma_release};
use dross_rt::pci::{DmaBuffer, DmaSpace, IrqEvent, Mmio};
use dross_rt::{Error, println, sys};

use crate::ohci_handoff::{self, Registers};
use crate::ohci_hw::{self, EdDirection, Pid, Toggle, cc, command, control, hcca, interrupt, reg, root};

/// Descriptor slots: anchors (65), and per device an EP0 endpoint and its dummy, per interrupt endpoint three or so,
/// per bulk transfer up to 32 TDs (a 120 KiB disk command). 1024 is several times what a hub tree of input devices,
/// a disk and a network adapter need at once, in 32 KiB.
const SLOTS: usize = 1024;
const SLOT: usize = 32;
/// QEMU's OHCI (pci-ohci, which has Apple KeyLargo's IDs, 106b:003f) stops with an unrecoverable error when one walk
/// of a list goes more than 33 times round one endpoint's TDs (hw/usb/hcd-ohci.c, `ohci_service_ed_list`: "Too many
/// endpoint descriptors in loop", in the 10.0.13 that voyage runs), and it goes round once for each packet of an OUT
/// TD. So there no more OUT packets than this wait on one endpoint. Other controllers have no such limit.
const QEMU_OUT_PACKETS: usize = 32;

pub type EdId = u16;

/// A finished transfer: its id, its endpoint, the condition code that ended it (0: complete, or a short IN), and the
/// bytes moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Done {
    pub xfer: u32,
    pub ed: EdId,
    pub cc: u8,
    pub actual: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Control,
    Bulk,
    Interrupt,
}

/// An endpoint to open.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint {
    pub address: u8,
    pub number: u8,
    pub kind: Kind,
    /// IN (for bulk and interrupt; control takes its direction from each TD).
    pub input: bool,
    pub low_speed: bool,
    pub max_packet: u16,
    /// bInterval, for interrupt endpoints.
    pub interval: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TdState {
    Free,
    /// Queued on an endpoint.
    Queued,
    /// Abandoned by its endpoint after the controller retired it: freed when the done queue brings it back.
    Orphan,
}

#[derive(Clone, Copy)]
struct Td {
    state: TdState,
    ed: EdId,
    xfer: u32,
    iova: u32,
    len: u32,
    last: bool,
}

struct Ed {
    spec: Endpoint,
    dummy: u16,
    queue: VecDeque<u16>,
    /// Bytes moved so far by the transfer at the front of the queue.
    partial: usize,
    /// The interrupt tree node it hangs from, and the frames it is polled in.
    node: Option<(usize, usize, usize)>,
    /// Consecutive transfers that ended in an error, for the log.
    errors: u32,
}

/// Counters for the log.
#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub interrupts: u64,
    pub not_ours: u64,
    pub retired: u64,
    pub halts: u64,
    pub overruns: u64,
}

pub struct Engine {
    pub m: Mmio,
    pub space: DmaSpace,
    pub irq: IrqEvent,
    /// The memory is physical (no IOMMU): this run gives it back itself once the controller is quiet.
    pub physical: bool,
    hcca: DmaBuffer,
    pool: DmaBuffer,
    free: Vec<u16>,
    tds: Vec<Td>,
    eds: Vec<Option<Ed>>,
    tree: [u16; ohci_hw::TREE_NODES],
    control_anchor: u16,
    bulk_anchor: u16,
    /// The endpoints on each list after its anchor, in order.
    control_list: Vec<EdId>,
    bulk_list: Vec<EdId>,
    load: [u32; hcca::ENTRIES],
    hc_control: u32,
    enabled: u32,
    next_xfer: u32,
    pub ports: usize,
    /// Finished transfers, oldest first, for whoever waits for them.
    pub done: VecDeque<Done>,
    /// The root hub reported a change; its interrupt is off until the ports are looked at (`root_rearm`).
    pub root_changed: bool,
    /// Why the controller can no longer be used (an unrecoverable error).
    pub dead: Option<&'static str>,
    pub stats: Stats,
    pub name: alloc::string::String,
    /// The most OUT packets queued on one endpoint at once, if the controller has a limit (`QEMU_OUT_PACKETS`).
    out_packets: Option<usize>,
}

/// The hardware's registers for the handoff.
struct Hw<'a>(&'a Mmio);
impl Registers for Hw<'_> {
    fn read(&mut self, offset: usize) -> u32 {
        self.0.read32(offset)
    }
    fn write(&mut self, offset: usize, value: u32) {
        self.0.write32(offset, value)
    }
    fn sleep_ms(&mut self, ms: u64) {
        spin_ms(ms);
    }
    fn pause(&mut self) {
        sys::yield_now();
    }
}

/// Waits without the scheduler's timer granularity mattering for short waits.
fn spin_ms(ms: u64) {
    let end = sys::after_ms(ms);
    while sys::clock() < end {
        sys::yield_now();
    }
}

impl Engine {
    fn r(&self, offset: usize) -> u32 {
        self.m.read32(offset)
    }
    fn w(&self, offset: usize, v: u32) {
        self.m.write32(offset, v)
    }
    fn addr(&self, slot: u16) -> u32 {
        self.pool.iova as u32 + slot as u32 * SLOT as u32
    }
    fn slot_of(&self, addr: u32) -> Option<u16> {
        let base = self.pool.iova as u32;
        let off = addr.checked_sub(base)? as usize;
        (off % SLOT == 0 && off / SLOT < SLOTS).then_some((off / SLOT) as u16)
    }
    fn dw(&self, slot: u16, word: usize) -> u32 {
        self.pool.read32(slot as usize * SLOT + word * 4)
    }
    fn set_dw(&self, slot: u16, word: usize, v: u32) {
        self.pool.write32(slot as usize * SLOT + word * 4, v)
    }
    fn alloc(&mut self) -> Result<u16, Error> {
        let slot = self.free.pop().ok_or(Error::NoResources)?;
        for word in 0..SLOT / 4 {
            self.set_dw(slot, word, 0);
        }
        Ok(slot)
    }
    fn release(&mut self, slot: u16) {
        self.tds[slot as usize].state = TdState::Free;
        self.free.push(slot);
    }

    fn handoff(m: &Mmio, vendor: u16, device: u16) -> Result<ohci_handoff::Report, Error> {
        let rev = m.read32(reg::REVISION);
        if rev & 0xff != 0x10 || (rev & ohci_hw::REVISION_LEGACY != 0 && m.len() < reg::HCE_CONTROL + 4) {
            return Err(Error::Io);
        }
        Ok(ohci_handoff::take(&mut Hw(m), vendor, device))
    }

    /// Both the schedule and the legacy interface must still belong to this run at the handoff
    /// barrier, not just immediately after the first reset.
    pub fn owns_running_bus(&self) -> bool {
        let rev = self.r(reg::REVISION);
        rev & 0xff == 0x10 && self.r(reg::CONTROL) & (control::IR | control::HCFS) == control::OPERATIONAL
            && self.r(reg::HCCA) == self.hcca.iova as u32
            && self.r(reg::INTERRUPT_ENABLE) & (interrupt::MIE | interrupt::WDH) == interrupt::MIE | interrupt::WDH
            && (rev & ohci_hw::REVISION_LEGACY == 0 || (self.m.len() >= reg::HCE_CONTROL + 4
                && self.r(reg::HCE_CONTROL) & (ohci_handoff::hce::EMULATION_ENABLE | ohci_handoff::hce::IRQ_ENABLE) == 0))
    }

    /// Takes the controller from whoever has it and starts it: Linux's `quirk_usb_handoff_ohci` (in `ohci_handoff`),
    /// then `ohci_run`. Interrupts stay off until `irq` is bound.
    /// # Safety
    /// This run owns the controller's bus mastering; `space` is physical DMA or the function's domain.
    pub unsafe fn start(name: alloc::string::String, vendor: u16, device: u16, m: Mmio,
        resources: impl FnOnce() -> Result<(DmaSpace, bool, IrqEvent), Error>, enable_bus_master: impl FnOnce())
        -> Result<Engine, Error> {
        let report = Self::handoff(&m, vendor, device)?;
        println!("{name}: revision {:#x}, control was {:#x} ({:?}){}{}", report.revision, report.control_before, report.owner,
            match (report.released_after_ms, report.forced) {
                (Some(ms), _) => alloc::format!(", BIOS let go after {ms} ms"),
                (None, true) => alloc::string::String::from(", BIOS never let go: taken anyway"),
                _ => alloc::string::String::new(),
            },
            match (report.emulation_before, report.emulation_after) {
                (Some(before), Some(after)) => alloc::format!(", legacy emulation {before:#x} -> {after:#x}{}",
                    if report.emulation_forced_off { " (switched off here)" } else { "" }),
                _ => alloc::string::String::new(),
            });
        if !report.taken() {
            println!("{name}: handoff failed, control {:#x}, command status {:#x}", report.control_after, m.read32(reg::COMMAND_STATUS));
            return Err(Error::Io);
        }
        let (mut space, physical, irq) = resources()?;
        let hcca = space.alloc(4096)?;
        let pool = space.alloc(SLOTS * SLOT)?;
        if hcca.iova > u32::MAX as u64 || pool.iova + (SLOTS * SLOT) as u64 > u32::MAX as u64 {
            println!("{name}: DMA memory above 4 GiB");
            return Err(Error::OutOfRange);
        }
        let mut e = Engine {
            m, space, irq, physical, hcca, pool,
            free: (0..SLOTS as u16).rev().collect(),
            tds: alloc::vec![Td { state: TdState::Free, ed: 0, xfer: 0, iova: 0, len: 0, last: false }; SLOTS],
            eds: (0..SLOTS).map(|_| None).collect(),
            tree: [0; ohci_hw::TREE_NODES],
            control_anchor: 0, bulk_anchor: 0,
            control_list: Vec::new(), bulk_list: Vec::new(),
            load: [0; hcca::ENTRIES],
            hc_control: 0, enabled: 0, next_xfer: 1, ports: 0,
            done: VecDeque::new(), root_changed: false, dead: None, stats: Stats::default(), name,
            out_packets: ((vendor, device) == (0x106b, 0x003f)).then_some(QEMU_OUT_PACKETS),
        };
        if let Some(most) = e.out_packets {
            println!("{}: QEMU's OHCI: at most {most} packets wait on an OUT endpoint", e.name);
        }
        e.build_schedule()?;
        enable_bus_master();
        e.run()?;
        Ok(e)
    }

    fn anchor(&mut self) -> Result<u16, Error> {
        let slot = self.alloc()?;
        self.set_dw(slot, 0, ohci_hw::ed_info(0, 0, EdDirection::FromTd, false, 8) | ohci_hw::ED_SKIP);
        Ok(slot)
    }

    /// The anchors and the interrupt table, before the controller is pointed at them.
    fn build_schedule(&mut self) -> Result<(), Error> {
        self.control_anchor = self.anchor()?;
        self.bulk_anchor = self.anchor()?;
        for node in 0..ohci_hw::TREE_NODES {
            self.tree[node] = self.anchor()?;
        }
        for node in 0..ohci_hw::TREE_NODES {
            let next = ohci_hw::tree_parent(node).map_or(0, |p| self.addr(self.tree[p]));
            self.set_dw(self.tree[node], 3, next);
        }
        self.hcca.slice()[..hcca::SIZE].fill(0);
        for frame in 0..hcca::ENTRIES {
            let node = ohci_hw::tree_node(hcca::ENTRIES, frame);
            self.hcca.write32(hcca::INTERRUPT_TABLE + frame * 4, self.addr(self.tree[node]));
        }
        dma_release();
        Ok(())
    }

    /// Linux 5619b098e2fb `ohci_run`: USBRESET for 50 ms (the bus reset devices see), a software reset, then within
    /// 2 ms the schedule, frame timing and USBOPERATIONAL. Then the root hub's power, as `ohci_run` and the hub
    /// driver's `hub_power_on` set it, and the power-on-to-good wait.
    fn run(&mut self) -> Result<(), Error> {
        let name = self.name.clone();
        // The handoff left USBSUSPEND after a software reset, where reading HcFmInterval is what Linux does on the
        // M5237 too.
        let fi = self.r(reg::FM_INTERVAL) & 0x3fff;
        if fi != ohci_hw::FRAME_INTERVAL {
            println!("{name}: frame interval {fi:#x}, not {:#x}", ohci_hw::FRAME_INTERVAL);
        }
        let fi = if fi == 0 { ohci_hw::FRAME_INTERVAL } else { fi };
        self.hc_control = self.r(reg::CONTROL) & control::RWC | control::RESET;
        self.w(reg::CONTROL, self.hc_control);
        let _ = self.r(reg::CONTROL);
        self.pause(50);
        let mut init_reset = false;
        loop {
            self.w(reg::COMMAND_STATUS, command::HCR);
            let mut polls = 0;
            while self.r(reg::COMMAND_STATUS) & command::HCR != 0 {
                polls += 1;
                if polls > ohci_handoff::RESET_POLLS {
                    println!("{name}: controller reset timed out");
                    return Err(Error::TimedOut);
                }
            }
            // USBSUSPEND now; USBOPERATIONAL within 2 ms, so nothing slow until then.
            if init_reset {
                self.w(reg::CONTROL, self.hc_control);
                let _ = self.r(reg::CONTROL);
            }
            self.w(reg::CONTROL_HEAD_ED, self.addr(self.control_anchor));
            self.w(reg::BULK_HEAD_ED, self.addr(self.bulk_anchor));
            self.w(reg::HCCA, self.hcca.iova as u32);
            let current = self.r(reg::FM_INTERVAL);
            self.w(reg::FM_INTERVAL, ohci_hw::fm_interval(fi, current));
            self.w(reg::PERIODIC_START, ohci_hw::periodic_start(fi));
            // Linux's OHCI_QUIRK_INITRESET: some controllers need a second reset to take these.
            if self.r(reg::FM_INTERVAL) & 0x3fff_0000 == 0 || self.r(reg::PERIODIC_START) == 0 {
                if !init_reset {
                    init_reset = true;
                    continue;
                }
                println!("{name}: frame registers won't set ({:#x} {:#x})", self.r(reg::FM_INTERVAL), self.r(reg::PERIODIC_START));
                return Err(Error::Io);
            }
            break;
        }
        self.hc_control = self.hc_control & control::RWC | control::CBSR | control::OPERATIONAL
            | control::PLE | control::CLE | control::BLE;
        self.w(reg::CONTROL, self.hc_control);
        self.w(reg::INTERRUPT_STATUS, !0);
        if init_reset {
            println!("{name}: needed a second reset to take its frame registers");
        }
        // The root hub: per-port over-current protection, global power, then each port's own.
        let mut a = self.r(reg::RH_DESCRIPTOR_A);
        a &= !root::A_NOCP;
        a |= root::A_OCPM;
        self.w(reg::RH_DESCRIPTOR_A, a);
        self.w(reg::RH_STATUS, root::STATUS_LPSC);
        self.w(reg::RH_DESCRIPTOR_B, if a & root::A_NPS != 0 { 0 } else { root::B_PPCM_ALL });
        let _ = self.r(reg::CONTROL);
        self.ports = (a & root::A_NDP).min(15) as usize;
        let good = (a >> root::A_POTPGT_SHIFT) as u64 * 2;
        self.pause(good);
        for port in 1..=self.ports {
            self.write_port(port, root::PORT_PPS);
        }
        self.pause(good.max(20));
        let state = self.r(reg::CONTROL) & control::HCFS;
        println!("{name}: running, control {:#x}, {} ports, power {}, power-good {good} ms, HCCA {:#x}, descriptors {:#x}",
            self.r(reg::CONTROL), self.ports,
            if a & root::A_NPS != 0 { "always on" } else if a & root::A_PSM != 0 { "per port" } else { "ganged" },
            self.hcca.iova, self.pool.iova);
        if state != control::OPERATIONAL {
            println!("{name}: did not become operational (control {:#x})", self.r(reg::CONTROL));
            return Err(Error::Io);
        }
        Ok(())
    }

    /// Turns the controller's interrupts on (after `irq` is bound).
    pub fn enable_interrupts(&mut self) {
        self.enabled = interrupt::RUNNING;
        self.w(reg::INTERRUPT_STATUS, !0);
        self.w(reg::INTERRUPT_ENABLE, self.enabled);
    }

    /// Lets `ms` pass, answering the (perhaps shared) interrupt line meanwhile.
    pub fn pause(&mut self, ms: u64) {
        let end = sys::after_ms(ms);
        loop {
            self.service();
            if sys::clock() >= end {
                break;
            }
            let _ = self.irq.wait(end);
        }
    }

    pub fn frame(&self) -> u16 {
        self.r(reg::FM_NUMBER) as u16
    }

    /// Two frame boundaries: whatever the controller was doing with a descriptor when this began, it has finished.
    pub fn wait_frames(&self) {
        let start = self.frame();
        let end = sys::after_ms(20);
        while self.frame().wrapping_sub(start) < 2 && sys::clock() < end {
            sys::yield_now();
        }
    }

    pub fn port(&self, port: usize) -> ohci_hw::Port {
        ohci_hw::Port::read(self.r(reg::RH_PORT_STATUS + 4 * (port - 1)))
    }
    pub fn port_raw(&self, port: usize) -> u32 {
        self.r(reg::RH_PORT_STATUS + 4 * (port - 1))
    }
    pub fn write_port(&self, port: usize, v: u32) {
        self.w(reg::RH_PORT_STATUS + 4 * (port - 1), v)
    }

    /// Clears a port's change bits; true if any was set.
    pub fn clear_port_changes(&self, port: usize) -> bool {
        let changes = self.port(port).changes;
        if changes != 0 {
            self.write_port(port, changes);
        }
        changes != 0
    }

    /// Linux `root_port_reset`: 50 ms of reset as 10 ms pulses, then the reset change that ends it. The port's state
    /// after, or None if the device went or the port would not enable.
    pub fn reset_port(&mut self, port: usize) -> Option<ohci_hw::Port> {
        let end = sys::after_ms(ohci_hw::PORT_RESET_MS);
        loop {
            // Any reset in progress finishes first.
            let wait = sys::after_ms(2 * ohci_hw::PORT_RESET_PULSE_MS);
            while self.port(port).resetting && sys::clock() < wait {
                sys::yield_now();
            }
            let p = self.port(port);
            if p.resetting || !p.connected {
                return None;
            }
            if p.reset_changed {
                self.write_port(port, root::PORT_PRSC);
            }
            self.write_port(port, root::PORT_PRS);
            self.pause(ohci_hw::PORT_RESET_PULSE_MS);
            if sys::clock() >= end {
                break;
            }
        }
        let wait = sys::after_ms(100);
        while (self.port(port).resetting || !self.port(port).reset_changed) && sys::clock() < wait {
            sys::yield_now();
        }
        let p = self.port(port);
        self.write_port(port, root::PORT_PRSC | root::PORT_PESC);
        (p.connected && p.enabled && !p.resetting).then_some(p)
    }

    /// Opens an endpoint: its descriptor, its dummy TD, and its place in the schedule.
    pub fn open(&mut self, spec: Endpoint) -> Result<EdId, Error> {
        let ed = self.alloc()?;
        let dummy = match self.alloc() {
            Ok(d) => d,
            Err(e) => {
                self.free.push(ed);
                return Err(e);
            }
        };
        let direction = match spec.kind {
            Kind::Control => EdDirection::FromTd,
            _ if spec.input => EdDirection::In,
            _ => EdDirection::Out,
        };
        self.set_dw(ed, 0, ohci_hw::ed_info(spec.address, spec.number, direction, spec.low_speed, spec.max_packet.max(8)));
        self.set_dw(ed, 1, self.addr(dummy));
        self.set_dw(ed, 2, self.addr(dummy));
        self.set_dw(ed, 3, 0);
        self.tds[dummy as usize] = Td { state: TdState::Queued, ed, xfer: 0, iova: 0, len: 0, last: false };
        let mut node = None;
        match spec.kind {
            Kind::Control | Kind::Bulk => {
                let (anchor, list) = if spec.kind == Kind::Control {
                    (self.control_anchor, &self.control_list)
                } else {
                    (self.bulk_anchor, &self.bulk_list)
                };
                let last = list.last().copied().unwrap_or(anchor);
                dma_release();
                self.set_dw(last, 3, self.addr(ed));
                if spec.kind == Kind::Control { self.control_list.push(ed) } else { self.bulk_list.push(ed) }
            }
            Kind::Interrupt => {
                let period = ohci_hw::interval(spec.interval);
                let branch = ohci_hw::branch(&self.load, period);
                let n = ohci_hw::tree_node(period, branch);
                let anchor = self.tree[n];
                self.set_dw(ed, 3, self.dw(anchor, 3));
                dma_release();
                self.set_dw(anchor, 3, self.addr(ed));
                for f in (branch..hcca::ENTRIES).step_by(period) {
                    self.load[f] += 1;
                }
                node = Some((n, period, branch));
            }
        }
        self.eds[ed as usize] = Some(Ed { spec, dummy, queue: VecDeque::new(), partial: 0, node, errors: 0 });
        Ok(ed)
    }

    /// Points an idle control endpoint at the address and packet size its device has after SET_ADDRESS.
    pub fn retarget(&mut self, ed: EdId, address: u8, max_packet: u16) {
        let Some(e) = self.eds[ed as usize].as_mut() else { return };
        e.spec.address = address;
        e.spec.max_packet = max_packet;
        let (number, low_speed) = (e.spec.number, e.spec.low_speed);
        let info = self.dw(ed, 0) & ohci_hw::ED_SKIP
            | ohci_hw::ed_info(address, number, EdDirection::FromTd, low_speed, max_packet.max(8));
        self.set_dw(ed, 0, info);
        dma_release();
    }

    pub fn spec(&self, ed: EdId) -> Option<Endpoint> {
        self.eds.get(ed as usize)?.as_ref().map(|e| e.spec)
    }

    /// Transfers queued and not yet finished on an endpoint.
    pub fn queued(&self, ed: EdId) -> usize {
        self.eds[ed as usize].as_ref().map_or(0, |e| e.queue.len())
    }

    /// Starts the next data toggle at DATA0, after the device's halt was cleared. Only for an idle endpoint.
    pub fn reset_toggle(&mut self, ed: EdId) {
        let head = self.dw(ed, 2);
        self.set_dw(ed, 2, head & !(ohci_hw::ED_CARRY | ohci_hw::ED_HALTED));
    }

    fn append(&mut self, ed: EdId, info: u32, iova: u32, len: usize, xfer: u32, last: bool) -> Result<(), Error> {
        let next = self.alloc()?;
        let td = self.eds[ed as usize].as_ref().ok_or(Error::NotFound)?.dummy;
        let (cbp, be) = ohci_hw::td_buffer(iova, len);
        self.set_dw(td, 0, info);
        self.set_dw(td, 1, cbp);
        self.set_dw(td, 2, self.addr(next));
        self.set_dw(td, 3, be);
        self.tds[td as usize] = Td { state: TdState::Queued, ed, xfer, iova, len: len as u32, last };
        self.tds[next as usize] = Td { state: TdState::Queued, ed, xfer: 0, iova: 0, len: 0, last: false };
        let e = self.eds[ed as usize].as_mut().unwrap();
        e.dummy = next;
        e.queue.push_back(td);
        dma_release();
        self.set_dw(ed, 1, self.addr(next));
        Ok(())
    }

    fn new_xfer(&mut self) -> u32 {
        let x = self.next_xfer;
        self.next_xfer = self.next_xfer.wrapping_add(1).max(1);
        x
    }

    /// Whether `transfers` single-TD transfers (up to 4 KiB each) can be queued now.
    pub fn room_for(&self, transfers: usize) -> bool {
        self.free.len() >= 2 * transfers
    }

    /// Whether `len` more bytes may be queued on OUT endpoint `ed` now, under the controller's limit on the packets
    /// waiting on one endpoint (only QEMU's has one). One transfer alone always may.
    pub fn out_fits(&self, ed: EdId, len: usize) -> bool {
        let (Some(most), Some(e)) = (self.out_packets, self.eds[ed as usize].as_ref()) else { return true };
        let mps = (e.spec.max_packet as usize).max(1);
        let packets = |n: usize| n.div_ceil(mps).max(1);
        let queued: usize = e.queue.iter().map(|&t| packets(self.tds[t as usize].len as usize)).sum();
        queued == 0 || queued + packets(len) <= most
    }

    fn reserve(&self, tds: usize) -> Result<(), Error> {
        // Each TD needs a new dummy.
        if self.free.len() < tds + 1 { Err(Error::NoResources) } else { Ok(()) }
    }

    /// A control transfer: SETUP (DATA0) from the 8 bytes at `setup`, a data stage (DATA1, short allowed) if `data`,
    /// and the status stage (DATA1, the other way).
    pub fn control(&mut self, ed: EdId, setup: u32, data: Option<(u32, usize, bool)>) -> Result<u32, Error> {
        if let Some((_, len, _)) = data && len > ohci_hw::TD_MAX { return Err(Error::InvalidArgs) }
        self.reserve(3)?;
        let x = self.new_xfer();
        let held = ohci_hw::DI_INTERMEDIATE;
        self.append(ed, ohci_hw::td_info(Pid::Setup, Toggle::Data0, false, held), setup, 8, x, false)?;
        let status_in = match data {
            Some((iova, len, input)) if len > 0 => {
                let pid = if input { Pid::In } else { Pid::Out };
                self.append(ed, ohci_hw::td_info(pid, Toggle::Data1, true, held), iova, len, x, false)?;
                !input
            }
            _ => true,
        };
        let pid = if status_in { Pid::In } else { Pid::Out };
        self.append(ed, ohci_hw::td_info(pid, Toggle::Data1, false, 0), 0, 0, x, true)?;
        self.w(reg::COMMAND_STATUS, command::CLF);
        Ok(x)
    }

    /// A bulk or interrupt transfer in the endpoint's direction.
    pub fn transfer(&mut self, ed: EdId, iova: u32, len: usize) -> Result<u32, Error> {
        let spec = self.spec(ed).ok_or(Error::NotFound)?;
        let parts = ohci_hw::split(iova, len);
        self.reserve(parts.len())?;
        let x = self.new_xfer();
        let pid = if spec.input { Pid::In } else { Pid::Out };
        let count = parts.len();
        for (i, (at, n, last)) in parts.into_iter().enumerate() {
            let di = if i + 1 == count { 0 } else { ohci_hw::DI_INTERMEDIATE };
            // A short packet may end only the last TD (Linux TD_R on the final TD); OUT never ends short.
            let round = last && spec.input;
            self.append(ed, ohci_hw::td_info(pid, Toggle::Carry, round, di), at, n, x, i + 1 == count)?;
        }
        if spec.kind == Kind::Bulk {
            self.w(reg::COMMAND_STATUS, command::BLF);
        }
        Ok(x)
    }

    /// Looks at the controller after its interrupt (or a wait): retires what the done queue brings, notes root hub
    /// changes, and clears what it saw, so that the shared line goes quiet before it is answered.
    pub fn service(&mut self) {
        if self.dead.is_some() {
            return;
        }
        let status = self.r(reg::INTERRUPT_STATUS);
        if status == u32::MAX {
            // The controller has gone from the bus (or its BAR reads as nothing).
            self.dead = Some("registers read all ones");
            return;
        }
        let ours = status & self.enabled;
        if ours == 0 {
            self.stats.not_ours += 1;
            return;
        }
        self.stats.interrupts += 1;
        if ours & interrupt::WDH != 0 {
            self.reap();
            self.w(reg::INTERRUPT_STATUS, interrupt::WDH);
        }
        if ours & interrupt::RHSC != 0 {
            // Some controllers keep RHSC up while any port change bit is set (Linux `ohci_irq`): off until the ports
            // have been looked at.
            self.w(reg::INTERRUPT_STATUS, interrupt::RHSC);
            self.w(reg::INTERRUPT_DISABLE, interrupt::RHSC);
            self.enabled &= !interrupt::RHSC;
            self.root_changed = true;
        }
        if ours & interrupt::RD != 0 {
            self.w(reg::INTERRUPT_STATUS, interrupt::RD);
        }
        if ours & interrupt::UE != 0 {
            println!("{}: unrecoverable error: control {:#x} status {:#x} interrupts {status:#x} frame {} current EDs: \
                period {:#x} control {:#x} bulk {:#x} done {:#x}", self.name, self.r(reg::CONTROL), self.r(reg::COMMAND_STATUS),
                self.frame(), self.r(reg::PERIOD_CURRENT_ED), self.r(reg::CONTROL_CURRENT_ED), self.r(reg::BULK_CURRENT_ED),
                self.r(reg::DONE_HEAD));
            self.w(reg::INTERRUPT_DISABLE, interrupt::ALL);
            self.w(reg::INTERRUPT_STATUS, !0);
            self.enabled = 0;
            self.dead = Some("unrecoverable error");
        }
        let other = status & (interrupt::SO | interrupt::SF | interrupt::FNO);
        if other != 0 {
            if other & interrupt::SO != 0 {
                self.stats.overruns += 1;
            }
            self.w(reg::INTERRUPT_STATUS, other);
        }
    }

    /// The root hub's interrupt again, after its ports' change bits were cleared.
    pub fn root_rearm(&mut self) {
        self.root_changed = false;
        if self.dead.is_none() {
            self.enabled |= interrupt::RHSC;
            self.w(reg::INTERRUPT_ENABLE, interrupt::RHSC);
        }
    }

    /// The done queue, oldest first.
    fn reap(&mut self) {
        let mut head = self.hcca.read32(hcca::DONE_HEAD) & ohci_hw::ED_POINTER;
        self.hcca.write32(hcca::DONE_HEAD, 0);
        dma_acquire();
        let mut list = Vec::new();
        while head != 0 {
            let Some(slot) = self.slot_of(head) else {
                println!("{}: done queue points outside the descriptors: {head:#x}", self.name);
                self.dead = Some("done queue outside the descriptors");
                break;
            };
            if list.len() >= SLOTS {
                println!("{}: done queue does not end", self.name);
                self.dead = Some("done queue loops");
                break;
            }
            list.push(slot);
            head = self.dw(slot, 2) & ohci_hw::ED_POINTER;
        }
        for &slot in list.iter().rev() {
            self.retire(slot);
        }
    }

    fn retire(&mut self, slot: u16) {
        let td = self.tds[slot as usize];
        match td.state {
            TdState::Orphan => {
                self.release(slot);
                return;
            }
            TdState::Free => {
                println!("{}: the done queue brought back TD {:#x}, which is not in use", self.name, self.addr(slot));
                return;
            }
            TdState::Queued => {}
        }
        self.stats.retired += 1;
        let info = self.dw(slot, 0);
        let cbp = self.dw(slot, 1);
        let code = ohci_hw::td_condition(info);
        let actual = ohci_hw::td_actual(td.iova, td.len as usize, cbp);
        let ed = td.ed;
        let Some(e) = self.eds[ed as usize].as_mut() else {
            self.release(slot);
            return;
        };
        match e.queue.iter().position(|&t| t == slot) {
            Some(0) => {
                e.queue.pop_front();
            }
            Some(i) => {
                println!("{}: TD retired out of order on endpoint {}.{}", self.name, e.spec.address, e.spec.number);
                e.queue.remove(i);
            }
            None => {}
        }
        e.partial += actual;
        if code == cc::NO_ERROR {
            e.errors = 0;
            if td.last {
                let total = core::mem::take(&mut e.partial);
                self.done.push_back(Done { xfer: td.xfer, ed, cc: 0, actual: total });
            }
            self.release(slot);
            return;
        }
        // The controller halted the endpoint at this TD. The rest of its transfer never ran: drop it, and let the
        // endpoint go on with whatever comes next, keeping its toggle (Linux `ed_halted`).
        let spec = e.spec;
        let short = code == cc::DATA_UNDERRUN && spec.input && spec.kind != Kind::Control;
        let mut dropped = Vec::new();
        while let Some(&t) = e.queue.front() {
            if self.tds[t as usize].xfer != td.xfer {
                break;
            }
            e.queue.pop_front();
            dropped.push(t);
        }
        let total = core::mem::take(&mut e.partial);
        let next = e.queue.front().copied().unwrap_or(e.dummy);
        if !short {
            e.errors += 1;
        }
        let errors = e.errors;
        let head = self.dw(ed, 2);
        if !short {
            self.stats.halts += 1;
            // Quiet after a few in a row: an unplugged device's interrupt endpoint fails every frame until its removal
            // is seen.
            if errors <= 3 {
                println!("{}: endpoint {}.{}{} ({:?}{}) halted: TD {:#x} {} (code {code}), info {info:#x} errors {}, \
                    {actual} of {} bytes, buffer at {cbp:#x}, head {head:#x} tail {:#x}; {} more TDs of the transfer dropped",
                    self.name, spec.address, spec.number, if spec.input { " in" } else { "" }, spec.kind,
                    if spec.low_speed { ", low speed" } else { "" }, self.addr(slot), ohci_hw::cc_name(code),
                    ohci_hw::td_errors(info), td.len, self.dw(ed, 1), dropped.len());
            }
        }
        if head & ohci_hw::ED_HALTED == 0 {
            println!("{}: endpoint {}.{} not halted after an error (head {head:#x})", self.name, spec.address, spec.number);
        }
        // The controller stopped at this TD, so it never reached the rest of the transfer: they go back at once. The
        // endpoint resumes at the next transfer, with the toggle it has (Linux `ed_halted`). Halted, the controller
        // leaves HeadP alone, and one write moves it and clears the halt.
        self.set_dw(ed, 2, self.addr(next) | head & ohci_hw::ED_CARRY);
        dma_release();
        self.done.push_back(Done { xfer: td.xfer, ed, cc: if short { 0 } else { code }, actual: total });
        self.release(slot);
        for t in dropped {
            self.release(t);
        }
        match spec.kind {
            Kind::Control => self.w(reg::COMMAND_STATUS, command::CLF),
            Kind::Bulk => self.w(reg::COMMAND_STATUS, command::BLF),
            Kind::Interrupt => {}
        }
    }

    /// Stops everything queued on an endpoint: skipped, two frames, then what the controller never reached is freed and
    /// what it retired waits for the done queue. Their transfers end with code `cc::NOT_ACCESSED` (if nobody took them
    /// already). The endpoint stays skipped if `keep_skipped`, else it runs again (empty) with its toggle kept.
    pub fn cancel(&mut self, ed: EdId, keep_skipped: bool) -> Vec<u32> {
        let mut ended = Vec::new();
        if self.eds[ed as usize].is_none() {
            return ended;
        }
        let info = self.dw(ed, 0);
        self.set_dw(ed, 0, info | ohci_hw::ED_SKIP);
        dma_release();
        if self.dead.is_none() && self.r(reg::CONTROL) & control::HCFS == control::OPERATIONAL {
            self.wait_frames();
            // Anything retired meanwhile.
            self.service();
        }
        let head = self.dw(ed, 2);
        let at = self.slot_of(head & ohci_hw::ED_POINTER);
        let e = self.eds[ed as usize].as_mut().unwrap();
        let queue: Vec<u16> = e.queue.drain(..).collect();
        e.partial = 0;
        let dummy = e.dummy;
        let reached = at.and_then(|at| queue.iter().position(|&t| t == at)).unwrap_or(queue.len());
        for (i, &t) in queue.iter().enumerate() {
            let x = self.tds[t as usize].xfer;
            if !ended.contains(&x) {
                ended.push(x);
            }
            if i < reached {
                // Retired, not yet back on the done queue.
                self.tds[t as usize].state = TdState::Orphan;
            } else {
                self.release(t);
            }
        }
        self.set_dw(ed, 2, self.addr(dummy) | head & ohci_hw::ED_CARRY);
        dma_release();
        if !keep_skipped {
            self.set_dw(ed, 0, info & !ohci_hw::ED_SKIP);
        }
        // Finished transfers of this endpoint not yet taken stay; the canceled ones are reported as such.
        for &x in &ended {
            if !self.done.iter().any(|d| d.xfer == x) {
                self.done.push_back(Done { xfer: x, ed, cc: cc::NOT_ACCESSED, actual: 0 });
            }
        }
        ended
    }

    /// Takes an endpoint out of the schedule and frees it, with everything queued on it.
    pub fn close(&mut self, ed: EdId) {
        if self.eds.get(ed as usize).is_none_or(|e| e.is_none()) {
            return;
        }
        let _ = self.cancel(ed, true);
        let e = self.eds[ed as usize].take().unwrap();
        let next = self.dw(ed, 3);
        let running = self.dead.is_none() && self.r(reg::CONTROL) & control::HCFS == control::OPERATIONAL;
        match e.spec.kind {
            Kind::Control | Kind::Bulk => {
                let (anchor, list) = if e.spec.kind == Kind::Control {
                    (self.control_anchor, &mut self.control_list)
                } else {
                    (self.bulk_anchor, &mut self.bulk_list)
                };
                if let Some(i) = list.iter().position(|&x| x == ed) {
                    let prev = if i == 0 { anchor } else { list[i - 1] };
                    list.remove(i);
                    self.set_dw(prev, 3, next);
                }
            }
            Kind::Interrupt => {
                if let Some((node, period, branch)) = e.node {
                    let mut prev = self.tree[node];
                    for _ in 0..SLOTS {
                        let n = self.dw(prev, 3);
                        if n == self.addr(ed) {
                            self.set_dw(prev, 3, next);
                            break;
                        }
                        match self.slot_of(n) {
                            Some(s) if self.eds[s as usize].is_some() => prev = s,
                            _ => break,
                        }
                    }
                    for f in (branch..hcca::ENTRIES).step_by(period) {
                        self.load[f] = self.load[f].saturating_sub(1);
                    }
                }
            }
        }
        dma_release();
        if running {
            // The controller may have been on it; after two frames it has followed its (unchanged) next pointer away.
            self.wait_frames();
            let current = [reg::CONTROL_CURRENT_ED, reg::BULK_CURRENT_ED, reg::PERIOD_CURRENT_ED];
            let end = sys::after_ms(50);
            while current.iter().any(|&r| self.r(r) & ohci_hw::ED_POINTER == self.addr(ed)) {
                if sys::clock() > end {
                    println!("{}: endpoint {:#x} still current after 50 ms; its memory is kept", self.name, self.addr(ed));
                    return;
                }
                sys::yield_now();
            }
        }
        self.release(e.dummy);
        self.release(ed);
    }

    /// Same ownership handshake as cold start, including shutting off firmware legacy keyboard emulation.
    /// Called only after pcid has verified the BAR, memory decode and BME-off. The endpoint owners have all
    /// been removed. No pre-sleep TD (including an orphan on an old done list) can be reused as a completion.
    pub fn restart(&mut self, dev: &dross_rt::pci::Device) -> Result<(), Error> {
        if dev.config_read(4, 2)? & 6 != 2 { return Err(Error::Io); }
        let report = Self::handoff(&self.m, dev.info.vendor, dev.info.device)?;
        println!("{}: S3 ownership {:?}, control {:#x}, legacy {:?} -> {:?}", self.name, report.owner,
            report.control_after, report.emulation_before, report.emulation_after);
        if !report.taken() || self.endpoints() != 0 { return Err(Error::Io); }
        self.free.clear();
        self.free.extend((0..SLOTS as u16).rev());
        for td in &mut self.tds { td.state = TdState::Free; }
        self.control_list.clear();
        self.bulk_list.clear();
        self.load.fill(0);
        self.done.clear();
        self.root_changed = false;
        self.build_schedule()?;
        dev.enable()?;
        self.run()?;
        self.enable_interrupts();
        let frame = self.frame();
        self.pause(5);
        if self.frame() == frame || !self.owns_running_bus() || self.dead.is_some() {
            return Err(Error::Io);
        }
        Ok(())
    }

    /// Stops the controller for good: no interrupt, no list processing, no DMA (USBRESET, Linux `ohci_stop`'s
    /// `ohci_usb_reset`). The ports are reset with it, so the next run enumerates from scratch.
    pub fn stop(&mut self) -> bool {
        self.w(reg::INTERRUPT_DISABLE, interrupt::ALL);
        self.w(reg::INTERRUPT_STATUS, !0);
        self.enabled = 0;
        self.hc_control &= control::RWC;
        self.w(reg::CONTROL, self.hc_control);
        let _ = self.r(reg::CONTROL);
        // A transaction in flight ends within the frame.
        spin_ms(3);
        let state = self.r(reg::CONTROL);
        let quiet = state & (control::HCFS | control::IR | control::CLE | control::BLE | control::PLE | control::IE) == control::RESET
            && self.r(reg::INTERRUPT_ENABLE) & interrupt::ALL == 0;
        println!("{}: stopped, control {state:#x}, interrupts {:#x}, status {:#x}", self.name,
            self.r(reg::INTERRUPT_ENABLE), self.r(reg::INTERRUPT_STATUS));
        quiet
    }

    /// Descriptor slots in use, for the accounting line.
    pub fn slots_used(&self) -> usize {
        SLOTS - self.free.len()
    }
    pub fn endpoints(&self) -> usize {
        self.eds.iter().flatten().count()
    }
    pub fn control_register(&self) -> u32 {
        self.r(reg::CONTROL)
    }
    /// A register dump for a log line that has to explain a failure.
    pub fn describe(&self, ed: EdId) -> alloc::string::String {
        alloc::format!("ed {:#x}: {:#x} tail {:#x} head {:#x} next {:#x}; control {:#x} status {:#x} frame {}",
            self.addr(ed), self.dw(ed, 0), self.dw(ed, 1), self.dw(ed, 2), self.dw(ed, 3), self.r(reg::CONTROL),
            self.r(reg::COMMAND_STATUS), self.frame())
    }
}
