//! The IPA driver proper: setup, the packet datapath, and a teardown that
//! leaves the hardware fit for the next build to take.
//!
//! The order of [`Driver::setup`] is Linux's (`ipa_probe`, `ipa_config`,
//! `ipa_setup`); every wait is bounded and a failure names the step that failed.
//! Packets move only between [`Driver::start_modem`] and [`Driver::stop`].

use crate::dma::{Arena, Buffer};
use crate::endpoint::{self, Name};
use crate::gsi::{self as g, ChCmd, ChannelState, Event, EvtCmd, EvtRingState, Tre};
use crate::hw::{Delay, Mem, Regs};
use crate::ipa::{self, Flavor};
use crate::mem;
use crate::qmap;
use crate::reg::{Reg, gsi as gr, ipa as ir};
use crate::{Error, Result, cmd};

/// Each modem RX buffer's size. Linux's v3.5.1 data asks for 8192-byte
/// aggregation buffers; this driver uses half that so the arena stays inside
/// what the platform grant is expected to be, and the aggregation byte limit
/// (2 KB) is what actually bounds an aggregation.
pub const RX_BUFFER_LEN: usize = 4096;
/// Outstanding RX buffers on the modem endpoint.
pub const RX_BUFFERS: u32 = 16;
/// Outstanding buffers on the exception endpoint (LAN RX); counted and dropped.
pub const EXC_BUFFERS: u32 = 4;
/// A transmit buffer: an IP packet plus its QMAP header and pad.
pub const TX_BUFFER_LEN: usize = 2048;
pub const TX_BUFFERS: u32 = 16;
/// Immediate-command payload slots, one per TRE the command channel may carry.
pub const CMD_PAYLOADS: u32 = 24;
pub const CMD_PAYLOAD_LEN: usize = cmd::PAYLOAD_MAX;
/// The zero buffer: Linux's `IPA_MEM_MAX`, two pages (`ipa_mem.h` L46).
pub const ZERO_LEN: usize = 8192;
/// The table buffer: zero rule, filter bitmap and one entry per table slot.
pub const TABLE_LEN: usize = 4096;
/// What this driver allocates from the arena, plus alignment slack. The
/// platform's DMA grant must be at least this (256 KiB is what the platform
/// slice provides; 200 KiB is the floor): the four channels' transfer and event
/// rings, the zero and table buffers, the command payload pool and the receive
/// and transmit buffer pools.
pub const ARENA_MIN: usize = 200 << 10;

/// A ring's location and the next entry the AP uses or awaits.
#[derive(Clone, Copy, Debug)]
struct Ring {
    iova: u64,
    offset: usize,
    count: u32,
    index: u32,
}

const EMPTY_RING: Ring = Ring { iova: 0, offset: 0, count: 0, index: 0 };

/// One AP channel.
#[derive(Clone, Copy, Debug)]
struct Channel {
    tre: Ring,
    evt: Ring,
    evt_ring_id: u32,
    started: bool,
    /// The transfer ring slot of the oldest transfer the hardware still holds;
    /// completions must name it (Linux correlates the same way, by TRE address).
    out: u32,
}

const EMPTY_CHANNEL: Channel = Channel { tre: EMPTY_RING, evt: EMPTY_RING, evt_ring_id: 0, started: false, out: 0 };

/// A pool of equal buffers laid out back to back in the arena.
#[derive(Clone, Copy, Debug)]
struct Pool {
    iova: u64,
    offset: usize,
    len: usize,
    count: u32,
    /// Buffers the hardware holds (RX) or the free count inverted (TX).
    posted: u32,
    /// Next buffer to use in round-robin order.
    next: u32,
    /// The oldest buffer the hardware still holds, for RX completion order.
    out: u32,
    /// The link generation these buffers were posted under; a completion for a
    /// buffer posted under an older generation is never delivered as current.
    generation: u64,
}

impl Pool {
    fn buffer(&self, index: u32) -> Buffer {
        let index = index % self.count;
        Buffer {
            iova: self.iova + index as u64 * self.len as u64,
            offset: self.offset + index as usize * self.len,
            len: self.len,
        }
    }
}

const EMPTY_POOL: Pool = Pool { iova: 0, offset: 0, len: 0, count: 0, posted: 0, next: 0, out: 0, generation: 0 };

/// Which receive pool an endpoint uses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RxPool {
    Modem,
    Exception,
}

/// What [`Driver::poll`] found.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Polled {
    pub aggregations: u32,
    pub packets: u32,
    pub commands: u32,
    pub dropped: u32,
    pub exceptions: u32,
    pub tx_completions: u32,
}

/// Totals for the session's report. Nothing here is an identifier.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub tx_packets: u32,
    pub tx_bytes: u32,
    pub rx_packets: u32,
    pub rx_bytes: u32,
    pub dropped: u32,
    pub exceptions: u32,
    pub tx_completions: u32,
    pub commands: u32,
    /// GSI error-log entries seen; the first is kept for the report.
    pub gsi_errors: u32,
    pub gsi_error: Option<g::ErrorLog>,
    /// IPA interrupt conditions seen (microcontroller events, TX suspend).
    pub ipa_interrupts: u32,
    /// Completions that did not name the transfer this driver posted: the
    /// device is quarantined and nothing more crosses the link.
    pub correlation_failures: u32,
    /// Completions for buffers posted under an older link generation, which
    /// are dropped rather than delivered as current.
    pub stale_completions: u32,
}

/// How far setup has got. Packets only move in `Running`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    New,
    /// After `Driver::setup`: the modem service may be told `IPA1`.
    Ready,
    /// After `UP01` and `start_modem`.
    Running,
    Stopped,
}

pub struct Driver<'a, A: Regs, B: Regs, M: Mem, D: Delay> {
    ipa: A,
    gsi: B,
    mem: M,
    delay: D,
    arena: Arena<'a>,
    channels: [Channel; 4],
    zero: Buffer,
    table: Buffer,
    payloads: Buffer,
    rx: Pool,
    exc: Pool,
    tx: Pool,
    mem_offset: u32,
    mem_size: u32,
    /// The link generation current buffers belong to.
    generation: u64,
    /// Set when a completion could not be correlated with a transfer this
    /// driver posted; the device is not used again until it is set up afresh.
    quarantined: Option<&'static str>,
    phase: Phase,
    pub counters: Counters,
}

/// The index of a name in [`endpoint::DATA`].
fn index(name: Name) -> usize {
    endpoint::DATA.iter().position(|data| data.name == name).expect("AP endpoint")
}

impl<'a, A: Regs, B: Regs, M: Mem, D: Delay> Driver<'a, A, B, M, D> {
    /// Take the two register windows, the IPA's local memory window, the DMA
    /// arena and a delay. Nothing is touched until [`Driver::setup`].
    pub fn new(ipa: A, gsi: B, mem: M, delay: D, arena: Arena<'a>) -> Result<Self> {
        Ok(Self {
            ipa,
            gsi,
            mem,
            delay,
            arena,
            channels: [EMPTY_CHANNEL; 4],
            zero: Buffer { iova: 0, offset: 0, len: 0 },
            table: Buffer { iova: 0, offset: 0, len: 0 },
            payloads: Buffer { iova: 0, offset: 0, len: 0 },
            rx: EMPTY_POOL,
            exc: EMPTY_POOL,
            tx: EMPTY_POOL,
            mem_offset: 0,
            mem_size: 0,
            generation: 0,
            quarantined: None,
            phase: Phase::New,
            counters: Counters::default(),
        })
    }

    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// The shared-memory base the hardware reports, after setup: the value the
    /// modem service needs in `IPA1`.
    pub const fn mem_offset(&self) -> u32 {
        self.mem_offset
    }

    /// The usable shared-memory size, after setup.
    pub const fn mem_size(&self) -> u32 {
        self.mem_size
    }

    // ---------------------------------------------------------------- registers

    fn ird(&mut self, reg: &Reg) -> u32 {
        self.ipa.read(reg.offset)
    }

    fn iwr(&mut self, reg: &Reg, value: u32) {
        self.ipa.write(reg.offset, value)
    }

    fn iwr_n(&mut self, reg: &Reg, n: u32, value: u32) {
        self.ipa.write(reg.n_offset(n), value)
    }

    fn grd(&mut self, reg: &Reg) -> u32 {
        self.gsi.read(reg.offset)
    }

    fn gwr(&mut self, reg: &Reg, value: u32) {
        self.gsi.write(reg.offset, value)
    }

    fn grd_n(&mut self, reg: &Reg, n: u32) -> u32 {
        self.gsi.read(reg.n_offset(n))
    }

    fn gwr_n(&mut self, reg: &Reg, n: u32, value: u32) {
        self.gsi.write(reg.n_offset(n), value)
    }

    // ------------------------------------------------------------------ setup

    /// Configure the IPA and GSI and bring up everything but the modem
    /// channels. Ends in [`Phase::Ready`]: `IPA1` may go out, and no packet
    /// moves yet.
    pub fn setup(&mut self) -> Result<()> {
        if self.phase != Phase::New && self.phase != Phase::Stopped {
            return Err(Error::State);
        }
        let status = self.grd(&gr::GSI_STATUS);
        if status & gr::GSI_STATUS.bit(gr::gsi_status::ENABLED) == 0 {
            return Err(Error::Hardware);
        }
        self.gsi_irq_setup();
        self.check_hardware()?;
        self.gsi_irq_enable();
        self.allocate()?;
        for i in 0..endpoint::DATA.len() {
            self.channel_setup(i)?;
        }
        self.hardware_config()?;
        self.memory_config()?;
        self.interrupt_config();
        self.endpoint_check()?;
        self.table_config();
        self.resource_config();

        // ipa_setup: program the endpoints, start the command channel, write
        // local memory and the tables through immediate commands, start the
        // exception endpoint and make it the default route.
        self.program_endpoints();
        let command = index(Name::ApCommandTx);
        self.start_channel(command)?;
        self.memory_setup()?;
        self.table_setup()?;
        let exception = index(Name::ApLanRx);
        self.start_channel(exception)?;
        self.default_route(endpoint::DATA[exception].endpoint_id);
        self.phase = Phase::Ready;
        Ok(())
    }

    /// Start the AP<->modem channels. Called only after the modem service
    /// answered `UP01`.
    pub fn start_modem(&mut self) -> Result<()> {
        if self.phase != Phase::Ready {
            return Err(Error::State);
        }
        for name in [Name::ApModemTx, Name::ApModemRx] {
            let i = index(name);
            self.start_channel(i)?;
        }
        self.post_buffers(index(Name::ApModemRx), RxPool::Modem)?;
        self.post_buffers(index(Name::ApLanRx), RxPool::Exception)?;
        self.phase = Phase::Running;
        Ok(())
    }

    /// Stop everything the driver started and check the memory canaries.
    ///
    /// A new build can then be given the same grants and run `setup` again. Each
    /// step is bounded: a channel that will not stop is reported and the rest is
    /// still released, because leaving a channel allocated would block the next
    /// owner more than a failed command does.
    pub fn stop(&mut self) -> Result<()> {
        // Nothing to release before setup, and nothing left after a stop: a
        // second stop must not issue commands against objects the hardware no
        // longer has.
        if self.phase == Phase::New || self.phase == Phase::Stopped {
            return Ok(());
        }
        let mut failure = None;
        // Data channels first, then the endpoints Linux starts earlier.
        let order = [index(Name::ApModemRx), index(Name::ApModemTx), index(Name::ApLanRx), index(Name::ApCommandTx)];
        for i in order {
            if let Err(error) = self.stop_channel(i) {
                failure.get_or_insert(error);
            }
        }
        // Drain what the hardware finished while stopping, so no event ring is
        // abandoned with entries the AP never took.
        for i in 0..endpoint::DATA.len() {
            let _ = self.collect_events(i);
        }
        for i in order {
            // The hardware needs a moment between a stop and a reset
            // (`gsi_channel_reset_command`, `gsi.c` L646-651).
            self.delay.delay_us(1_000);
            if let Err(error) = self.channel_command(i, ChCmd::Reset) {
                failure.get_or_insert(error);
            }
            if let Err(error) = self.channel_command(i, ChCmd::DeAlloc) {
                failure.get_or_insert(error);
            }
        }
        for i in order {
            let evt_ring_id = self.channels[i].evt_ring_id;
            if let Err(error) = self.evt_ring_command(evt_ring_id, EvtCmd::Reset) {
                failure.get_or_insert(error);
            }
            if let Err(error) = self.evt_ring_command(evt_ring_id, EvtCmd::DeAlloc) {
                failure.get_or_insert(error);
            }
        }
        // IPA deconfiguration: no interrupt types, then the idle indication's
        // power-on values (Linux's `ipa_hardware_dconfig`).
        self.iwr(&ir::IPA_IRQ_EN, 0);
        let idle = ir::IDLE_INDICATION_CFG.bit(ir::idle_indication_cfg::CONST_NON_IDLE_ENABLE);
        self.iwr(&ir::IDLE_INDICATION_CFG, idle);
        self.gwr(&gr::CNTXT_TYPE_IRQ_MSK, 0);
        self.phase = Phase::Stopped;
        self.check_canaries()?;
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Read back the overflow canaries; a changed one means something wrote
    /// outside its IPA memory region.
    pub fn check_canaries(&mut self) -> Result<()> {
        let base = self.mem_offset;
        for region in mem::LAYOUT.iter() {
            for (offset, canary) in mem::canaries(region) {
                if self.mem.read32(base + offset) != canary {
                    return Err(Error::Canary);
                }
            }
        }
        Ok(())
    }

    fn check_hardware(&mut self) -> Result<()> {
        let param = self.grd(&gr::HW_PARAM_2);
        let channels = gr::HW_PARAM_2.decode(gr::hw_param_2::NUM_CH_PER_EE, param);
        let events = gr::HW_PARAM_2.decode(gr::hw_param_2::NUM_EV_PER_EE, param);
        let need_channels = endpoint::DATA.iter().map(|d| d.channel_id + 1).max().unwrap_or(0);
        let need_events = endpoint::DATA.len() as u32;
        if channels.min(g::CHANNEL_COUNT_MAX) < need_channels || events.min(g::EVT_RING_COUNT_MAX) < need_events {
            return Err(Error::Hardware);
        }
        Ok(())
    }

    fn gsi_irq_setup(&mut self) {
        self.gwr(&gr::CNTXT_INTSET, gr::CNTXT_INTSET.bit(gr::cntxt_intset::INTYPE));
        self.gwr(&gr::CNTXT_TYPE_IRQ_MSK, 0);
        self.gwr(&gr::CNTXT_SRC_CH_IRQ_MSK, 0);
        self.gwr(&gr::CNTXT_SRC_EV_CH_IRQ_MSK, 0);
        self.gwr(&gr::CNTXT_GLOB_IRQ_EN, 0);
        self.gwr(&gr::CNTXT_SRC_IEOB_IRQ_MSK, 0);
        self.gwr(&gr::INTER_EE_SRC_CH_IRQ_MSK, 0);
        self.gwr(&gr::INTER_EE_SRC_EV_CH_IRQ_MSK, 0);
        self.gwr(&gr::CNTXT_GSI_IRQ_EN, 0);
        self.gwr(&gr::ERROR_LOG, 0);
    }

    /// `gsi_irq_enable`: errors are made visible even though they are fatal.
    fn gsi_irq_enable(&mut self) {
        self.gwr(&gr::CNTXT_GLOB_IRQ_EN, g::GLOB_ERROR_INT);
        self.irq_type_enable(g::IRQ_TYPE_GLOB_EE);
        let general = g::GSI_BUS_ERROR | g::GSI_CMD_FIFO_OVRFLOW | g::GSI_MCS_STACK_OVRFLOW;
        self.gwr(&gr::CNTXT_GSI_IRQ_EN, general);
        self.irq_type_enable(g::IRQ_TYPE_GENERAL);
    }

    fn irq_type_enable(&mut self, bits: u32) {
        let current = self.grd(&gr::CNTXT_TYPE_IRQ_MSK);
        self.gwr(&gr::CNTXT_TYPE_IRQ_MSK, current | bits);
    }

    fn irq_type_disable(&mut self, bits: u32) {
        let current = self.grd(&gr::CNTXT_TYPE_IRQ_MSK);
        self.gwr(&gr::CNTXT_TYPE_IRQ_MSK, current & !bits);
    }

    /// Allocate every ring and pool this driver uses.
    fn allocate(&mut self) -> Result<()> {
        for (i, data) in endpoint::DATA.iter().enumerate() {
            let tre_len = data.tre_count as usize * g::RING_ELEMENT_SIZE as usize;
            let evt_len = data.event_count as usize * g::RING_ELEMENT_SIZE as usize;
            let tre = self.arena.alloc(tre_len, tre_len.min(4096))?;
            let evt = self.arena.alloc(evt_len, evt_len.min(4096))?;
            self.channels[i] = Channel {
                tre: Ring { iova: tre.iova, offset: tre.offset, count: data.tre_count, index: 0 },
                evt: Ring { iova: evt.iova, offset: evt.offset, count: data.event_count, index: 0 },
                evt_ring_id: i as u32,
                started: false,
                out: 0,
            };
        }
        self.zero = self.arena.alloc(ZERO_LEN, 4096)?;
        self.table = self.arena.alloc(TABLE_LEN, 4096)?;
        self.payloads = self.arena.alloc(CMD_PAYLOAD_LEN * CMD_PAYLOADS as usize, g::RING_ELEMENT_SIZE as usize)?;
        self.rx = self.pool(RX_BUFFER_LEN, RX_BUFFERS)?;
        self.exc = self.pool(RX_BUFFER_LEN, EXC_BUFFERS)?;
        self.tx = self.pool(TX_BUFFER_LEN, TX_BUFFERS)?;
        self.write_table_data();
        Ok(())
    }

    fn pool(&mut self, len: usize, count: u32) -> Result<Pool> {
        let base = self.arena.alloc(len * count as usize, 64)?;
        Ok(Pool { iova: base.iova, offset: base.offset, len, count, posted: 0, next: 0, out: 0, generation: 0 })
    }

    /// The table buffer: the shared zero rule, the filter bitmap and one entry
    /// per slot pointing at the zero rule (`ipa_table_init`,
    /// `ipa_table.c` L715-759).
    fn write_table_data(&mut self) {
        let addr = self.table.iova;
        let slots = mem::FILTER_COUNT.max(mem::ROUTE_COUNT) as usize;
        let table = self.arena.slice(self.table);
        // Slot 0 is the zero rule (already zero).
        // Slot 1 is the filter bitmap, shifted left one before IPA v5.0.
        table[8..16].copy_from_slice(&(endpoint::FILTERED << 1).to_le_bytes());
        for i in 0..slots {
            table[16 + i * 8..24 + i * 8].copy_from_slice(&addr.to_le_bytes());
        }
    }

    /// `gsi_channel_setup_one`: event ring then channel (`gsi.c` L1709-1744).
    fn channel_setup(&mut self, i: usize) -> Result<()> {
        let evt_ring_id = self.channels[i].evt_ring_id;
        if self.evt_ring_state(evt_ring_id)? != EvtRingState::NotAllocated {
            return Err(Error::State);
        }
        self.evt_ring_command(evt_ring_id, EvtCmd::Allocate)?;
        if self.evt_ring_state(evt_ring_id)? != EvtRingState::Allocated {
            return Err(Error::Hardware);
        }
        self.evt_ring_program(evt_ring_id);
        self.channel_command(i, ChCmd::Allocate)?;
        if self.channel_state(i)? != ChannelState::Allocated {
            return Err(Error::Hardware);
        }
        self.channel_program(i);
        Ok(())
    }

    fn evt_ring_state(&mut self, evt_ring_id: u32) -> Result<EvtRingState> {
        let value = self.grd_n(&gr::EV_CH_E_CNTXT_0, evt_ring_id);
        EvtRingState::from_raw(gr::EV_CH_E_CNTXT_0.decode(gr::ev_ch_e_cntxt_0::EV_CHSTATE, value))
            .ok_or(Error::Hardware)
    }

    fn channel_state(&mut self, i: usize) -> Result<ChannelState> {
        let channel_id = endpoint::DATA[i].channel_id;
        let value = self.grd_n(&gr::CH_C_CNTXT_0, channel_id);
        ChannelState::from_raw(gr::CH_C_CNTXT_0.decode(gr::ch_c_cntxt_0::CHSTATE, value)).ok_or(Error::Hardware)
    }

    fn evt_ring_command(&mut self, evt_ring_id: u32, opcode: EvtCmd) -> Result<()> {
        let bit = 1u32 << evt_ring_id;
        self.gwr(&gr::CNTXT_SRC_EV_CH_IRQ_CLR, u32::MAX);
        self.gwr(&gr::CNTXT_SRC_EV_CH_IRQ_MSK, bit);
        self.irq_type_enable(g::IRQ_TYPE_EV_CTRL);
        let reg = &gr::EV_CH_CMD;
        let value =
            reg.encode(gr::ev_ch_cmd::EV_CHID, evt_ring_id) | reg.encode(gr::ev_ch_cmd::EV_OPCODE, opcode as u32);
        self.gwr(reg, value);
        let done = self.wait_irq(&gr::CNTXT_SRC_EV_CH_IRQ, bit);
        self.gwr(&gr::CNTXT_SRC_EV_CH_IRQ_CLR, bit);
        self.gwr(&gr::CNTXT_SRC_EV_CH_IRQ_MSK, 0);
        self.irq_type_disable(g::IRQ_TYPE_EV_CTRL);
        if !done {
            return Err(Error::Timeout);
        }
        self.counters.commands += 1;
        Ok(())
    }

    fn channel_command(&mut self, i: usize, opcode: ChCmd) -> Result<()> {
        let channel_id = endpoint::DATA[i].channel_id;
        let bit = 1u32 << channel_id;
        self.gwr(&gr::CNTXT_SRC_CH_IRQ_CLR, u32::MAX);
        self.gwr(&gr::CNTXT_SRC_CH_IRQ_MSK, bit);
        self.irq_type_enable(g::IRQ_TYPE_CH_CTRL);
        let reg = &gr::CH_CMD;
        let value = reg.encode(gr::ch_cmd::CH_CHID, channel_id) | reg.encode(gr::ch_cmd::CH_OPCODE, opcode as u32);
        self.gwr(reg, value);
        let done = self.wait_irq(&gr::CNTXT_SRC_CH_IRQ, bit);
        self.gwr(&gr::CNTXT_SRC_CH_IRQ_CLR, bit);
        self.gwr(&gr::CNTXT_SRC_CH_IRQ_MSK, 0);
        self.irq_type_disable(g::IRQ_TYPE_CH_CTRL);
        if !done {
            return Err(Error::Timeout);
        }
        self.counters.commands += 1;
        Ok(())
    }

    /// Poll a GSI interrupt status register for one bit, bounded by Linux's
    /// command timeout.
    fn wait_irq(&mut self, status: &Reg, bit: u32) -> bool {
        let mut waited = 0;
        loop {
            if self.grd(status) & bit != 0 {
                return true;
            }
            if waited >= g::CMD_TIMEOUT_US {
                return false;
            }
            self.delay.delay_us(g::CMD_POLL_US);
            waited += g::CMD_POLL_US;
        }
    }

    fn evt_ring_program(&mut self, evt_ring_id: u32) {
        let evt = self.channels[evt_ring_id as usize].evt;
        self.gwr_n(&gr::EV_CH_E_CNTXT_0, evt_ring_id, g::ev_ch_e_cntxt_0());
        self.gwr_n(&gr::EV_CH_E_CNTXT_1, evt_ring_id, g::ev_ch_e_cntxt_1(evt.count));
        self.gwr_n(&gr::EV_CH_E_CNTXT_2, evt_ring_id, evt.iova as u32);
        self.gwr_n(&gr::EV_CH_E_CNTXT_3, evt_ring_id, (evt.iova >> 32) as u32);
        self.gwr_n(&gr::EV_CH_E_CNTXT_8, evt_ring_id, g::ev_ch_e_cntxt_8());
        for reg in [
            &gr::EV_CH_E_CNTXT_9,
            &gr::EV_CH_E_CNTXT_10,
            &gr::EV_CH_E_CNTXT_11,
            &gr::EV_CH_E_CNTXT_12,
            &gr::EV_CH_E_CNTXT_13,
        ] {
            self.gwr_n(reg, evt_ring_id, 0);
        }
        // EV_CH_E_CNTXT_4 is the hardware's own next-unfilled index; the AP
        // only reads it (Linux never writes it), so nothing here writes it.
        self.gwr_n(&gr::EV_CH_E_DOORBELL_0, evt_ring_id, g::evt_doorbell_value(evt.iova, 0, evt.count));
    }

    fn channel_program(&mut self, i: usize) {
        let data = &endpoint::DATA[i];
        let channel_id = data.channel_id;
        let channel = self.channels[i];
        self.gwr_n(&gr::CH_C_CNTXT_0, channel_id, g::ch_c_cntxt_0(data.toward_ipa, channel.evt_ring_id));
        self.gwr_n(&gr::CH_C_CNTXT_1, channel_id, g::ch_c_cntxt_1(channel.tre.count));
        self.gwr_n(&gr::CH_C_CNTXT_2, channel_id, channel.tre.iova as u32);
        self.gwr_n(&gr::CH_C_CNTXT_3, channel_id, (channel.tre.iova >> 32) as u32);
        let command = data.name == Name::ApCommandTx;
        self.gwr_n(&gr::CH_C_QOS, channel_id, g::ch_c_qos(command));
        let scratch = g::channel_scratch(data.tlv_count);
        self.gwr_n(&gr::CH_C_SCRATCH_0, channel_id, scratch.word1);
        self.gwr_n(&gr::CH_C_SCRATCH_1, channel_id, scratch.word2);
        self.gwr_n(&gr::CH_C_SCRATCH_2, channel_id, scratch.word3);
        let offset = gr::CH_C_SCRATCH_3.n_offset(channel_id);
        let upper = self.gsi.read(offset) & 0xffff_0000;
        self.gsi.write(offset, upper | scratch.word4_low);
    }

    fn start_channel(&mut self, i: usize) -> Result<()> {
        let bit = 1u32 << self.channels[i].evt_ring_id;
        let mask = self.grd(&gr::CNTXT_SRC_IEOB_IRQ_MSK);
        self.gwr(&gr::CNTXT_SRC_IEOB_IRQ_MSK, mask | bit);
        self.irq_type_enable(g::IRQ_TYPE_IEOB);
        self.channel_command(i, ChCmd::Start)?;
        if self.channel_state(i)? != ChannelState::Started {
            return Err(Error::Hardware);
        }
        self.channels[i].started = true;
        Ok(())
    }

    /// `gsi_channel_stop`: STOP, retrying while the hardware reports the stop in
    /// progress, and requiring STOPPED before returning (`gsi.c` L608-643,
    /// L961-974).
    fn stop_channel(&mut self, i: usize) -> Result<()> {
        if !self.channels[i].started {
            return Ok(());
        }
        let mut attempts = 0;
        loop {
            self.channel_command(i, ChCmd::Stop)?;
            match self.channel_state(i)? {
                ChannelState::Stopped => break,
                ChannelState::StopInProc if attempts < g::CHANNEL_STOP_RETRIES => {
                    attempts += 1;
                    self.delay.delay_us(4_000);
                }
                _ => return Err(Error::Hardware),
            }
        }
        let bit = 1u32 << self.channels[i].evt_ring_id;
        let mask = self.grd(&gr::CNTXT_SRC_IEOB_IRQ_MSK);
        self.gwr(&gr::CNTXT_SRC_IEOB_IRQ_MSK, mask & !bit);
        self.channels[i].started = false;
        Ok(())
    }

    // -------------------------------------------------------- IPA configuration

    /// `ipa_hardware_config`: only the parts v3.5.1 has; its TX, clock and
    /// component writes all return early for this version.
    fn hardware_config(&mut self) -> Result<()> {
        let config = ipa::Config::v3_5_1();
        self.iwr(&ir::IPA_BCR, config.bcr);
        self.iwr(&ir::QSB_MAX_WRITES, config.qsb_max_writes);
        self.iwr(&ir::QSB_MAX_READS, config.qsb_max_reads);
        self.iwr(&ir::COUNTER_CFG, config.counter_cfg);
        self.iwr(&ir::IDLE_INDICATION_CFG, config.idle_indication);
        Ok(())
    }

    /// `ipa_mem_config`: take the hardware's shared-memory base and size, make
    /// sure the layout fits, and place the overflow canaries.
    fn memory_config(&mut self) -> Result<()> {
        let value = self.ird(&ir::SHARED_MEM_SIZE);
        let mem_offset = 8 * ir::SHARED_MEM_SIZE.decode(ir::shared_mem_size::MEM_BADDR, value);
        let reported = 8 * ir::SHARED_MEM_SIZE.decode(ir::shared_mem_size::MEM_SIZE, value);
        let size = mem::check(mem_offset, reported, ipa::LOCAL_MEM_SIZE)?;
        self.mem_offset = mem_offset;
        self.mem_size = size;
        for region in mem::LAYOUT.iter() {
            for (offset, canary) in mem::canaries(region) {
                self.mem.write32(mem_offset + offset, canary);
            }
        }
        Ok(())
    }

    /// `ipa_interrupt_config` and `ipa_uc_config`: every IPA interrupt type is
    /// masked, then the two microcontroller interrupts are enabled.
    fn interrupt_config(&mut self) {
        self.iwr(&ir::IPA_IRQ_EN, 0);
        self.iwr(&ir::IPA_IRQ_CLR, u32::MAX);
        self.iwr(&ir::IPA_IRQ_EN, (1 << ipa::IRQ_UC_0) | (1 << ipa::IRQ_UC_1));
    }

    /// `ipa_endpoint_config`: the endpoints in the data table must exist in the
    /// directions the hardware reports.
    fn endpoint_check(&mut self) -> Result<()> {
        let value = self.ird(&ir::FLAVOR_0);
        let flavor = Flavor::from_value(value);
        if flavor.limit() == 0 || flavor.limit() > 32 {
            return Err(Error::Hardware);
        }
        if endpoint::ENDPOINT_COUNT > flavor.limit() {
            return Err(Error::Hardware);
        }
        for data in endpoint::DATA.iter() {
            if data.endpoint_id >= flavor.limit() || !flavor.has(data.endpoint_id, data.toward_ipa) {
                return Err(Error::Hardware);
            }
        }
        Ok(())
    }

    /// `ipa_table_config`: clear the hashed filter tuples the AP's endpoints own
    /// and the route tuples that are not the modem's.
    fn table_config(&mut self) {
        for data in endpoint::DATA.iter() {
            if !data.filter_support {
                continue;
            }
            let offset = ir::ENDP_FILTER_ROUTER_HSH_CFG.n_offset(data.endpoint_id);
            let value = self.ipa.read(offset)
                & !ir::ENDP_FILTER_ROUTER_HSH_CFG.fmask_of(ir::endp_filter_router_hsh_cfg::FILTER_HASH_MSK_ALL);
            self.ipa.write(offset, value);
        }
        for route_id in mem::MODEM_ROUTE_COUNT..mem::ROUTE_COUNT {
            let offset = ir::ENDP_FILTER_ROUTER_HSH_CFG.n_offset(route_id);
            let value = self.ipa.read(offset)
                & !ir::ENDP_FILTER_ROUTER_HSH_CFG.fmask_of(ir::endp_filter_router_hsh_cfg::ROUTER_HASH_MSK_ALL);
            self.ipa.write(offset, value);
        }
    }

    /// `ipa_resource_config` with the v3.5.1 limits (`ipa_resource_src` and
    /// `ipa_resource_dst` in `ipa_data-v3.5.1.c`).
    fn resource_config(&mut self) {
        const SRC: [[(u32, u32); 3]; 5] = [
            [(1, 63), (1, 63), (1, 63)],
            [(10, 10), (10, 10), (8, 8)],
            [(12, 12), (14, 14), (8, 8)],
            [(0, 63), (0, 63), (0, 63)],
            [(14, 14), (20, 20), (14, 14)],
        ];
        const DST: [[(u32, u32); 3]; 2] = [[(4, 4), (4, 4), (3, 3)], [(2, 63), (1, 63), (1, 2)]];
        fn limits(reg: &Reg, x: (u32, u32), y: (u32, u32)) -> u32 {
            reg.encode(ir::resource_limits::X_MIN_LIM, x.0)
                | reg.encode(ir::resource_limits::X_MAX_LIM, x.1)
                | reg.encode(ir::resource_limits::Y_MIN_LIM, y.0)
                | reg.encode(ir::resource_limits::Y_MAX_LIM, y.1)
        }
        for (resource_type, groups) in SRC.iter().enumerate() {
            let value = limits(&ir::SRC_RSRC_GRP_01_RSRC_TYPE, groups[0], groups[1]);
            self.iwr_n(&ir::SRC_RSRC_GRP_01_RSRC_TYPE, resource_type as u32, value);
            let value = limits(&ir::SRC_RSRC_GRP_23_RSRC_TYPE, groups[2], groups[2]);
            self.iwr_n(&ir::SRC_RSRC_GRP_23_RSRC_TYPE, resource_type as u32, value);
        }
        for (resource_type, groups) in DST.iter().enumerate() {
            let value = limits(&ir::DST_RSRC_GRP_01_RSRC_TYPE, groups[0], groups[1]);
            self.iwr_n(&ir::DST_RSRC_GRP_01_RSRC_TYPE, resource_type as u32, value);
            let value = limits(&ir::DST_RSRC_GRP_23_RSRC_TYPE, groups[2], groups[2]);
            self.iwr_n(&ir::DST_RSRC_GRP_23_RSRC_TYPE, resource_type as u32, value);
        }
    }

    /// `ipa_endpoint_program` for every AP endpoint.
    fn program_endpoints(&mut self) {
        for data in endpoint::DATA.iter() {
            let program = endpoint::program(data);
            let endpoint_id = data.endpoint_id;
            let ctrl = &ir::ENDP_INIT_CTRL;
            let offset = ctrl.n_offset(endpoint_id);
            let field = if data.toward_ipa { ir::endp_init_ctrl::ENDP_DELAY } else { ir::endp_init_ctrl::ENDP_SUSPEND };
            let value = self.ipa.read(offset) & !ctrl.bit(field);
            self.ipa.write(offset, value);
            self.iwr_n(&ir::ENDP_INIT_CFG, endpoint_id, program.cfg);
            if let Some(value) = program.nat {
                self.iwr_n(&ir::ENDP_INIT_NAT, endpoint_id, value);
            }
            self.iwr_n(&ir::ENDP_INIT_HDR, endpoint_id, program.hdr);
            self.iwr_n(&ir::ENDP_INIT_HDR_EXT, endpoint_id, program.hdr_ext);
            if let Some(value) = program.hdr_metadata_mask {
                self.iwr_n(&ir::ENDP_INIT_HDR_METADATA_MASK, endpoint_id, value);
            }
            if let Some(value) = program.mode {
                self.iwr_n(&ir::ENDP_INIT_MODE, endpoint_id, value);
            }
            self.iwr_n(&ir::ENDP_INIT_AGGR, endpoint_id, program.aggr);
            if let Some(value) = program.hol_block_en {
                self.iwr_n(&ir::ENDP_INIT_HOL_BLOCK_EN, endpoint_id, value);
            }
            if let Some(value) = program.deaggr {
                self.iwr_n(&ir::ENDP_INIT_DEAGGR, endpoint_id, value);
            }
            self.iwr_n(&ir::ENDP_INIT_RSRC_GRP, endpoint_id, program.rsrc_grp);
            if let Some(value) = program.seq {
                self.iwr_n(&ir::ENDP_INIT_SEQ, endpoint_id, value);
            }
            self.iwr_n(&ir::ENDP_STATUS, endpoint_id, program.status);
        }
    }

    // ---------------------------------------------- immediate command transfers

    /// One payload slot from the command pool.
    fn payload(&self, n: u32) -> Result<Buffer> {
        if n >= CMD_PAYLOADS {
            return Err(Error::Range);
        }
        Ok(Buffer {
            iova: self.payloads.iova + n as u64 * CMD_PAYLOAD_LEN as u64,
            offset: self.payloads.offset + n as usize * CMD_PAYLOAD_LEN,
            len: CMD_PAYLOAD_LEN,
        })
    }

    /// Run one immediate command: one TRE on the command channel whose length
    /// field is the opcode and which points at `payload`.
    fn command(&mut self, opcode: u16, slot: u32, bytes: &[u8]) -> Result<()> {
        let payload = self.payload(slot)?;
        if bytes.len() > payload.len {
            return Err(Error::Length);
        }
        let arena_slot = payload;
        self.arena.slice(arena_slot)[..bytes.len()].copy_from_slice(bytes);
        let i = index(Name::ApCommandTx);
        let at = self.channels[i].tre.index;
        self.write_tre(i, at, Tre::command(payload.iova, opcode, true));
        let count = self.channels[i].tre.count;
        self.channels[i].tre.index = (at + 1) % count;
        let doorbell = g::doorbell_value(self.channels[i].tre.iova, self.channels[i].tre.index);
        self.gwr_n(&gr::CH_C_DOORBELL_0, endpoint::DATA[i].channel_id, doorbell);
        self.wait_tx_event(i)
    }

    fn write_tre(&mut self, i: usize, index: u32, tre: Tre) {
        let ring = self.channels[i].tre;
        let at = ring.offset + (index % ring.count) as usize * g::RING_ELEMENT_SIZE as usize;
        let bytes = tre.to_bytes();
        self.arena.slice(Buffer { iova: ring.iova, offset: at, len: 16 }).copy_from_slice(&bytes);
    }

    /// Wait for the command channel's completion event, then advance its event
    /// ring. Bounded like every other wait.
    fn wait_tx_event(&mut self, i: usize) -> Result<()> {
        let mut waited = 0;
        loop {
            if self.events_pending(i) != 0 {
                let (events, _) = self.collect_events(i)?;
                if events != 0 {
                    return Ok(());
                }
            }
            if waited >= g::CMD_TIMEOUT_US {
                return Err(Error::Timeout);
            }
            self.delay.delay_us(g::CMD_POLL_US);
            waited += g::CMD_POLL_US;
        }
    }

    /// How many event-ring entries the hardware has filled but the AP has not
    /// taken, from the ring's hardware index register.
    fn events_pending(&mut self, i: usize) -> u32 {
        let evt = self.channels[i].evt;
        let evt_ring_id = self.channels[i].evt_ring_id;
        let hw = self.grd_n(&gr::EV_CH_E_CNTXT_4, evt_ring_id) as u64;
        let start = hw.wrapping_sub(evt.iova) / g::RING_ELEMENT_SIZE as u64;
        let index = start as u32 % evt.count;
        (index + evt.count - self.channels[i].evt.index % evt.count) % evt.count
    }

    /// Take up to `EVENT_BATCH` events from a channel's event ring and move the
    /// ring's AP index past them.
    fn collect_events(&mut self, i: usize) -> Result<(u32, [Event; EVENT_BATCH])> {
        const NONE: Event = Event { xfer_ptr: 0, len: 0, code: 0, kind: 0, chid: 0 };
        let mut events = [NONE; EVENT_BATCH];
        let evt = self.channels[i].evt;
        let pending = self.events_pending(i).min(EVENT_BATCH as u32);
        for (n, slot) in events.iter_mut().enumerate().take(pending as usize) {
            let index = self.channels[i].evt.index;
            let at = evt.offset + (index % evt.count) as usize * g::RING_ELEMENT_SIZE as usize;
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(self.arena.bytes(at, 16));
            *slot = Event::from_bytes(&bytes);
            let count = evt.count;
            self.channels[i].evt.index = (index + 1) % count;
            let _ = n;
        }
        if pending != 0 {
            let index = self.channels[i].evt.index;
            let doorbell = g::evt_doorbell_value(evt.iova, index, evt.count);
            self.gwr_n(&gr::EV_CH_E_DOORBELL_0, self.channels[i].evt_ring_id, doorbell);
        }
        Ok((pending, events))
    }

    // ------------------------------------------------------ memory and tables

    /// `ipa_mem_setup`: initialise header memory, zero the processing-context
    /// and modem regions, then point the hardware at the modem's context
    /// (`ipa_mem.c` L75-125).
    fn memory_setup(&mut self) -> Result<()> {
        let header = mem::find(mem::Id::ModemHeader);
        let bytes = cmd::hdr_init_local(self.zero.iova, header.offset, header.size as u16, self.mem_offset)?;
        self.command(cmd::HDR_INIT_LOCAL, 0, &bytes)?;
        let mut slot = 1;
        for id in [mem::Id::ModemProcCtx, mem::Id::ApProcCtx, mem::Id::Modem] {
            let region = mem::find(id);
            let bytes = cmd::dma_shared_mem(region.size as u16, region.offset, self.zero.iova, true, self.mem_offset)?;
            self.command(cmd::DMA_SHARED_MEM, slot, &bytes)?;
            slot += 1;
        }
        let proc_ctx = mem::find(mem::Id::ModemProcCtx);
        let addr = self.mem_offset + proc_ctx.offset;
        if addr > ir::LOCAL_PKT_PROC_CNTXT.field_max(ir::local_pkt_proc_cntxt::IPA_BASE_ADDR) {
            return Err(Error::Range);
        }
        let value = ir::LOCAL_PKT_PROC_CNTXT.encode(ir::local_pkt_proc_cntxt::IPA_BASE_ADDR, addr);
        self.iwr(&ir::LOCAL_PKT_PROC_CNTXT, value);
        Ok(())
    }

    /// `ipa_table_setup`: initialise the IPv4 and IPv6 route and filter tables,
    /// hashed ones included, and zero the filter tables' unused entries
    /// (`ipa_table.c` L386-489).
    fn table_setup(&mut self) -> Result<()> {
        let route_slots = mem::ROUTE_COUNT;
        let filter_slots = 1 + endpoint::FILTERED.count_ones();
        for (opcode, filter, ipv6) in [
            (cmd::IP_V4_ROUTING_INIT, false, false),
            (cmd::IP_V6_ROUTING_INIT, false, true),
            (cmd::IP_V4_FILTER_INIT, true, false),
            (cmd::IP_V6_FILTER_INIT, true, true),
        ] {
            let (region, hashed) = table_region(filter, ipv6);
            let count = if filter { filter_slots } else { route_slots };
            let size = (count * 8) as u16;
            // The filter table starts with its bitmap; a route table follows
            // the zero rule and the bitmap (`ipa_table_addr`).
            let start = if filter { 8 } else { 16 };
            let addr = self.table.iova + start;
            let flags = cmd::fltrt_flags(size, region.offset, self.mem_offset, size, hashed.offset)?;
            let bytes = cmd::table_init(addr, flags, addr);
            self.command(opcode, 0, &bytes)?;
            if !filter {
                continue;
            }
            // Zero what the bitmap and its entries do not cover, in both the
            // plain and the hashed filter table.
            for (region, used) in [(region, size as u32), (hashed, size as u32)] {
                let zero_size = region.size - used;
                if zero_size == 0 {
                    continue;
                }
                let bytes =
                    cmd::dma_shared_mem(zero_size as u16, region.offset + used, self.zero.iova, true, self.mem_offset)?;
                self.command(cmd::DMA_SHARED_MEM, 0, &bytes)?;
            }
        }
        Ok(())
    }

    /// `ipa_endpoint_default_route_set` (`ipa_endpoint.c` L1639-1653).
    fn default_route(&mut self, endpoint_id: u32) {
        let reg = &ir::ROUTE;
        let value = reg.encode(ir::route::ROUTE_DEF_PIPE, endpoint_id)
            | reg.bit(ir::route::ROUTE_DEF_HDR_TABLE)
            | reg.encode(ir::route::ROUTE_FRAG_DEF_PIPE, endpoint_id)
            | reg.bit(ir::route::ROUTE_DEF_RETAIN_HDR);
        self.iwr(reg, value);
    }

    // ------------------------------------------------------------ packet path

    /// Post every buffer of a receive endpoint, then ring its doorbell once.
    fn post_buffers(&mut self, i: usize, which: RxPool) -> Result<()> {
        let pool = match which {
            RxPool::Modem => self.rx,
            RxPool::Exception => self.exc,
        };
        for slot in 0..pool.count {
            self.post_rx(i, pool.buffer(slot), pool.len as u16);
        }
        // Every buffer is outstanding, oldest first, and tagged with the link
        // generation it was posted under; a completion must name that buffer's
        // transfer element.
        match which {
            RxPool::Modem => {
                self.rx.posted = pool.count;
                self.rx.out = 0;
                self.rx.next = 0;
                self.rx.generation = self.generation;
            }
            RxPool::Exception => {
                self.exc.posted = pool.count;
                self.exc.out = 0;
                self.exc.next = 0;
                self.exc.generation = self.generation;
            }
        }
        self.channels[i].out = 0;
        self.ring_doorbell(i);
        Ok(())
    }

    /// Post one buffer and return the transfer ring slot it went into.
    fn post_rx(&mut self, i: usize, buffer: Buffer, len: u16) -> u32 {
        let at = self.channels[i].tre.index;
        self.write_tre(i, at, Tre::transfer(buffer.iova, len, true, false));
        let count = self.channels[i].tre.count;
        self.channels[i].tre.index = (at + 1) % count;
        at
    }

    fn ring_doorbell(&mut self, i: usize) {
        let doorbell = g::doorbell_value(self.channels[i].tre.iova, self.channels[i].tre.index);
        self.gwr_n(&gr::CH_C_DOORBELL_0, endpoint::DATA[i].channel_id, doorbell);
    }

    /// Frame and send one IP packet as a single QMAP v1 frame in one TRE.
    pub fn transmit(&mut self, packet: &[u8]) -> Result<()> {
        if self.phase != Phase::Running || self.quarantined.is_some() {
            return Err(Error::State);
        }
        if packet.len() + qmap::HEADER_LEN + 3 > TX_BUFFER_LEN {
            return Err(Error::Length);
        }
        if self.tx.posted >= self.tx.count {
            return Err(Error::NoMemory);
        }
        let slot = self.tx.next;
        let buffer = self.tx.buffer(slot);
        let need = {
            let bytes = self.arena.slice(buffer);
            qmap::encode(crate::link::MUX_ID, packet, bytes)?
        };
        let i = index(Name::ApModemTx);
        let at = self.channels[i].tre.index;
        // Linux passes `bei = toward_ipa` for the last TRE, which for a TX
        // channel means "do not raise the completion interrupt for this one".
        self.write_tre(i, at, Tre::transfer(buffer.iova, need as u16, true, true));
        let count = self.channels[i].tre.count;
        self.channels[i].tre.index = (at + 1) % count;
        self.tx.next = (slot + 1) % self.tx.count;
        self.tx.posted += 1;
        self.ring_doorbell(i);
        self.counters.tx_packets += 1;
        self.counters.tx_bytes += packet.len() as u32;
        Ok(())
    }

    /// The link generation current buffers belong to. The service sets it when
    /// its bearer comes up, before `start_modem`; a completion for a buffer
    /// posted under an older generation is dropped, never delivered as current.
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// Where a completion could not be correlated: the device is quarantined and
    /// nothing more crosses the link until it is set up afresh.
    pub const fn quarantined(&self) -> Option<&'static str> {
        self.quarantined
    }

    /// Stop using the device: a completion did not name a transfer this driver
    /// posted, so its model of the ring cannot be trusted and no buffer it holds
    /// may be recycled.
    fn quarantine(&mut self, endpoint: &'static str, error: Error) -> Error {
        self.quarantined = Some(endpoint);
        self.counters.correlation_failures += 1;
        error
    }

    /// Check that a completion names the transfer the hardware was given next:
    /// the channel it belongs to and the transfer-ring slot of the oldest
    /// outstanding transfer. Linux correlates the same way, by TRE address
    /// (`gsi_event_trans`, `gsi.c` L1436-1458).
    ///
    /// Returns the slot and, for a receive endpoint, the buffer in it.
    fn correlate(&mut self, i: usize, event: &Event) -> Result<(u32, Buffer)> {
        let data = &endpoint::DATA[i];
        let channel = self.channels[i];
        if u32::from(event.chid) != data.channel_id {
            return Err(self.quarantine(data.name_str(), Error::Correlation));
        }
        let slot = channel.out % channel.tre.count;
        let expected = channel.tre.iova + u64::from(slot) * u64::from(g::RING_ELEMENT_SIZE);
        // The hardware records the low 32 bits of the transfer element's address.
        if event.xfer_ptr as u32 != expected as u32 {
            return Err(self.quarantine(data.name_str(), Error::Correlation));
        }
        let buffer = match data.name {
            Name::ApModemRx => self.rx.buffer(self.rx.out),
            Name::ApLanRx => self.exc.buffer(self.exc.out),
            _ => Buffer { iova: 0, offset: 0, len: 0 },
        };
        Ok((slot, buffer))
    }

    /// Drain what arrived, handing each received IP packet to `deliver`.
    ///
    /// A packet reaches `deliver` only when its completion names the transfer
    /// this driver posted, its length fits the buffer that transfer points at,
    /// and the buffer was posted under the current link generation. Anything
    /// else is dropped and counted; a completion that names no transfer of ours
    /// quarantines the device instead, because from then on this driver cannot
    /// tell which buffers the hardware still holds.
    pub fn poll<F>(&mut self, mut deliver: F) -> Result<Polled>
    where
        F: FnMut(&[u8]) -> Result<()>,
    {
        if self.phase != Phase::Running {
            return Err(Error::State);
        }
        if let Some(endpoint) = self.quarantined {
            let _ = endpoint;
            return Err(Error::State);
        }
        let mut polled = Polled::default();

        // Transmit completions free their buffers, in order.
        let tx = index(Name::ApModemTx);
        let (events, list) = self.collect_events(tx)?;
        for event in list.iter().take(events as usize) {
            let (slot, _) = self.correlate(tx, event)?;
            let count = self.channels[tx].tre.count;
            self.channels[tx].out = (slot + 1) % count;
            self.tx.posted = self.tx.posted.saturating_sub(1);
            polled.tx_completions += 1;
        }
        self.counters.tx_completions += polled.tx_completions;

        // Exception traffic: counted and dropped, never delivered.
        let exception = index(Name::ApLanRx);
        let (events, list) = self.collect_events(exception)?;
        for event in list.iter().take(events as usize) {
            let (slot, buffer) = self.correlate(exception, event)?;
            if event.len as usize > buffer.len {
                // The device says it wrote past the buffer the transfer named.
                return Err(self.quarantine("lan-rx", Error::Correlation));
            }
            polled.exceptions += 1;
            self.counters.exceptions += 1;
            // The completion proves the hardware is done with this buffer.
            self.recycle(exception, RxPool::Exception, slot, buffer, &mut polled);
        }
        if events != 0 {
            self.ring_doorbell(exception);
        }

        // Modem RX: deaggregate every event's QMAP frames.
        let modem = index(Name::ApModemRx);
        let (events, list) = self.collect_events(modem)?;
        for event in list.iter().take(events as usize) {
            let (slot, buffer) = self.correlate(modem, event)?;
            let len = event.len as usize;
            if len > buffer.len {
                // The transfer names this buffer but claims more bytes than it
                // can hold: the extent is not proven, so nothing is read.
                return Err(self.quarantine("modem-rx", Error::Correlation));
            }
            let current = self.rx.generation == self.generation;
            if !current {
                self.counters.stale_completions += 1;
                polled.dropped += 1;
            } else if len < qmap::HEADER_LEN {
                // A correlated but runt completion: nothing to read.
                self.counters.dropped += 1;
                polled.dropped += 1;
            } else {
                polled.aggregations += 1;
                let mtu = crate::link::MTU as usize;
                let mut dropped = 0u32;
                let mut stats = qmap::Summary::default();
                {
                    let bytes = self.arena.bytes(buffer.offset, len);
                    match qmap::decode(bytes, |frame| {
                        if frame.mux_id != crate::link::MUX_ID {
                            dropped += 1;
                            return Ok(());
                        }
                        if qmap::ip_family(frame.payload, mtu) != Ok(4) {
                            dropped += 1;
                            return Ok(());
                        }
                        self.counters.rx_packets += 1;
                        self.counters.rx_bytes += frame.payload.len() as u32;
                        polled.packets += 1;
                        deliver(frame.payload)
                    }) {
                        Ok(summary) => stats = summary,
                        // A malformed aggregation is one counted drop, not a
                        // failure of the link.
                        Err(_) => dropped += 1,
                    }
                }
                polled.commands += stats.commands;
                polled.dropped += dropped;
                self.counters.dropped += dropped;
            }
            self.recycle(modem, RxPool::Modem, slot, buffer, &mut polled);
        }
        if events != 0 {
            self.ring_doorbell(modem);
        }

        // Records of anything the GSI hardware logged.
        let log = self.grd(&gr::ERROR_LOG);
        if log != 0 {
            self.counters.gsi_errors += 1;
            if self.counters.gsi_error.is_none() {
                self.counters.gsi_error = Some(g::ErrorLog::from_value(log));
            }
            self.gwr(&gr::ERROR_LOG_CLR, u32::MAX);
        }

        // IPA interrupt conditions: clear and count them.
        let pending = self.ird(&ir::IPA_IRQ_STTS);
        if pending != 0 {
            self.counters.ipa_interrupts += 1;
            self.iwr(&ir::IPA_IRQ_CLR, pending);
        }
        Ok(polled)
    }

    /// Put a completed receive buffer back after its completion, under the
    /// current generation.
    fn recycle(&mut self, i: usize, which: RxPool, slot: u32, buffer: Buffer, polled: &mut Polled) {
        let _ = polled;
        let len = buffer.len as u16;
        let at = self.post_rx(i, buffer, len);
        self.channels[i].out = at;
        match which {
            RxPool::Modem => {
                self.rx.out = (self.rx.out + 1) % self.rx.count;
                self.rx.generation = self.generation;
            }
            RxPool::Exception => {
                self.exc.out = (self.exc.out + 1) % self.exc.count;
                self.exc.generation = self.generation;
            }
        }
        let _ = slot;
    }
}

/// The most events one poll takes from a ring at a time.
pub const EVENT_BATCH: usize = 16;

fn table_region(filter: bool, ipv6: bool) -> (&'static mem::Region, &'static mem::Region) {
    let (plain, hashed) = match (filter, ipv6) {
        (true, false) => (mem::Id::V4Filter, mem::Id::V4FilterHashed),
        (true, true) => (mem::Id::V6Filter, mem::Id::V6FilterHashed),
        (false, false) => (mem::Id::V4Route, mem::Id::V4RouteHashed),
        (false, true) => (mem::Id::V6Route, mem::Id::V6RouteHashed),
    };
    (mem::find(plain), mem::find(hashed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dma::Arena;
    use crate::fake;
    use crate::hw::Delay;
    use alloc::rc::Rc;
    use alloc::vec;
    use core::cell::RefCell;

    /// A wait that does nothing: the fake completes commands at once.
    struct Now;
    impl Delay for Now {
        fn delay_us(&mut self, _micros: u32) {}
    }

    struct Harness {
        ipa: Rc<RefCell<fake::Ipa>>,
        gsi: Rc<RefCell<fake::Gsi>>,
        mem: Rc<RefCell<fake::LocalMem>>,
        driver: Driver<'static, Rc<RefCell<fake::Ipa>>, Rc<RefCell<fake::Gsi>>, Rc<RefCell<fake::LocalMem>>, Now>,
    }

    fn harness() -> Harness {
        let ipa = Rc::new(RefCell::new(fake::Ipa::new()));
        let gsi = Rc::new(RefCell::new(fake::Gsi::new()));
        let mem = Rc::new(RefCell::new(fake::LocalMem::new()));
        // Leaked on purpose: the driver borrows the arena for its lifetime and
        // these tests are short-lived.
        let bytes: &'static mut [u8] = alloc::boxed::Box::leak(vec![0u8; 256 << 10].into_boxed_slice());
        let arena = Arena::new(0x8000_0000, bytes).unwrap();
        let driver = Driver::new(ipa.clone(), gsi.clone(), mem.clone(), Now, arena).unwrap();
        Harness { ipa, gsi, mem, driver }
    }

    impl Harness {
        /// Replace the driver with a new one over a fresh arena, as a restarted
        /// process would see.
        fn restart(&mut self) {
            let bytes: &'static mut [u8] = alloc::boxed::Box::leak(vec![0u8; 256 << 10].into_boxed_slice());
            let arena = Arena::new(0x8000_0000, bytes).unwrap();
            self.driver = Driver::new(self.ipa.clone(), self.gsi.clone(), self.mem.clone(), Now, arena).unwrap();
        }
    }

    fn ipv4(len: usize) -> alloc::vec::Vec<u8> {
        let mut packet = vec![0u8; len];
        packet[0] = 0x45;
        let total = (len as u16).to_be_bytes();
        packet[2] = total[0];
        packet[3] = total[1];
        packet
    }

    #[test]
    fn setup_reaches_ready_with_every_channel_allocated() {
        let mut h = harness();
        h.driver.setup().unwrap();
        assert_eq!(h.driver.phase(), Phase::Ready);
        assert_eq!(h.driver.mem_offset(), 0);
        assert_eq!(h.driver.mem_size(), ipa::LOCAL_MEM_SIZE);
        for (i, data) in endpoint::DATA.iter().enumerate() {
            let expected = match data.name {
                // The command and exception endpoints are already started.
                Name::ApCommandTx | Name::ApLanRx => fake::CH_STARTED,
                _ => fake::CH_ALLOCATED,
            };
            assert_eq!(h.gsi.borrow().channel_state(data.channel_id), expected, "{:?} state", data.name);
            assert_eq!(h.gsi.borrow().event_state(i as u32), fake::EV_ALLOCATED);
        }
        // The command and exception channels run; the data channels do not yet.
        let command = index(Name::ApCommandTx);
        assert!(h.driver.channels[command].started);
        let exception = index(Name::ApLanRx);
        assert!(h.driver.channels[exception].started);
        assert!(!h.driver.channels[index(Name::ApModemTx)].started);
        // The canaries were placed.
        for region in mem::LAYOUT.iter() {
            for (offset, canary) in mem::canaries(region) {
                assert_eq!(h.mem.borrow_mut().read32(offset), canary);
            }
        }
        // Nothing has moved: no packets, only commands.
        assert_eq!(h.driver.counters.tx_packets, 0);
        assert_eq!(h.driver.counters.rx_packets, 0);
        assert!(h.driver.counters.commands >= 4, "GSI commands were issued");
    }

    #[test]
    fn setup_refuses_disabled_gsi() {
        let mut h = harness();
        h.gsi.borrow_mut().regs.set(gr::GSI_STATUS.offset, 0);
        assert_eq!(h.driver.setup(), Err(Error::Hardware));
        assert_eq!(h.driver.phase(), Phase::New);
    }

    #[test]
    fn setup_refuses_a_shared_memory_base_that_does_not_fit() {
        let mut h = harness();
        h.ipa.borrow_mut().set_mem_offset(0x1000);
        assert_eq!(h.driver.setup(), Err(Error::Layout));
    }

    #[test]
    fn setup_refuses_hardware_without_the_endpoints() {
        let mut h = harness();
        // Producers (RX) start at 8 but only extend to 12, so endpoint 10 is
        // gone; endpoint 9 still exists.
        let flavor = ir::FLAVOR_0.encode(ir::flavor_0::MAX_PIPES, 12)
            | ir::FLAVOR_0.encode(ir::flavor_0::MAX_CONS_PIPES, 8)
            | ir::FLAVOR_0.encode(ir::flavor_0::MAX_PROD_PIPES, 4)
            | ir::FLAVOR_0.encode(ir::flavor_0::PROD_LOWEST, 8);
        h.ipa.borrow_mut().regs.set(ir::FLAVOR_0.offset, flavor);
        assert_eq!(h.driver.setup(), Err(Error::Hardware));
    }

    #[test]
    fn packets_need_the_modem_to_be_up() {
        let mut h = harness();
        h.driver.setup().unwrap();
        assert_eq!(h.driver.transmit(&ipv4(60)), Err(Error::State));
        let mut sink = |_: &[u8]| Ok(());
        assert_eq!(h.driver.poll(&mut sink), Err(Error::State));
    }

    #[test]
    fn transmit_frames_a_qmap_packet_and_rings_the_doorbell() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        assert_eq!(h.driver.phase(), Phase::Running);
        let packet = ipv4(61);
        h.driver.transmit(&packet).unwrap();
        assert_eq!(h.driver.counters.tx_packets, 1);
        assert_eq!(h.driver.counters.tx_bytes, 61);

        // The TRE the hardware got: one transfer of the framed length to the
        // first transmit buffer.
        let i = index(Name::ApModemTx);
        let ring = h.driver.channels[i].tre;
        let index_value = (ring.index + ring.count - 1) % ring.count;
        let at = ring.offset + index_value as usize * g::RING_ELEMENT_SIZE as usize;
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(h.driver.arena.bytes(at, 16));
        let tre = Tre::from_bytes(&bytes);
        let buffer = h.driver.tx.buffer(0);
        assert_eq!(tre.addr, buffer.iova);
        assert_eq!(tre.len_opcode as usize, 4 + 64, "header + 61 bytes + 3 pad");
        assert_eq!(tre.flags >> 16 & 0xff, g::TRE_TYPE_XFER);
        assert!(tre.is_last());

        // The buffer holds the QMAP v1 header and the packet.
        let framed = h.driver.arena.bytes(buffer.offset, 4 + 64);
        assert_eq!(&framed[..4], &[3, crate::link::MUX_ID, 0, 64]);
        assert_eq!(&framed[4..65], &packet[..]);
    }

    #[test]
    fn a_received_aggregation_is_deaggregated_and_republished() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        let buffer = h.driver.rx.buffer(0);
        // Two frames in one aggregation, the second on another mux id.
        let first = ipv4(60);
        let second = ipv4(40);
        let mut aggregate = [0u8; 256];
        let a = qmap::encode(crate::link::MUX_ID, &first, &mut aggregate).unwrap();
        let b = qmap::encode(7, &second, &mut aggregate[a..]).unwrap();
        let len = a + b;
        h.driver.arena.slice(buffer)[..len].copy_from_slice(&aggregate[..len]);
        complete_rx(&mut h, modem, len as u16);

        let mut delivered = alloc::vec::Vec::new();
        let polled = h
            .driver
            .poll(|packet: &[u8]| {
                delivered.push(packet.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(delivered.len(), 1, "the other mux id is not ours");
        assert_eq!(delivered[0], first);
        assert_eq!(polled.packets, 1);
        assert_eq!(polled.dropped, 1);
        assert_eq!(h.driver.counters.rx_packets, 1);
        // The buffer was put back: one more outstanding RX buffer than before.
        assert_eq!(h.driver.rx.posted, RX_BUFFERS);
    }

    #[test]
    fn a_malformed_aggregation_is_a_counted_drop() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        let buffer = h.driver.rx.buffer(0);
        // A header whose length runs past the transferred bytes.
        h.driver.arena.slice(buffer)[..8].copy_from_slice(&[0, 1, 0xff, 0xff, 0, 0, 0, 0]);
        complete_rx(&mut h, modem, 8);
        let polled = h.driver.poll(|_: &[u8]| Ok(())).unwrap();
        assert_eq!(polled.packets, 0);
        assert_eq!(polled.dropped, 1);
        assert_eq!(h.driver.counters.dropped, 1);
    }

    #[test]
    fn exception_events_are_counted_and_dropped() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        let exception = index(Name::ApLanRx);
        complete_rx(&mut h, exception, 512);
        let polled = h.driver.poll(|_: &[u8]| Ok(())).unwrap();
        assert_eq!(polled.exceptions, 1);
        assert_eq!(polled.packets, 0);
        assert_eq!(h.driver.counters.exceptions, 1);
    }

    #[test]
    fn a_transmit_completion_frees_its_buffer() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        h.driver.transmit(&ipv4(40)).unwrap();
        assert_eq!(h.driver.tx.posted, 1);
        // The hardware signals the transfer with an event on the TX channel's
        // event ring.
        let tx = index(Name::ApModemTx);
        complete_tx(&mut h, tx);
        let polled = h.driver.poll(|_: &[u8]| Ok(())).unwrap();
        assert_eq!(polled.tx_completions, 1);
        assert_eq!(h.driver.tx.posted, 0);
        // Those buffers being full is a bounded refusal, not a panic.
        for _ in 0..TX_BUFFERS {
            h.driver.transmit(&ipv4(40)).unwrap();
        }
        assert_eq!(h.driver.transmit(&ipv4(40)), Err(Error::NoMemory));
    }

    #[test]
    fn stop_verifies_the_canaries_and_allows_a_restart() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        h.driver.transmit(&ipv4(60)).unwrap();
        h.driver.stop().unwrap();
        assert_eq!(h.driver.phase(), Phase::Stopped);
        for data in endpoint::DATA.iter() {
            assert_eq!(h.gsi.borrow().channel_state(data.channel_id), fake::CH_NOT_ALLOCATED);
        }
        // A rebuilt driver gets a fresh arena (the platform remaps it) and the
        // same register windows, and can set up again: the restart contract.
        h.restart();
        h.driver.setup().unwrap();
        assert_eq!(h.driver.phase(), Phase::Ready);
    }

    #[test]
    fn a_clobbered_canary_is_reported() {
        let mut h = harness();
        h.driver.setup().unwrap();
        let region = mem::find(mem::Id::V4Route);
        h.mem.borrow_mut().write32(region.canary_offset(), 0);
        assert_eq!(h.driver.stop(), Err(Error::Canary));
    }

    #[test]
    fn a_completion_that_names_no_transfer_of_ours_quarantines_the_device() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.set_generation(1);
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        // A completion naming something this driver never posted.
        inject(&mut h, modem, 0x1234_5678, 64, endpoint::DATA[modem].channel_id as u8);
        assert_eq!(h.driver.poll(|_: &[u8]| Ok(())), Err(Error::Correlation));
        assert_eq!(h.driver.quarantined(), Some("ap-modem-rx"));
        assert_eq!(h.driver.counters.correlation_failures, 1);
        // Nothing is recycled, and nothing else crosses the link.
        assert_eq!(h.driver.rx.posted, RX_BUFFERS);
        assert_eq!(h.driver.poll(|_: &[u8]| Ok(())), Err(Error::State));
        assert_eq!(h.driver.transmit(&ipv4(60)), Err(Error::State));
    }

    #[test]
    fn a_completion_for_a_later_transfer_is_quarantined_too() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.set_generation(1);
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        // The second outstanding transfer, when the first is what must complete.
        let second = posted_tre(&h, modem, 1) + g::RING_ELEMENT_SIZE as u64;
        inject(&mut h, modem, second, 64, 10);
        assert_eq!(h.driver.poll(|_: &[u8]| Ok(())), Err(Error::Correlation));
    }

    #[test]
    fn a_completion_from_the_wrong_channel_is_quarantined() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.set_generation(1);
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        complete_tx(&mut h, index(Name::ApModemTx));
        // The transmit completion arrives on the receive channel's ring.
        let tx = index(Name::ApModemTx);
        let slot = h.driver.channels[tx].out % h.driver.channels[tx].tre.count;
        let tre = h.driver.channels[tx].tre.iova + u64::from(slot) * g::RING_ELEMENT_SIZE as u64;
        inject(&mut h, modem, tre, 64, 3);
        assert_eq!(h.driver.poll(|_: &[u8]| Ok(())), Err(Error::Correlation));
        assert_eq!(h.driver.quarantined(), Some("ap-modem-rx"));
    }

    #[test]
    fn a_completion_claiming_more_than_its_buffer_holds_is_quarantined() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.set_generation(1);
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        // The transfer is ours, but the length is beyond the extent it named.
        let tre = posted_tre(&h, modem, 0);
        inject(&mut h, modem, tre, (RX_BUFFER_LEN + 1) as u16, 10);
        assert_eq!(h.driver.poll(|_: &[u8]| Ok(())), Err(Error::Correlation));
    }

    #[test]
    fn a_completion_from_an_older_link_generation_is_dropped_not_delivered() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.set_generation(1);
        h.driver.start_modem().unwrap();
        let modem = index(Name::ApModemRx);
        let buffer = h.driver.rx.buffer(h.driver.rx.out);
        let packet = ipv4(60);
        let mut aggregate = [0u8; 256];
        let len = qmap::encode(crate::link::MUX_ID, &packet, &mut aggregate).unwrap();
        h.driver.arena.slice(buffer)[..len].copy_from_slice(&aggregate[..len]);
        // The bearer has moved on since these buffers were posted.
        h.driver.set_generation(2);
        complete_rx(&mut h, modem, len as u16);
        let mut delivered = 0;
        let polled = h
            .driver
            .poll(|_: &[u8]| {
                delivered += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(delivered, 0, "an old generation's packet is never current");
        assert_eq!(polled.packets, 0);
        assert_eq!(h.driver.counters.stale_completions, 1);
        // The completion proves the hardware is done, so the buffer is reused.
        assert_eq!(h.driver.rx.posted, RX_BUFFERS);
    }

    #[test]
    fn a_channel_that_will_not_stop_is_reported_and_the_rest_is_released() {
        let mut h = harness();
        h.driver.setup().unwrap();
        h.driver.start_modem().unwrap();
        // The hardware reports every stop as still in progress.
        h.gsi.borrow_mut().stuck_stop = true;
        assert_eq!(h.driver.stop(), Err(Error::Hardware));
        assert_eq!(h.driver.phase(), Phase::Stopped);
        // Whatever could be deallocated was.
        for data in endpoint::DATA.iter() {
            assert_eq!(h.gsi.borrow().channel_state(data.channel_id), fake::CH_NOT_ALLOCATED, "{:?}", data.name);
        }
        // A second stop does not issue commands against objects that are gone.
        assert_eq!(h.driver.stop(), Ok(()));
    }

    /// Put one completion in a channel's event ring, naming the transfer the
    /// driver posted oldest, as the hardware does, and move its index.
    fn complete_rx(h: &mut Harness, i: usize, len: u16) {
        let slot = h.driver.channels[i].out % h.driver.channels[i].tre.count;
        let tre = h.driver.channels[i].tre.iova + u64::from(slot) * g::RING_ELEMENT_SIZE as u64;
        inject(h, i, tre, len, endpoint::DATA[i].channel_id as u8);
    }

    fn complete_tx(h: &mut Harness, i: usize) {
        let slot = h.driver.channels[i].out % h.driver.channels[i].tre.count;
        let tre = h.driver.channels[i].tre.iova + u64::from(slot) * g::RING_ELEMENT_SIZE as u64;
        inject(h, i, tre, 64, endpoint::DATA[i].channel_id as u8);
    }

    /// One event naming `xfer` on channel id `chid`.
    fn inject(h: &mut Harness, i: usize, xfer: u64, len: u16, chid: u8) {
        let channel = h.driver.channels[i];
        let index = channel.evt.index;
        let at = channel.evt.offset + (index % channel.evt.count) as usize * g::RING_ELEMENT_SIZE as usize;
        let mut event = [0u8; 16];
        event[0..8].copy_from_slice(&xfer.to_le_bytes());
        event[8..10].copy_from_slice(&len.to_le_bytes());
        event[15] = chid;
        h.driver.arena.slice(Buffer { iova: channel.evt.iova, offset: at, len: 16 }).copy_from_slice(&event);
        let next = channel.evt.iova + ((index + 1) % channel.evt.count) as u64 * g::RING_ELEMENT_SIZE as u64;
        let evt_ring_id = channel.evt_ring_id;
        h.gsi.borrow_mut().set_event_index(evt_ring_id, next);
    }

    /// The transfer address of the slot the driver posted oldest on a channel.
    fn posted_tre(h: &Harness, i: usize, back: u32) -> u64 {
        let channel = h.driver.channels[i];
        let slot = (channel.out + channel.tre.count - back) % channel.tre.count;
        channel.tre.iova + u64::from(slot) * g::RING_ELEMENT_SIZE as u64
    }
}
