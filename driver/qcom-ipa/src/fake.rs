//! A fake IPA and GSI for host tests: just enough of the register behaviour
//! that this driver's sequence depends on.
//!
//! It is not a model of the hardware. It answers the registers a real SDM845
//! would answer with plausible values (a flavour with the endpoints this phone
//! has, GSI enabled, channel and event counts) and it performs command
//! completion the way the hardware signals it: writing CH_CMD or EV_CH_CMD moves
//! the object's state and raises the GSI status bit the driver polls. Anything
//! the driver writes that the fake does not model reads back as written, so a
//! test can check the exact values.

use alloc::collections::BTreeMap;

use crate::hw::{Mem, Regs};
use crate::ipa::{self, Flavor};
use crate::reg::{gsi as gr, ipa as ir};

/// Registers of one window, with the state the driver reads back.
#[derive(Clone, Debug, Default)]
pub struct Registers {
    values: BTreeMap<u32, u32>,
}

impl Registers {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, offset: u32, value: u32) {
        self.values.insert(offset, value);
    }

    pub fn get(&self, offset: u32) -> u32 {
        self.values.get(&offset).copied().unwrap_or(0)
    }
}

impl Regs for Registers {
    fn read(&mut self, offset: u32) -> u32 {
        self.get(offset)
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.set(offset, value)
    }
}

/// The IPA register window with the values the hardware would report.
pub struct Ipa {
    pub regs: Registers,
}

impl Ipa {
    /// `mem_offset` is the shared-memory base the fake hardware reports; the
    /// reported size is the whole local memory window after it.
    pub fn new() -> Self {
        Self::with_mem_offset(0)
    }

    /// A fake whose shared-memory base is not zero, for the layout check.
    pub fn with_mem_offset(mem_offset: u32) -> Self {
        let mut regs = Registers::new();
        // Endpoints 2 and 5 are consumers (TX), 8..16 producers (RX), which
        // covers Linux's data for this SoC.
        let flavor = ir::FLAVOR_0.encode(ir::flavor_0::MAX_PIPES, 12)
            | ir::FLAVOR_0.encode(ir::flavor_0::MAX_CONS_PIPES, 8)
            | ir::FLAVOR_0.encode(ir::flavor_0::MAX_PROD_PIPES, 8)
            | ir::FLAVOR_0.encode(ir::flavor_0::PROD_LOWEST, 8);
        regs.set(ir::FLAVOR_0.offset, flavor);
        let shared = ir::SHARED_MEM_SIZE.encode(ir::shared_mem_size::MEM_BADDR, (mem_offset / 8) as u32)
            | ir::SHARED_MEM_SIZE.encode(ir::shared_mem_size::MEM_SIZE, (ipa::LOCAL_MEM_SIZE / 8) as u32);
        regs.set(ir::SHARED_MEM_SIZE.offset, shared);
        Self { regs }
    }

    pub fn flavor(&self) -> Flavor {
        Flavor::from_value(self.regs.get(ir::FLAVOR_0.offset))
    }

    /// Pretend the hardware reports a shared-memory area that would not fit this
    /// SoC's layout.
    pub fn set_mem_offset(&mut self, mem_offset: u32) {
        let shared = ir::SHARED_MEM_SIZE.encode(ir::shared_mem_size::MEM_BADDR, (mem_offset / 8) as u32)
            | ir::SHARED_MEM_SIZE.encode(ir::shared_mem_size::MEM_SIZE, (ipa::LOCAL_MEM_SIZE / 8) as u32);
        self.regs.set(ir::SHARED_MEM_SIZE.offset, shared);
    }
}

impl Regs for Ipa {
    fn read(&mut self, offset: u32) -> u32 {
        self.regs.read(offset)
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.regs.write(offset, value)
    }
}

/// The GSI register window, including channel and event ring states and the
/// interrupt status bits that command completion uses.
pub struct Gsi {
    pub regs: Registers,
    pub channels: [u32; 32],
    pub events: [u32; 32],
    /// Each channel's event ring id, as the driver programmed it.
    pub erindex: [u32; 32],
    /// The hardware's "next unfilled event" address per event ring, the value
    /// EV_CH_E_CNTXT_4 reports.
    pub evt_next: [u64; 32],
    pub ch_irq: u32,
    pub ev_irq: u32,
    /// Report every channel stop as still in progress, for the retry path.
    pub stuck_stop: bool,
}

/// The AP command TX channel's GSI channel id, the one the fake completes on its own.
pub const COMMAND_CHANNEL: u32 = 4;

/// Channel states (`gsi.h` L75-84).
pub const CH_NOT_ALLOCATED: u32 = 0x0;
pub const CH_ALLOCATED: u32 = 0x1;
pub const CH_STARTED: u32 = 0x2;
pub const CH_STOPPED: u32 = 0x3;
pub const CH_STOP_IN_PROC: u32 = 0x4;
pub const EV_NOT_ALLOCATED: u32 = 0x0;
pub const EV_ALLOCATED: u32 = 0x1;

impl Gsi {
    pub fn new() -> Self {
        let mut regs = Registers::new();
        regs.set(gr::GSI_STATUS.offset, gr::GSI_STATUS.bit(gr::gsi_status::ENABLED));
        let param = gr::HW_PARAM_2.encode(gr::hw_param_2::NUM_CH_PER_EE, 20)
            | gr::HW_PARAM_2.encode(gr::hw_param_2::NUM_EV_PER_EE, 12);
        regs.set(gr::HW_PARAM_2.offset, param);
        Self {
            regs,
            channels: [CH_NOT_ALLOCATED; 32],
            events: [EV_NOT_ALLOCATED; 32],
            erindex: [0; 32],
            evt_next: [0; 32],
            ch_irq: 0,
            ev_irq: 0,
            stuck_stop: false,
        }
    }

    pub fn channel_state(&self, id: u32) -> u32 {
        self.channels[id as usize]
    }

    pub fn event_state(&self, id: u32) -> u32 {
        self.events[id as usize]
    }

    /// Complete a command by hand, for a test of a timeout or of a bad state.
    pub fn set_channel_state(&mut self, id: u32, state: u32) {
        self.channels[id as usize] = state;
    }

    /// Move an event ring's hardware index, as a completed transfer would.
    pub fn set_event_index(&mut self, evt_ring_id: u32, next: u64) {
        self.evt_next[evt_ring_id as usize] = next;
    }

    pub fn event_index(&self, evt_ring_id: u32) -> u64 {
        self.evt_next[evt_ring_id as usize]
    }
}

impl Default for Gsi {
    fn default() -> Self {
        Self::new()
    }
}

impl Regs for Gsi {
    fn read(&mut self, offset: u32) -> u32 {
        // The state and index fields live outside the plain register file: the
        // hardware reflects its object state there.
        if let Some(id) = instance(&gr::CH_C_CNTXT_0, offset) {
            let value = self.regs.get(offset);
            return (value & !gr::CH_C_CNTXT_0.fmask_of(gr::ch_c_cntxt_0::CHSTATE))
                | gr::CH_C_CNTXT_0.encode(gr::ch_c_cntxt_0::CHSTATE, self.channels[id as usize]);
        }
        if let Some(id) = instance(&gr::EV_CH_E_CNTXT_0, offset) {
            let value = self.regs.get(offset);
            return (value & !gr::EV_CH_E_CNTXT_0.fmask_of(gr::ev_ch_e_cntxt_0::EV_CHSTATE))
                | gr::EV_CH_E_CNTXT_0.encode(gr::ev_ch_e_cntxt_0::EV_CHSTATE, self.events[id as usize]);
        }
        if let Some(id) = instance(&gr::EV_CH_E_CNTXT_4, offset) {
            return self.evt_next[id as usize] as u32;
        }
        match offset {
            o if o == gr::CNTXT_SRC_CH_IRQ.offset => self.ch_irq,
            o if o == gr::CNTXT_SRC_EV_CH_IRQ.offset => self.ev_irq,
            _ => self.regs.get(offset),
        }
    }

    fn write(&mut self, offset: u32, value: u32) {
        match offset {
            o if o == gr::CH_CMD.offset => {
                let id = gr::CH_CMD.decode(gr::ch_cmd::CH_CHID, value) as usize;
                let opcode = gr::CH_CMD.decode(gr::ch_cmd::CH_OPCODE, value);
                let state = match opcode {
                    0x0 => CH_ALLOCATED,
                    0x1 => CH_STARTED,
                    0x2 if self.stuck_stop => CH_STOP_IN_PROC,
                    0x2 => CH_STOPPED,
                    0x9 => CH_ALLOCATED,
                    0xa => CH_NOT_ALLOCATED,
                    _ => self.channels[id],
                };
                self.channels[id] = state;
                self.ch_irq |= 1 << id;
            }
            o if o == gr::EV_CH_CMD.offset => {
                let id = gr::EV_CH_CMD.decode(gr::ev_ch_cmd::EV_CHID, value) as usize;
                let opcode = gr::EV_CH_CMD.decode(gr::ev_ch_cmd::EV_OPCODE, value);
                let state = match opcode {
                    0x0 => EV_ALLOCATED,
                    0x9 => EV_ALLOCATED,
                    0xa => EV_NOT_ALLOCATED,
                    _ => self.events[id],
                };
                self.events[id] = state;
                self.ev_irq |= 1 << id;
            }
            o if o == gr::CNTXT_SRC_CH_IRQ_CLR.offset => self.ch_irq &= !value,
            o if o == gr::CNTXT_SRC_EV_CH_IRQ_CLR.offset => self.ev_irq &= !value,
            _ if let Some(id) = instance(&gr::CH_C_CNTXT_0, offset) => {
                self.erindex[id as usize] = gr::CH_C_CNTXT_0.decode(gr::ch_c_cntxt_0::ERINDEX, value);
                self.regs.set(offset, value);
            }
            _ if let Some(id) = instance(&gr::EV_CH_E_CNTXT_2, offset) => {
                self.regs.set(offset, value);
                let high = self.regs.get(gr::EV_CH_E_CNTXT_3.n_offset(id)) as u64;
                self.evt_next[id as usize] = (high << 32) | value as u64;
            }
            _ if let Some(id) = instance(&gr::EV_CH_E_CNTXT_3, offset) => {
                self.regs.set(offset, value);
                let low = self.regs.get(gr::EV_CH_E_CNTXT_2.n_offset(id)) as u64;
                self.evt_next[id as usize] = ((value as u64) << 32) | low;
            }
            _ if let Some(ch) = instance(&gr::CH_C_DOORBELL_0, offset) => {
                self.regs.set(offset, value);
                // Only the command channel is completed here: it carries
                // immediate commands, which this fake finishes as soon as they
                // are submitted, so setup can run. Receive and transmit
                // completions are what a test decides, through
                // `set_event_index` (the fake does not read the rings).
                if ch == COMMAND_CHANNEL {
                    let evt = self.erindex[ch as usize];
                    self.evt_next[evt as usize] += crate::gsi::RING_ELEMENT_SIZE as u64;
                }
            }
            _ => self.regs.set(offset, value),
        }
    }
}

/// The instance number of a strided register at `offset`, if it is one.
fn instance(reg: &crate::reg::Reg, offset: u32) -> Option<u32> {
    if reg.stride == 0 || offset < reg.offset {
        return None;
    }
    let delta = offset - reg.offset;
    if delta % reg.stride == 0 && delta / reg.stride < 32 { Some(delta / reg.stride) } else { None }
}

/// The IPA's local memory window, as the host sees it.
#[derive(Debug, Default)]
pub struct LocalMem {
    words: BTreeMap<u32, u32>,
}

impl Mem for LocalMem {
    fn read32(&mut self, offset: u32) -> u32 {
        self.words.get(&offset).copied().unwrap_or(0)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.words.insert(offset, value);
    }
}

impl LocalMem {
    pub fn new() -> Self {
        Self::default()
    }
}

// The tests (and a service that fakes the device) need to keep a handle on the
// same register windows they hand to the driver, so these windows are shareable.
use alloc::rc::Rc;
use core::cell::RefCell;

impl<T: Regs> Regs for Rc<RefCell<T>> {
    fn read(&mut self, offset: u32) -> u32 {
        self.borrow_mut().read(offset)
    }

    fn write(&mut self, offset: u32, value: u32) {
        self.borrow_mut().write(offset, value)
    }
}

impl<T: Mem> Mem for Rc<RefCell<T>> {
    fn read32(&mut self, offset: u32) -> u32 {
        self.borrow_mut().read32(offset)
    }

    fn write32(&mut self, offset: u32, value: u32) {
        self.borrow_mut().write32(offset, value)
    }
}
