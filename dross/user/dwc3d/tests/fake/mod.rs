//! A fake DWC_usb3: registers, endpoint commands, TRB walks and events, written from what Linux's `drivers/usb/dwc3` shows of the
//! hardware. The Synopsys databook isn't public, so **a pass shows the driver agrees with our reading of the hardware, and no more**.
//! Behaviour Linux states in a comment or depends on is unmarked; `[inference]` marks what we had to guess.
//!
//! Anything Linux's driver takes care never to do is a `violation`, which fails the test on the spot.
pub mod host;

use dma_memory::{CACHE_LINE, DmaMemory, SplitView};
use dwc3d::Bus;
use dwc3d::regs::*;
use dwc3d::trb::{self, CSP, HWO, IOC, LINK, LST, TYPE_MASK, Trb};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;

/// Above 4 GiB, so a driver dropping the high half of an address gets found out.
pub const DMA_BASE: u64 = 0x1_2340_0000;
pub const SNPSID_310A: u32 = 0x5533_310a;
const CONTROLLER: &str = "DWC3 fake:";

macro_rules! violation {
    ($($arg:tt)*) => { panic!("{} {}", CONTROLLER, format!($($arg)*)) };
}

#[derive(Default, Clone, Copy)]
struct Line {
    /// Written by the CPU since its last flush. A cache could write it back at any moment.
    cpu_dirty: bool,
    /// Written by the device since the CPU's last invalidate.
    device_wrote: bool,
    /// How many TRBs in this line the device has fetched and not finished.
    device_owns: u32,
}

/// SplitView, which catches a missing sync by showing stale bytes, plus the rule it can't see: a line has one owner at a time. Without
/// this, sharing a line between a CPU-written and a device-written TRB would pass here and lose data on a phone.
pub struct Memory {
    view: SplitView,
    lines: RefCell<Vec<Line>>,
    /// Flushes and invalidates that overlap these ranges do nothing, for tests that the fake notices.
    pub drop_flushes: Cell<Option<(usize, usize)>>,
    pub drop_invalidates: Cell<Option<(usize, usize)>>,
}

impl Memory {
    pub fn new(bytes: usize) -> Rc<Memory> {
        Rc::new(Memory {
            view: SplitView::new(DMA_BASE, bytes),
            lines: RefCell::new(vec![Line::default(); bytes.div_ceil(CACHE_LINE)]),
            drop_flushes: Cell::new(None),
            drop_invalidates: Cell::new(None),
        })
    }
    fn touched(offset: usize, length: usize) -> Range<usize> {
        offset / CACHE_LINE..(offset + length.max(1)).div_ceil(CACHE_LINE)
    }
    fn overlaps(range: Option<(usize, usize)>, offset: usize, length: usize) -> bool {
        range.is_some_and(|(start, end)| offset < end && start < offset + length)
    }
    /// A device DMA read.
    pub fn device_read(&self, offset: usize, bytes: &mut [u8]) {
        self.view.device_read(offset, bytes);
    }
    /// A device DMA write.
    pub fn device_write(&self, offset: usize, bytes: &[u8]) {
        let mut lines = self.lines.borrow_mut();
        for line in Self::touched(offset, bytes.len()) {
            if lines[line].cpu_dirty {
                violation!("the device wrote line {line:#x} while the CPU holds it dirty; a write-back would lose this");
            }
            lines[line].device_wrote = true;
        }
        self.view.device_write(offset, bytes);
    }
    fn own(&self, offset: usize, owned: bool) {
        let mut lines = self.lines.borrow_mut();
        let state = &mut lines[offset / CACHE_LINE];
        if owned {
            state.device_owns += 1;
        } else {
            state.device_owns -= 1;
        }
    }
}

/// What the driver holds. Rc lets a test keep looking at the same memory.
pub struct Dma(pub Rc<Memory>);

impl DmaMemory for Dma {
    fn device_address(&self) -> u64 {
        self.0.view.device_address()
    }
    fn len(&self) -> usize {
        self.0.view.len()
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        self.0.view.read(offset, bytes);
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        let mut lines = self.0.lines.borrow_mut();
        for line in Memory::touched(offset, bytes.len()) {
            if lines[line].device_owns != 0 {
                violation!("the CPU wrote line {line:#x}, which holds a TRB the device owns");
            }
            if lines[line].device_wrote {
                violation!("the CPU wrote line {line:#x} without invalidating what the device wrote there");
            }
            lines[line].cpu_dirty = true;
        }
        self.0.view.write(offset, bytes);
    }
    fn flush(&self, offset: usize, length: usize) {
        // Dropping a flush keeps whatever comes before the dropped range, so a short flush can be modelled too.
        if let Some((start, _)) = self.0.drop_flushes.get().filter(|&range| Memory::overlaps(Some(range), offset, length)) {
            if offset < start {
                self.0.view.flush(offset, start - offset);
            }
            return;
        }
        let mut lines = self.0.lines.borrow_mut();
        for line in Memory::touched(offset, length) {
            lines[line].cpu_dirty = false;
        }
        self.0.view.flush(offset, length);
    }
    fn invalidate(&self, offset: usize, length: usize) {
        if Memory::overlaps(self.0.drop_invalidates.get(), offset, length) {
            return;
        }
        let mut lines = self.0.lines.borrow_mut();
        for line in Memory::touched(offset, length) {
            if lines[line].cpu_dirty {
                violation!("the CPU invalidated line {line:#x} with writes it hadn't flushed");
            }
            lines[line].device_wrote = false;
        }
        self.0.view.invalidate(offset, length);
    }
}

#[derive(Clone, Copy, Debug)]
struct Config {
    kind: u32,
    packet: u32,
    enabled_events: u32,
}

/// A TRB the controller has fetched. From here it doesn't look at the memory again until it writes back. Linux's Update Transfer exists
/// because of this: a TRB handed over after the last fetch isn't seen until told. How much it fetches ahead, and when, isn't visible
/// from Linux, so this is the strictest reading that Linux's driver would still pass [inference].
#[derive(Clone, Copy, Debug)]
struct Cached {
    address: u64,
    trb: Trb,
    remaining: u32,
    moved: u32,
}

#[derive(Default)]
struct Endpoint {
    config: Option<Config>,
    has_resource: bool,
    active: bool,
    index: u32,
    next_fetch: u64,
    cached: VecDeque<Cached>,
    stalled: bool,
    /// An End Transfer without completion runs until here. Linux waits 1 ms.
    ending_until: u64,
    parameters: [u32; 3],
    depcmd: u32,
    not_ready_sent: bool,
}

/// How the fake misbehaves on request.
#[derive(Default)]
pub struct Faults {
    pub soft_reset_stuck: bool,
    pub halt_stuck: bool,
    pub run_stuck: bool,
    /// This endpoint command, on any endpoint, never clears CMDACT.
    pub stuck_command: Option<u32>,
    /// This command on this endpoint finishes with this status, once.
    pub failing_command: Option<(u8, u32, u32)>,
    pub bad_event_count: bool,
    /// The next completion on this endpoint reports a bus error, with no data moved. If true, the TRB isn't written back either. That
    /// the transfer carries on afterwards, and that a write-back can fail, come from how Linux handles the event [inference].
    pub bus_error: Option<(u8, bool)>,
}

/// What a token gets from the device.
#[derive(Debug, PartialEq, Eq)]
pub enum Token {
    Nak,
    Stall,
    /// Nothing answers: the device isn't on the bus at this address, or the endpoint isn't enabled.
    Silence,
    Ack,
    Data(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlStage {
    Data,
    Status,
}

pub struct Fake {
    memory: Rc<Memory>,
    pub now: u64,
    pub faults: Faults,
    /// Reading the core with its clocks off hangs the bus on a real SoC.
    pub clocks_on: bool,
    /// Without a PHY clock a soft reset never finishes [inference, from Linux treating the timeout as "PHY not ready"].
    pub phy_clock: bool,
    /// A running controller reports an event as it halts, which must be acknowledged before it can.
    pub event_on_halt: bool,
    snpsid: u32,
    speed: u32,
    gctl: u32,
    guctl1: u32,
    guctl2: u32,
    gusb3pipectl: u32,
    gusb2phycfg: u32,
    imod: u32,
    event_address: u64,
    event_size: u32,
    event_count: u32,
    event_position: u32,
    /// Events the buffer has no room for yet. The real core stalls rather than overwrite [inference].
    event_backlog: VecDeque<u32>,
    pub events_emitted: u64,
    pub event_wraps: u32,
    stale_events: u32,
    dcfg: u32,
    dctl: u32,
    devten: u32,
    dalepena: u32,
    soft_reset_reads: u32,
    halted: bool,
    running: bool,
    eps: Vec<Endpoint>,
    config_started: bool,
    /// DEPSTARTCFG(2) since the last bus reset, which Linux issues on the way to the configured state.
    data_config_started: bool,
    /// Whether the core had halted when a soft reset arrived, for a test that it was stopped properly first.
    pub halted_at_soft_reset: bool,
    next_index: u32,
    /// The address the controller answers to, which follows DCFG at the end of a SET_ADDRESS status stage.
    address: u32,
    pub on_bus: bool,
    pending_setup: Option<[u8; 8]>,
    /// A bus reset has happened and no SETUP has come since.
    reset_since_setup: bool,
    three_stage: bool,
    pub nak_count: u64,
    /// Every endpoint command, for tests of order.
    pub commands: Vec<(u8, u32)>,
}

pub const EP0_OUT: usize = 0;
pub const EP0_IN: usize = 1;
pub const BULK_OUT: usize = 2;
pub const BULK_IN: usize = 3;
pub const NOTIFY_IN: usize = 5;
const STATUS_SETUP_PENDING: u32 = 2;
const DEVICE_RESET_VALUE_DCFG: u32 = 4;
const EVENT_EPCMDCMPLT: u8 = 7;
const END_TRANSFER_US: u64 = 1000;

impl Fake {
    pub fn new(memory: Rc<Memory>) -> Fake {
        Fake {
            memory,
            now: 0,
            faults: Faults::default(),
            clocks_on: true,
            phy_clock: true,
            event_on_halt: false,
            snpsid: SNPSID_310A,
            speed: DSTS_HIGHSPEED,
            gctl: 3 << 12,
            guctl1: 0,
            guctl2: 0,
            gusb3pipectl: GUSB3PIPECTL_SUSPHY,
            gusb2phycfg: GUSB2PHYCFG_ENBLSLPM,
            imod: 0x10,
            event_address: 0,
            event_size: 0,
            event_count: 0,
            event_position: 0,
            event_backlog: VecDeque::new(),
            events_emitted: 0,
            event_wraps: 0,
            stale_events: 0,
            dcfg: DEVICE_RESET_VALUE_DCFG,
            dctl: 0,
            devten: 0,
            dalepena: 0,
            soft_reset_reads: 0,
            halted: true,
            running: false,
            eps: (0..16).map(|_| Endpoint::default()).collect(),
            config_started: false,
            data_config_started: false,
            halted_at_soft_reset: false,
            next_index: 1,
            address: 0,
            on_bus: false,
            pending_setup: None,
            reset_since_setup: false,
            three_stage: false,
            nak_count: 0,
            commands: Vec::new(),
        }
    }

    /// As a bootloader might leave it: running and connected, enumerated, with its own event buffer and stale events waiting. What ABL
    /// really leaves is the proposal's open question 3 [inference].
    pub fn left_running(&mut self) {
        self.running = true;
        self.halted = false;
        self.on_bus = true;
        self.event_on_halt = true;
        self.gctl = GCTL_PRTCAP_DEVICE;
        self.gusb2phycfg = GUSB2PHYCFG_SUSPHY | GUSB2PHYCFG_ENBLSLPM;
        self.gusb3pipectl = GUSB3PIPECTL_SUSPHY | GUSB3PIPECTL_UX_EXIT_PX;
        self.dctl = DCTL_RUN_STOP | 5 << 5;
        self.dcfg = 7 << DCFG_DEVADDR_SHIFT | DCFG_HIGHSPEED;
        self.address = 7;
        self.devten = 0x1fff;
        self.dalepena = 0xf;
        self.event_address = 0x8000_0000;
        self.event_size = 4096;
        self.event_count = 8;
        self.config_started = true;
        for ep in 0..2 {
            self.eps[ep].config =
                Some(Config { kind: TYPE_CONTROL, packet: 64, enabled_events: DEPCFG_XFER_COMPLETE | DEPCFG_XFER_NOT_READY });
            self.eps[ep].has_resource = true;
        }
    }

    pub fn read(&mut self, offset: u32) -> u32 {
        assert!(self.clocks_on, "{CONTROLLER} a read of {offset:#x} with the core's clocks off hangs the bus");
        self.now += 1;
        match offset {
            GCTL => self.gctl,
            GUCTL1 => self.guctl1,
            GUCTL2 => self.guctl2,
            GUSB3PIPECTL => self.gusb3pipectl,
            GSNPSID => self.snpsid,
            // 16 endpoints, 8 of them IN.
            GHWPARAMS3 => 16 << 12 | 8 << 18,
            GUSB2PHYCFG => self.gusb2phycfg,
            GEVNTADRLO => self.event_address as u32,
            GEVNTADRHI => (self.event_address >> 32) as u32,
            GEVNTSIZ => self.event_size,
            GEVNTCOUNT => {
                if self.faults.bad_event_count {
                    self.faults.bad_event_count = false;
                    return 0xfffc;
                }
                self.event_count
            }
            DCFG => self.dcfg,
            DCTL => {
                if self.dctl & DCTL_CSFTRST != 0 && !self.faults.soft_reset_stuck && self.phy_clock {
                    self.soft_reset_reads += 1;
                    if self.soft_reset_reads == 3 {
                        self.dctl &= !DCTL_CSFTRST;
                    }
                }
                self.dctl
            }
            DEVTEN => self.devten,
            DSTS => {
                self.settle_halt();
                self.speed | if self.halted { DSTS_DEVCTRLHLT } else { 0 }
            }
            DALEPENA => self.dalepena,
            DEV_IMOD => self.imod,
            _ => match Self::endpoint_register(offset) {
                Some((ep, 12)) => self.eps[ep].depcmd,
                _ => violation!("read of unknown register {offset:#x}"),
            },
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) {
        assert!(self.clocks_on, "{CONTROLLER} a write of {offset:#x} with the core's clocks off hangs the bus");
        match offset {
            GCTL => self.gctl = value,
            GUCTL1 => self.guctl1 = value,
            GUCTL2 => self.guctl2 = value,
            GUSB3PIPECTL => self.gusb3pipectl = value,
            GUSB2PHYCFG => self.gusb2phycfg = value,
            GEVNTADRLO => self.event_address = self.event_address & !0xffff_ffff | value as u64,
            GEVNTADRHI => self.event_address = self.event_address & 0xffff_ffff | (value as u64) << 32,
            GEVNTSIZ => {
                self.event_size = value & 0xffff;
                self.event_position = 0;
            }
            GEVNTCOUNT => self.acknowledge(value),
            DCFG => {
                self.dcfg = value;
                if value & DCFG_DEVADDR_MASK == 0 {
                    self.address = 0;
                }
            }
            DCTL => self.write_dctl(value),
            DEVTEN => self.devten = value,
            DALEPENA => self.dalepena = value,
            DEV_IMOD => self.imod = value,
            _ => match Self::endpoint_register(offset) {
                Some((ep, 12)) => self.command(ep, value),
                Some((ep, register @ (0 | 4 | 8))) => {
                    self.eps[ep].parameters[match register {
                        8 => 0,
                        4 => 1,
                        _ => 2,
                    }] = value
                }
                _ => violation!("write of {value:#x} to unknown register {offset:#x}"),
            },
        }
    }

    fn endpoint_register(offset: u32) -> Option<(usize, u32)> {
        (0xc800..0xc900).contains(&offset).then(|| (((offset - 0xc800) / 0x10) as usize, (offset - 0xc800) % 0x10))
    }

    fn settle_halt(&mut self) {
        if !self.running && !self.halted && self.event_count == 0 && !self.faults.halt_stuck {
            self.halted = true;
        }
    }

    fn write_dctl(&mut self, value: u32) {
        if value & DCTL_ULSTCHNGREQ_MASK != 0 {
            violation!("a read-modify-write of DCTL carried a link state request along");
        }
        if value & DCTL_CSFTRST != 0 {
            self.soft_reset(value);
            return;
        }
        let was_running = self.running;
        let run = value & DCTL_RUN_STOP != 0;
        self.dctl = value;
        if run && !was_running {
            if self.gusb2phycfg & (GUSB2PHYCFG_SUSPHY | GUSB2PHYCFG_ENBLSLPM) != 0 {
                violation!("Run/Stop set with the USB 2 PHY allowed to suspend, against this SoC's device tree quirks");
            }
            if self.gctl & GCTL_PRTCAP_MASK != GCTL_PRTCAP_DEVICE {
                violation!("Run/Stop set without device mode in GCTL");
            }
            if self.event_size == 0 {
                violation!("Run/Stop set with no event buffer");
            }
            if self.eps[EP0_OUT].cached.is_empty() {
                violation!("Run/Stop set with no SETUP TRB armed");
            }
            if !self.faults.run_stuck {
                self.running = true;
                self.halted = false;
            }
        } else if !run && was_running {
            self.running = false;
            self.on_bus = false;
            if self.event_on_halt {
                self.event_on_halt = false;
                self.emit_device(DEVICE_DISCONNECT, 0);
            }
        }
    }

    /// DCTL.CSFTRST resets the device side and leaves GCTL and the PHY's configuration, which Linux doesn't reprogram after it.
    fn soft_reset(&mut self, value: u32) {
        self.settle_halt();
        self.halted_at_soft_reset = self.halted;
        self.running = false;
        self.halted = true;
        self.on_bus = false;
        self.dctl = value & !DCTL_RUN_STOP;
        self.soft_reset_reads = 0;
        self.dcfg = DEVICE_RESET_VALUE_DCFG;
        self.devten = 0;
        self.dalepena = 0;
        self.event_address = 0;
        self.event_size = 0;
        self.event_count = 0;
        self.event_position = 0;
        self.event_backlog.clear();
        self.config_started = false;
        self.address = 0;
        self.pending_setup = None;
        for ep in 0..self.eps.len() {
            self.drop_cached(ep);
            self.eps[ep] = Endpoint::default();
        }
    }

    fn drop_cached(&mut self, ep: usize) {
        while let Some(cached) = self.eps[ep].cached.pop_front() {
            self.memory.own(self.offset(cached.address), false);
        }
    }

    fn acknowledge(&mut self, value: u32) {
        let bytes = value & GEVNTCOUNT_MASK;
        if bytes > self.event_count {
            violation!("acknowledged {bytes} event bytes when {} are pending", self.event_count);
        }
        self.event_count -= bytes;
        while let Some(&word) = self.event_backlog.front() {
            if self.event_count + 4 > self.event_size {
                break;
            }
            self.event_backlog.pop_front();
            self.deliver_event(word);
        }
    }

    fn offset(&self, address: u64) -> usize {
        if address < DMA_BASE || address >= DMA_BASE + self.memory.view.len() as u64 {
            violation!("DMA to {address:#x}, outside the driver's memory");
        }
        (address - DMA_BASE) as usize
    }

    fn emit(&mut self, word: u32) {
        self.events_emitted += 1;
        if self.event_size == 0 || self.event_address < DMA_BASE {
            // A buffer that isn't this driver's: what the bootloader left.
            self.stale_events += 1;
            self.event_count += 4;
            return;
        }
        if self.event_count + 4 > self.event_size {
            self.event_backlog.push_back(word);
        } else {
            self.deliver_event(word);
        }
    }

    fn deliver_event(&mut self, word: u32) {
        let at = self.offset(self.event_address + self.event_position as u64);
        self.memory.device_write(at, &word.to_le_bytes());
        self.event_position = (self.event_position + 4) % self.event_size;
        if self.event_position == 0 {
            self.event_wraps += 1;
        }
        self.event_count += 4;
    }

    fn emit_device(&mut self, kind: u8, info: u32) {
        let enable = match kind {
            DEVICE_DISCONNECT => DEVTEN_DISCONN,
            DEVICE_RESET => DEVTEN_USBRST,
            DEVICE_CONNECT_DONE => DEVTEN_CONNECTDONE,
            DEVICE_WAKEUP => DEVTEN_WKUP,
            DEVICE_SUSPEND => DEVTEN_U3L2L1SUSP,
            DEVICE_OVERFLOW => DEVTEN_EVNTOVERFLOW,
            _ => 0,
        };
        if self.devten & enable != 0 {
            self.emit(EVENT_DEVICE | (kind as u32) << 8 | info << 16);
        }
    }

    fn emit_endpoint(&mut self, ep: usize, kind: u8, status: u32) {
        let enable = match kind {
            EVENT_XFERCOMPLETE => DEPCFG_XFER_COMPLETE,
            EVENT_XFERINPROGRESS => DEPCFG_XFER_IN_PROGRESS,
            EVENT_XFERNOTREADY => DEPCFG_XFER_NOT_READY,
            _ => u32::MAX,
        };
        if self.eps[ep].config.is_some_and(|config| config.enabled_events & enable != 0) {
            self.emit((ep as u32) << 1 | (kind as u32) << 6 | status << 12);
        }
    }

    fn read_trb(&self, address: u64) -> Trb {
        if address % 16 != 0 {
            violation!("a TRB at {address:#x} isn't aligned");
        }
        let mut bytes = [0; 16];
        self.memory.device_read(self.offset(address), &mut bytes);
        Trb::from_bytes(bytes)
    }

    /// Walks forward from where the last walk stopped, as far as it finds TRBs it owns.
    fn fetch(&mut self, ep: usize) {
        for _ in 0..1024 {
            let address = self.eps[ep].next_fetch;
            // A full ring brings the walk back to a TRB it holds. A real TRB cache is smaller than the ring and stops well short
            // of that [inference].
            if self.eps[ep].cached.iter().any(|cached| cached.address == address) {
                return;
            }
            let trb = self.read_trb(address);
            if !trb.owned_by_device() {
                return;
            }
            if trb.control & TYPE_MASK == LINK {
                self.eps[ep].next_fetch = trb.pointer;
                continue;
            }
            self.memory.own(self.offset(address), true);
            self.eps[ep].cached.push_back(Cached { address, trb, remaining: trb.size & trb::SIZE_MASK, moved: 0 });
            self.eps[ep].next_fetch = address + 16;
            if trb.control & LST != 0 {
                return;
            }
        }
        violation!("endpoint {ep}'s ring has no TRB the device doesn't own: a loop of link TRBs");
    }

    fn command(&mut self, ep: usize, value: u32) {
        let command = value & DEPCMD_CMD_MASK;
        let parameter = value >> DEPCMD_PARAM_SHIFT;
        self.commands.push((ep as u8, command));
        if self.now < self.eps[ep].ending_until {
            violation!("command {command} to endpoint {ep} before its End Transfer finished");
        }
        if value & DEPCMD_CMDACT == 0 && command != DEPCMD_UPDATETRANSFER {
            violation!("command {command} without CMDACT never runs");
        }
        if let Some((failing_ep, failing, status)) = self.faults.failing_command {
            if failing_ep as usize == ep && failing == command {
                self.faults.failing_command = None;
                self.eps[ep].depcmd = status << DEPCMD_STATUS_SHIFT;
                return;
            }
        }
        if self.faults.stuck_command == Some(command) {
            self.eps[ep].depcmd = DEPCMD_CMDACT;
            return;
        }
        let mut result = 0;
        match command {
            DEPCMD_DEPSTARTCFG => {
                if ep != 0 || (parameter != 0 && parameter != 2) {
                    violation!("DEPSTARTCFG on endpoint {ep} with index {parameter}");
                }
                self.config_started = true;
                self.data_config_started = parameter == 2;
                for other in if parameter == 0 { 0..16 } else { 2..16 } {
                    self.eps[other].has_resource = false;
                }
            }
            DEPCMD_SETEPCONFIG => self.endpoint_config(ep),
            DEPCMD_SETTRANSFRESOURCE => {
                if self.eps[ep].config.is_none() || self.eps[ep].parameters[0] != 1 {
                    violation!("DEPXFERCFG on endpoint {ep} before DEPCFG, or for other than one resource");
                }
                // Linux takes care to allocate once between DEPSTARTCFGs; doing it twice would run the pool out [inference].
                if self.eps[ep].has_resource {
                    violation!("DEPXFERCFG on endpoint {ep} twice without a DEPSTARTCFG between");
                }
                self.eps[ep].has_resource = true;
            }
            DEPCMD_SETSTALL => self.eps[ep].stalled = true,
            DEPCMD_CLEARSTALL => {
                if ep <= 1 {
                    violation!("Clear Stall on a control endpoint: the controller does that itself on SETUP");
                }
                self.eps[ep].stalled = false;
            }
            DEPCMD_STARTTRANSFER => result = self.start_transfer(ep),
            DEPCMD_UPDATETRANSFER => {
                if !self.eps[ep].active || self.eps[ep].index != parameter {
                    violation!("Update Transfer on endpoint {ep} with index {parameter}, expected {}", self.eps[ep].index);
                }
                self.fetch(ep);
                return;
            }
            DEPCMD_ENDTRANSFER => self.end_transfer(ep, value, parameter),
            _ => violation!("unknown endpoint command {command}"),
        }
        self.eps[ep].depcmd = result;
        self.deliver_setup();
    }

    fn endpoint_config(&mut self, ep: usize) {
        let [parameter0, parameter1, _] = self.eps[ep].parameters;
        if !self.config_started {
            violation!("DEPCFG on endpoint {ep} before DEPSTARTCFG");
        }
        if ep > 1 && !self.data_config_started {
            violation!("DEPCFG on endpoint {ep} without the DEPSTARTCFG(2) of a SET_CONFIGURATION since the last reset");
        }
        let action = parameter0 & (3 << 30);
        if action == DEPCFG_ACTION_MODIFY && self.eps[ep].config.is_none() {
            violation!("DEPCFG(modify) on endpoint {ep}, which was never configured");
        }
        if action == DEPCFG_ACTION_INIT && self.eps[ep].stalled {
            violation!("re-enabling endpoint {ep} while it's stalled");
        }
        if action == DEPCFG_ACTION_INIT && ep > 1 && self.eps[ep].active {
            violation!("DEPCFG(init) on endpoint {ep} with its transfer running");
        }
        if parameter1 >> 25 & 0x1f != ep as u32 {
            violation!("DEPCFG on endpoint {ep} says it's endpoint {}", parameter1 >> 25 & 0x1f);
        }
        if ep & 1 == 1 && ep > 1 && parameter0 >> 17 & 0x1f != ep as u32 >> 1 {
            violation!("IN endpoint {ep} given TX FIFO {}", parameter0 >> 17 & 0x1f);
        }
        let config = Config { kind: parameter0 >> 1 & 3, packet: parameter0 >> 3 & 0x7ff, enabled_events: parameter1 };
        self.eps[ep].config = Some(config);
    }

    fn start_transfer(&mut self, ep: usize) -> u32 {
        let [high, low, _] = self.eps[ep].parameters;
        let endpoint = &self.eps[ep];
        // Linux always does these in this order; that the core would refuse otherwise is [inference].
        if endpoint.config.is_none() || !endpoint.has_resource || self.dalepena & 1 << ep == 0 {
            violation!("Start Transfer on endpoint {ep}, which isn't configured, resourced and enabled");
        }
        if endpoint.active {
            violation!("Start Transfer on endpoint {ep} with a transfer running");
        }
        let index = self.next_index % 127 + 1;
        self.next_index += 1;
        let endpoint = &mut self.eps[ep];
        endpoint.active = true;
        endpoint.index = index;
        endpoint.next_fetch = (high as u64) << 32 | low as u64;
        endpoint.not_ready_sent = false;
        self.fetch(ep);
        index << DEPCMD_PARAM_SHIFT
    }

    fn end_transfer(&mut self, ep: usize, value: u32, parameter: u32) {
        if !self.eps[ep].active || self.eps[ep].index != parameter {
            violation!(
                "End Transfer on endpoint {ep} with index {parameter}; active {} index {}",
                self.eps[ep].active,
                self.eps[ep].index
            );
        }
        // "the controller will not process the End Transfer command of any endpoint" while a SETUP waits for a TRB.
        if self.pending_setup.is_some() && !self.setup_trb_armed() {
            violation!("End Transfer on endpoint {ep} while a SETUP has nowhere to land");
        }
        // With ForceRM the TRBs stay as they were, HWO and all.
        self.drop_cached(ep);
        self.eps[ep].active = false;
        self.eps[ep].index = 0;
        if value & DEPCMD_CMDIOC != 0 {
            self.emit_endpoint(ep, EVENT_EPCMDCMPLT, 0);
        } else {
            self.eps[ep].ending_until = self.now + END_TRANSFER_US;
        }
    }

    fn setup_trb_armed(&self) -> bool {
        self.eps[EP0_OUT].cached.front().is_some_and(|cached| cached.trb.control & TYPE_MASK == trb::CONTROL_SETUP)
    }

    /// Writes back the front TRB of an endpoint and reports it. The transfer goes on unless the TRB said to stop.
    fn finish_trb(&mut self, ep: usize, short: bool, setup_pending: bool) {
        let cached = self.eps[ep].cached.pop_front().unwrap();
        let at = self.offset(cached.address);
        self.memory.own(at, false);
        let error = self.faults.bus_error.filter(|&(error_ep, _)| error_ep as usize == ep);
        let mut size = cached.remaining;
        if setup_pending {
            size |= STATUS_SETUP_PENDING << trb::STATUS_SHIFT;
        }
        if !error.is_some_and(|(_, leave_hwo)| leave_hwo) {
            self.memory.device_write(at + 8, &size.to_le_bytes());
            self.memory.device_write(at + 12, &(cached.trb.control & !HWO).to_le_bytes());
        }
        let is_out = ep & 1 == 0;
        let ends_on_short = short && is_out && cached.trb.control & CSP == 0;
        let last = cached.trb.control & LST != 0 || ends_on_short;
        let mut status = 0;
        if cached.trb.control & IOC != 0 {
            status |= STATUS_IOC as u32;
        }
        if short {
            status |= STATUS_SHORT as u32;
        }
        if error.is_some() {
            status |= STATUS_BUSERR as u32;
            self.faults.bus_error = None;
        }
        if last {
            self.eps[ep].active = false;
            self.eps[ep].index = 0;
            self.drop_cached(ep);
            self.emit_endpoint(ep, EVENT_XFERCOMPLETE, status);
        } else if cached.trb.control & IOC != 0 {
            self.emit_endpoint(ep, EVENT_XFERINPROGRESS, status);
        }
    }

    pub fn attach(&mut self) {
        self.on_bus = true;
        self.bus_reset();
    }

    /// A host resetting the bus: the event, then the speed it settled on.
    pub fn bus_reset(&mut self) {
        self.on_bus = true;
        self.pending_setup = None;
        self.reset_since_setup = true;
        self.data_config_started = false;
        self.emit_device(DEVICE_RESET, 0);
        self.emit_device(DEVICE_CONNECT_DONE, 0);
    }

    pub fn disconnect(&mut self) {
        self.on_bus = false;
        self.pending_setup = None;
        self.emit_device(DEVICE_DISCONNECT, 0);
    }

    /// The bus going idle, as both a host suspending and, without VBUS sensing, an unplug look.
    pub fn suspend(&mut self) {
        self.emit_device(DEVICE_SUSPEND, LINK_U3);
    }

    pub fn resume(&mut self) {
        self.emit_device(DEVICE_WAKEUP, 0);
    }

    /// An event for a TRB that an End Transfer got to first: already in the buffer as the driver reads on.
    pub fn stale_completion(&mut self, ep: usize) {
        self.emit_endpoint(ep, EVENT_XFERINPROGRESS, STATUS_IOC as u32);
    }

    /// The same on a control endpoint, for a TRB that a stall and restart has since replaced.
    pub fn late_control_completion(&mut self, ep: usize) {
        self.emit_endpoint(ep, EVENT_XFERCOMPLETE, STATUS_IOC as u32);
    }

    /// A link state other than U3 in a suspend event, such as early suspend.
    pub fn emit_suspend_state(&mut self, state: u32) {
        self.emit_device(DEVICE_SUSPEND, state);
    }

    pub fn overflow(&mut self) {
        self.emit_device(DEVICE_OVERFLOW, 0);
    }

    /// The speed the next connect-done reports: a hub or cable that can't do high speed.
    pub fn set_full_speed(&mut self) {
        self.speed = 1;
    }

    fn answers(&self, address: u32) -> bool {
        self.on_bus && self.running && self.address == address
    }

    /// A host's SETUP. Stalls end here. If a data stage was armed for the old request, it finishes unsent with SETUP_PENDING, and the
    /// controller asks for a status stage, per the note in Linux's `__dwc3_gadget_ep0_queue`.
    pub fn setup(&mut self, address: u32, bytes: [u8; 8]) -> Token {
        if !self.answers(address) {
            return Token::Silence;
        }
        // "From SNPS databook section 8.1.2, the EP0 should be in setup phase", per Linux's reset handler.
        if std::mem::take(&mut self.reset_since_setup) && !self.setup_trb_armed() {
            violation!("a SETUP after a USB reset, with EP0 not back in its setup phase");
        }
        let was_data = [EP0_IN, EP0_OUT]
            .into_iter()
            .find(|&ep| self.eps[ep].cached.front().is_some_and(|cached| cached.trb.control & TYPE_MASK == trb::CONTROL_DATA));
        let status_ep = match was_data {
            Some(ep) => {
                while !self.eps[ep].cached.is_empty() {
                    self.finish_trb(ep, false, true);
                }
                Some(if ep == EP0_IN { EP0_OUT } else { EP0_IN })
            }
            // Nothing armed at all: the old transfer was waiting for a status stage that will now never come. [inference]
            None if !self.setup_trb_armed() && self.eps[EP0_IN].cached.is_empty() && self.eps[EP0_OUT].cached.is_empty() => {
                Some(if self.three_stage { EP0_OUT } else { EP0_IN })
            }
            None => None,
        };
        if let Some(ep) = status_ep {
            self.eps[ep].not_ready_sent = true;
            self.emit_endpoint(ep, EVENT_XFERNOTREADY, STATUS_CONTROL_STATUS as u32);
        }
        self.pending_setup = Some(bytes);
        self.deliver_setup();
        Token::Ack
    }

    pub fn setup_delivered(&self) -> bool {
        self.pending_setup.is_none()
    }

    fn deliver_setup(&mut self) {
        let Some(bytes) = self.pending_setup else { return };
        // A status TRB started with a SETUP waiting finishes at once with nothing moved, per the same note in Linux.
        for ep in [EP0_OUT, EP0_IN] {
            let front = self.eps[ep].cached.front().map(|cached| cached.trb.control & TYPE_MASK);
            if matches!(front, Some(trb::CONTROL_STATUS2 | trb::CONTROL_STATUS3)) {
                self.finish_trb(ep, false, true);
            }
        }
        if !self.setup_trb_armed() {
            return;
        }
        if self.eps[EP0_OUT].config.is_some_and(|config| config.packet != 64) {
            violation!(
                "a SETUP at high speed with EP0 still at {} bytes: connect-done must set it",
                self.eps[EP0_OUT].config.unwrap().packet
            );
        }
        self.pending_setup = None;
        let cached = self.eps[EP0_OUT].cached[0];
        if cached.remaining != 8 {
            violation!("a SETUP TRB of {} bytes", cached.remaining);
        }
        self.memory.device_write(self.offset(cached.trb.pointer), &bytes);
        self.eps[EP0_OUT].cached[0].remaining = 0;
        self.eps[EP0_OUT].stalled = false;
        self.eps[EP0_IN].stalled = false;
        self.eps[EP0_OUT].not_ready_sent = false;
        self.eps[EP0_IN].not_ready_sent = false;
        self.three_stage = u16::from_le_bytes([bytes[6], bytes[7]]) != 0;
        self.finish_trb(EP0_OUT, false, false);
    }

    /// A host's IN or OUT token on the control pipe, in the stage it thinks it's in. OUT status has no data; this doesn't do OUT data.
    pub fn control_token(&mut self, address: u32, ep: usize, stage: ControlStage) -> Token {
        if !self.answers(address) {
            return Token::Silence;
        }
        if self.eps[EP0_OUT].stalled || self.eps[EP0_IN].stalled {
            return Token::Stall;
        }
        let want_type = match stage {
            ControlStage::Data => trb::CONTROL_DATA,
            ControlStage::Status => {
                if self.three_stage {
                    trb::CONTROL_STATUS3
                } else {
                    trb::CONTROL_STATUS2
                }
            }
        };
        let Some(cached) = self.eps[ep].cached.front().copied() else {
            self.not_ready(ep, stage);
            return Token::Nak;
        };
        if cached.trb.control & TYPE_MASK != want_type {
            if cached.trb.control & TYPE_MASK == trb::CONTROL_SETUP {
                // The host is ahead of the driver, or the driver went back to SETUP without a stall.
                self.not_ready(ep, stage);
                return Token::Nak;
            }
            violation!("{stage:?} token on EP{ep} found a TRB of type {:#x}", cached.trb.control & TYPE_MASK);
        }
        match stage {
            ControlStage::Status => {
                if cached.remaining != 0 {
                    violation!("a status TRB of {} bytes", cached.remaining);
                }
                self.finish_trb(ep, false, false);
                // SET_ADDRESS takes effect once its status stage is done.
                self.address = (self.dcfg & DCFG_DEVADDR_MASK) >> DCFG_DEVADDR_SHIFT;
                Token::Ack
            }
            ControlStage::Data => Token::Data(self.send_packet(ep, 64)),
        }
    }

    /// Once for each stage, however often the host retries [inference, from Linux's "the IRQ we were waiting for is long gone"].
    fn not_ready(&mut self, ep: usize, stage: ControlStage) {
        if !self.eps[ep].not_ready_sent {
            self.eps[ep].not_ready_sent = true;
            let status = match stage {
                ControlStage::Data => STATUS_CONTROL_DATA,
                ControlStage::Status => STATUS_CONTROL_STATUS,
            };
            self.emit_endpoint(ep, EVENT_XFERNOTREADY, status as u32);
        }
    }

    /// One packet from the front TRB, by DMA from what the device can see. A TRB that runs out finishes on its own.
    fn send_packet(&mut self, ep: usize, packet: u32) -> Vec<u8> {
        let cached = self.eps[ep].cached[0];
        let length = cached.remaining.min(packet) as usize;
        let mut bytes = vec![0; length];
        let error = self.faults.bus_error.is_some_and(|(error_ep, _)| error_ep as usize == ep);
        if !error {
            self.memory.device_read(self.offset(cached.trb.pointer + cached.moved as u64), &mut bytes);
        }
        self.eps[ep].cached[0].remaining -= length as u32;
        self.eps[ep].cached[0].moved += length as u32;
        if self.eps[ep].cached[0].remaining == 0 {
            self.finish_trb(ep, false, false);
        }
        bytes
    }

    /// A host's IN token on a bulk or interrupt endpoint.
    pub fn in_token(&mut self, address: u32, ep: usize) -> Token {
        if !self.answers(address) || self.dalepena & 1 << ep == 0 {
            return Token::Silence;
        }
        if self.eps[ep].stalled {
            return Token::Stall;
        }
        if self.eps[ep].cached.is_empty() {
            self.nak_count += 1;
            return Token::Nak;
        }
        let packet = self.eps[ep].config.unwrap().packet;
        Token::Data(self.send_packet(ep, packet))
    }

    /// A host's OUT packet on a bulk endpoint.
    pub fn out_token(&mut self, address: u32, ep: usize, bytes: &[u8]) -> Token {
        if !self.answers(address) || self.dalepena & 1 << ep == 0 {
            return Token::Silence;
        }
        if self.eps[ep].stalled {
            return Token::Stall;
        }
        let Some(cached) = self.eps[ep].cached.front().copied() else {
            self.nak_count += 1;
            return Token::Nak;
        };
        let packet = self.eps[ep].config.unwrap().packet;
        if bytes.len() > packet as usize {
            violation!("a test sent a {} byte packet to an endpoint of {packet}", bytes.len());
        }
        // "this controller can't handle non-wMaxPacketSize aligned transfers on the OUT direction"
        if (cached.trb.size & trb::SIZE_MASK) % packet != 0 {
            violation!("an OUT TRB of {} bytes isn't a whole number of {packet}-byte packets", cached.trb.size & trb::SIZE_MASK);
        }
        if bytes.len() as u32 > cached.remaining {
            violation!("a packet of {} bytes overruns an OUT TRB with {} left", bytes.len(), cached.remaining);
        }
        let error = self.faults.bus_error.is_some_and(|(error_ep, _)| error_ep as usize == ep);
        if !error && !bytes.is_empty() {
            self.memory.device_write(self.offset(cached.trb.pointer + cached.moved as u64), bytes);
        }
        self.eps[ep].cached[0].remaining -= bytes.len() as u32;
        self.eps[ep].cached[0].moved += bytes.len() as u32;
        let short = (bytes.len() as u32) < packet;
        if short || self.eps[ep].cached[0].remaining == 0 {
            self.finish_trb(ep, short, false);
        }
        Token::Ack
    }

    pub fn is_stalled(&self, ep: usize) -> bool {
        self.eps[ep].stalled
    }
    pub fn endpoint_enabled(&self, ep: usize) -> bool {
        self.dalepena & 1 << ep != 0
    }
    pub fn endpoint_active(&self, ep: usize) -> bool {
        self.eps[ep].active
    }
    pub fn endpoint_index(&self, ep: usize) -> u32 {
        self.eps[ep].index
    }
    pub fn endpoint_packet(&self, ep: usize) -> Option<u32> {
        self.eps[ep].config.map(|config| config.packet)
    }
    pub fn endpoint_kind(&self, ep: usize) -> Option<u32> {
        self.eps[ep].config.map(|config| config.kind)
    }
    pub fn event_buffer(&self) -> (u64, u32) {
        (self.event_address, self.event_size)
    }
    pub fn pending_events(&self) -> u32 {
        self.event_count
    }
    pub fn snpsid(&mut self, value: u32) {
        self.snpsid = value;
    }
    pub fn phy_config(&self) -> u32 {
        self.gusb2phycfg
    }
    pub fn pipe_config(&self) -> u32 {
        self.gusb3pipectl
    }
    pub fn user_control(&self) -> (u32, u32) {
        (self.guctl1, self.guctl2)
    }
    pub fn device_mode(&self) -> bool {
        self.gctl & GCTL_PRTCAP_MASK == GCTL_PRTCAP_DEVICE
    }
    pub fn is_halted(&mut self) -> bool {
        self.settle_halt();
        self.halted
    }
    pub fn running(&self) -> bool {
        self.running
    }
}

/// The driver's view of the fake's registers.
#[derive(Clone)]
pub struct FakeBus(pub Rc<RefCell<Fake>>);

impl Bus for FakeBus {
    fn read(&mut self, offset: u32) -> u32 {
        self.0.borrow_mut().read(offset)
    }
    fn write(&mut self, offset: u32, value: u32) {
        self.0.borrow_mut().write(offset, value);
    }
    fn now_us(&mut self) -> u64 {
        self.0.borrow().now
    }
    fn delay_us(&mut self, us: u32) {
        self.0.borrow_mut().now += us as u64;
    }
}
