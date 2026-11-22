//! GSI v1.3 (the copy engine inside SDM845's IPA): rings, transfer elements,
//! event elements, command opcodes and the register values Linux programs.
//!
//! Everything here is pure arithmetic and encoding. Values and constants are
//! from Linux v6.12: `gsi.c`, `gsi_reg.h`, `gsi_trans.c`, `gsi_reg-v3.5.1.c`.

use crate::reg::gsi as r;

/// Bytes per ring element: a TRE and an event element are both 16 bytes
/// (`gsi_private.h` L17, `gsi.c` L103-111).
pub const RING_ELEMENT_SIZE: u32 = 16;

/// `GSI_CHANNEL_COUNT_MAX` and `GSI_EVT_RING_COUNT_MAX` (`gsi.h` L14-15).
pub const CHANNEL_COUNT_MAX: u32 = 28;
pub const EVT_RING_COUNT_MAX: u32 = 28;

/// `GSI_CMD_TIMEOUT` in microseconds (`gsi.c` L91).
pub const CMD_TIMEOUT_US: u32 = 50_000;
/// How often the driver re-reads hardware state while a command completes.
pub const CMD_POLL_US: u32 = 500;
/// `GSI_CHANNEL_STOP_RETRIES` (`gsi.c` L93).
pub const CHANNEL_STOP_RETRIES: u32 = 10;
/// `GSI_EVT_RING_INT_MODT`: one tick of the 32 kHz clock, 32 (`gsi.c` L89).
pub const EVT_RING_INT_MODT: u32 = 32;
/// `GSI_TLV_MAX` (`gsi.h` L17), the bound on a channel's TRE FIFO depth.
pub const TLV_MAX: u32 = 64;

/// Execution environment IDs (`ipa_version.h` L52-57).
pub const EE_AP: u32 = 0;
pub const EE_MODEM: u32 = 1;

/// `GSI_RING_ELEMENT_SIZE` is what the ELEMENT_SIZE register fields hold.
const ELEMENT_SIZE_FIELD: u32 = RING_ELEMENT_SIZE;

/// GSI channel states (`gsi.h` L75-84).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelState {
    NotAllocated,
    Allocated,
    Started,
    Stopped,
    StopInProc,
    Error,
}

impl ChannelState {
    /// The state a raw CHSTATE field holds, if it is one Linux knows.
    pub const fn from_raw(value: u32) -> Option<Self> {
        Some(match value {
            0x0 => Self::NotAllocated,
            0x1 => Self::Allocated,
            0x2 => Self::Started,
            0x3 => Self::Stopped,
            0x4 => Self::StopInProc,
            0xf => Self::Error,
            _ => return None,
        })
    }
}

/// GSI event ring states (`gsi.h` L110-114).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvtRingState {
    NotAllocated,
    Allocated,
    Error,
}

impl EvtRingState {
    pub const fn from_raw(value: u32) -> Option<Self> {
        Some(match value {
            0x0 => Self::NotAllocated,
            0x1 => Self::Allocated,
            0xf => Self::Error,
            _ => return None,
        })
    }
}

/// CH_CMD opcodes (`gsi_reg.h` L188-196).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ChCmd {
    Allocate = 0x0,
    Start = 0x1,
    Stop = 0x2,
    Reset = 0x9,
    DeAlloc = 0xa,
    DbStop = 0xb,
}

/// EV_CH_CMD opcodes (`gsi_reg.h` L204-209).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum EvtCmd {
    Allocate = 0x0,
    Reset = 0x9,
    DeAlloc = 0xa,
}

/// GENERIC_CMD opcodes (`gsi_reg.h` L218-225). Only the modem channel commands
/// are issued generically, and those channels are not ours to start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum GenericCmd {
    HaltChannel = 0x1,
    AllocateChannel = 0x2,
}

/// An entry in a channel ring, `struct gsi_tre` (`gsi_trans.c` L74-79).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tre {
    pub addr: u64,
    /// A transfer length in bytes, or an immediate command opcode.
    pub len_opcode: u16,
    pub flags: u32,
}

/// `enum gsi_tre_type` (`gsi_trans.c` L68-71).
pub const TRE_TYPE_XFER: u32 = 0x2;
pub const TRE_TYPE_IMMD_CMD: u32 = 0x3;

/// TRE flag masks in CPU byte order (`gsi_trans.c` L81-85).
pub const TRE_FLAG_CHAIN: u32 = 1 << 0;
pub const TRE_FLAG_IEOT: u32 = 1 << 9;
pub const TRE_FLAG_BEI: u32 = 1 << 10;
pub const TRE_FLAG_TYPE_MASK: u32 = 0xff << 16;

impl Tre {
    /// A transfer element: `len` bytes at `addr`.
    ///
    /// `last` marks the final element of a transaction (it raises the
    /// completion interrupt); `bei` suppresses that interrupt for outbound
    /// commands, which is how Linux acknowledges immediate commands
    /// (`gsi_tre_flags`, `gsi_trans.c` L494-514).
    pub const fn transfer(addr: u64, len: u16, last: bool, bei: bool) -> Self {
        let mut flags = TRE_TYPE_XFER << 16;
        if last {
            flags |= TRE_FLAG_IEOT;
            if bei {
                flags |= TRE_FLAG_BEI;
            }
        } else {
            flags |= TRE_FLAG_CHAIN;
        }
        Self { addr, len_opcode: len, flags }
    }

    /// An immediate command element: `opcode` with a payload at `addr`.
    pub const fn command(addr: u64, opcode: u16, bei: bool) -> Self {
        let mut flags = TRE_TYPE_IMMD_CMD << 16;
        flags |= TRE_FLAG_IEOT;
        if bei {
            flags |= TRE_FLAG_BEI;
        }
        Self { addr, len_opcode: opcode, flags }
    }

    /// The element's 16 bytes, little endian as the hardware reads them.
    pub fn to_bytes(self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0..8].copy_from_slice(&self.addr.to_le_bytes());
        b[8..10].copy_from_slice(&self.len_opcode.to_le_bytes());
        // b[10..12] is reserved, zero.
        b[12..16].copy_from_slice(&self.flags.to_le_bytes());
        b
    }

    /// An element read back from a ring (used by the fake device and tests).
    pub fn from_bytes(b: &[u8; 16]) -> Self {
        Self {
            addr: u64::from_le_bytes(b[0..8].try_into().unwrap()),
            len_opcode: u16::from_le_bytes([b[8], b[9]]),
            flags: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        }
    }

    /// Whether this element ends a transaction.
    pub const fn is_last(&self) -> bool {
        self.flags & TRE_FLAG_IEOT != 0
    }
}

/// An entry in an event ring, `struct gsi_event` (`gsi.c` L103-111).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Event {
    pub xfer_ptr: u64,
    /// Bytes transferred into the buffer (RX) for a DMA_FROM_DEVICE event.
    pub len: u16,
    pub code: u8,
    pub kind: u8,
    pub chid: u8,
}

impl Event {
    /// Decode one ring element.
    pub fn from_bytes(b: &[u8; 16]) -> Self {
        Self {
            xfer_ptr: u64::from_le_bytes(b[0..8].try_into().unwrap()),
            len: u16::from_le_bytes([b[8], b[9]]),
            code: b[11],
            kind: b[14],
            chid: b[15],
        }
    }
}

/// The address of ring entry `index` given the ring's base IOVA (`gsi_ring_addr`,
/// `gsi.c` L369-372). Indices are taken modulo the ring count by the caller.
pub const fn element_addr(iova: u64, index: u32) -> u64 {
    iova + index as u64 * RING_ELEMENT_SIZE as u64
}

/// CH_C_CNTXT_0 for an AP channel: GPI protocol, direction, event ring, element
/// size (`gsi_channel_program`, `gsi.c` L823-860).
///
/// CH_EE is zero (GSI_EE_AP) and CHID is not part of the context on this
/// version; Linux leaves both clear and the hardware derives them from the
/// register instance.
pub fn ch_c_cntxt_0(toward_ipa: bool, evt_ring_id: u32) -> u32 {
    let reg = &r::CH_C_CNTXT_0;
    let mut val = reg.encode(r::ch_c_cntxt_0::CHTYPE_PROTOCOL, GSI_CHANNEL_TYPE_GPI);
    if toward_ipa {
        val |= reg.bit(r::ch_c_cntxt_0::CHTYPE_DIR);
    }
    val |= reg.encode(r::ch_c_cntxt_0::ERINDEX, evt_ring_id);
    val |= reg.encode(r::ch_c_cntxt_0::ELEMENT_SIZE, ELEMENT_SIZE_FIELD);
    val
}

/// CH_C_CNTXT_1: the ring length in bytes (`gsi.c` L862-865).
pub fn ch_c_cntxt_1(ring_count: u32) -> u32 {
    r::CH_C_CNTXT_1.encode(r::ch_c_cntxt_1::CH_R_LENGTH, ring_count * RING_ELEMENT_SIZE)
}

/// CH_C_QOS: weighted round robin weight, max prefetch and the doorbell engine
/// (`gsi.c` L877-902).
///
/// The command channel is given the lowest weight so data traffic wins, and
/// (before IPA v4.0, which is our case) the doorbell engine is enabled on the
/// channels the AP starts. Linux passes `doorbell = true` when it programs a
/// channel at setup, which is every AP channel.
pub fn ch_c_qos(command: bool) -> u32 {
    let reg = &r::CH_C_QOS;
    let weight = if command { reg.field_max(r::ch_c_qos::WRR_WEIGHT) } else { 0 };
    let mut val = reg.encode(r::ch_c_qos::WRR_WEIGHT, weight);
    // MAX_PREFETCH stays 0: one segment.
    val |= reg.bit(r::ch_c_qos::USE_DB_ENG);
    val
}

/// The four GPI scratch words for a channel (`union gsi_channel_scratch`,
/// `gsi.c` L118-137, L904-923).
///
/// `max_outstanding_tre` limits the TREs a single transaction may carry, in
/// bytes; the threshold at which the hardware updates the channel doorbell is
/// two TREs. Only the low half of the fourth word is ours: the upper half must
/// be preserved from the hardware (Linux reads, masks and rewrites it).
pub struct Scratch {
    pub word1: u32,
    pub word2: u32,
    pub word3: u32,
    pub word4_low: u32,
}

pub fn channel_scratch(trans_tre_max: u32) -> Scratch {
    // struct gsi_channel_scratch_gpi: reserved1 u64, reserved2 u16,
    // max_outstanding_tre u16, reserved3 u16, outstanding_threshold u16.
    let max_tre = (trans_tre_max * RING_ELEMENT_SIZE) as u16;
    let threshold = (2 * RING_ELEMENT_SIZE) as u16;
    Scratch { word1: 0, word2: 0, word3: max_tre as u32, word4_low: threshold as u32 }
}

/// EV_CH_E_CNTXT_0 for an event ring: GPI protocol, EE 0, interrupt type, and
/// the element size (`gsi_evt_ring_program`, `gsi.c` L716-770).
pub fn ev_ch_e_cntxt_0() -> u32 {
    let reg = &r::EV_CH_E_CNTXT_0;
    let mut val = reg.encode(r::ev_ch_e_cntxt_0::EV_CHTYPE, GSI_CHANNEL_TYPE_GPI);
    // EV_EE is 0 (GSI_EE_AP).
    val |= reg.bit(r::ev_ch_e_cntxt_0::EV_INTYPE);
    val |= reg.encode(r::ev_ch_e_cntxt_0::EV_ELEMENT_SIZE, ELEMENT_SIZE_FIELD);
    val
}

/// EV_CH_E_CNTXT_1: the event ring length in bytes.
pub fn ev_ch_e_cntxt_1(ring_count: u32) -> u32 {
    r::EV_CH_E_CNTXT_1.encode(r::ev_ch_e_cntxt_1::R_LENGTH, ring_count * RING_ELEMENT_SIZE)
}

/// EV_CH_E_CNTXT_8: interrupt moderation, one tick of the 32 kHz clock taken
/// from the channel (`gsi.c` L748-753).
pub fn ev_ch_e_cntxt_8() -> u32 {
    let reg = &r::EV_CH_E_CNTXT_8;
    let mut val = reg.encode(r::ev_ch_e_cntxt_8::EV_MODT, EVT_RING_INT_MODT);
    val |= reg.encode(r::ev_ch_e_cntxt_8::EV_MODC, 1);
    // EV_MOD_CNT is 0: no counter-based coalescing.
    val
}

/// `CHTYPE_PROTOCOL` value GPI (`gsi_reg.h` L133-143).
pub const GSI_CHANNEL_TYPE_GPI: u32 = 0x2;

/// The doorbell value for a channel: the address of the next ring entry to be
/// filled, low 32 bits (`gsi_channel_doorbell`, `gsi.c` L1586-1600).
pub const fn doorbell_value(iova: u64, index: u32) -> u32 {
    (iova as u32).wrapping_add(index.wrapping_mul(RING_ELEMENT_SIZE))
}

/// The event doorbell value: the address of the entry *before* the next unused
/// one, since it reports the last event the AP has processed
/// (`gsi_evt_ring_doorbell`, `gsi.c` L702-714).
pub const fn evt_doorbell_value(iova: u64, index: u32, count: u32) -> u32 {
    let last = index.wrapping_sub(1) % count;
    (iova as u32).wrapping_add(last.wrapping_mul(RING_ELEMENT_SIZE))
}

/// GSI interrupt type bits (`gsi_reg.h` L287-300).
pub const IRQ_TYPE_CH_CTRL: u32 = 1 << 0;
pub const IRQ_TYPE_EV_CTRL: u32 = 1 << 1;
pub const IRQ_TYPE_GLOB_EE: u32 = 1 << 2;
pub const IRQ_TYPE_IEOB: u32 = 1 << 3;
pub const IRQ_TYPE_GENERAL: u32 = 1 << 6;

/// Global and general interrupt bits Linux enables (`gsi_irq_enable`,
/// `gsi.c` L319-345; `gsi_reg.h` L302-331).
pub const GLOB_ERROR_INT: u32 = 1 << 0;
pub const GSI_BUS_ERROR: u32 = 1 << 1;
pub const GSI_CMD_FIFO_OVRFLOW: u32 = 1 << 2;
pub const GSI_MCS_STACK_OVRFLOW: u32 = 1 << 3;

/// Error log fields worth reporting from the session (`gsi_reg.h` L333-364).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ErrorLog {
    pub code: u32,
    pub kind: u32,
    pub ee: u32,
    pub virt_idx: u32,
    pub args: [u32; 3],
}

impl ErrorLog {
    /// Decode one ERROR_LOG value. A zero value means "no error logged".
    pub fn from_value(value: u32) -> Self {
        let reg = &r::ERROR_LOG;
        Self {
            code: reg.decode(r::error_log::ERR_CODE, value),
            kind: reg.decode(r::error_log::ERR_TYPE, value),
            ee: reg.decode(r::error_log::ERR_EE, value),
            virt_idx: reg.decode(r::error_log::ERR_VIRT_IDX, value),
            args: [
                reg.decode(r::error_log::ERR_ARG1, value),
                reg.decode(r::error_log::ERR_ARG2, value),
                reg.decode(r::error_log::ERR_ARG3, value),
            ],
        }
    }
}
