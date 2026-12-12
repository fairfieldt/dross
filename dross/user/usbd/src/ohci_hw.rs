//! OHCI (USB 1.1) registers, descriptor encodings and the rules the engine follows, with no hardware access, so
//! that the host tests cover them. From the Open Host Controller Interface Specification 1.0a, checked against
//! Linux 5619b098e2fb `drivers/usb/host/ohci.h`, `ohci-q.c` (`td_fill`, `td_submit_urb`, `balance`, `ed_halted`)
//! and `ohci-hub.c` (`root_port_reset`). No Linux code is copied (PROVENANCE.md).

/// Operational registers, as offsets into the controller's memory BAR.
pub mod reg {
    pub const REVISION: usize = 0x00;
    pub const CONTROL: usize = 0x04;
    pub const COMMAND_STATUS: usize = 0x08;
    pub const INTERRUPT_STATUS: usize = 0x0c;
    pub const INTERRUPT_ENABLE: usize = 0x10;
    pub const INTERRUPT_DISABLE: usize = 0x14;
    pub const HCCA: usize = 0x18;
    pub const PERIOD_CURRENT_ED: usize = 0x1c;
    pub const CONTROL_HEAD_ED: usize = 0x20;
    pub const CONTROL_CURRENT_ED: usize = 0x24;
    pub const BULK_HEAD_ED: usize = 0x28;
    pub const BULK_CURRENT_ED: usize = 0x2c;
    pub const DONE_HEAD: usize = 0x30;
    pub const FM_INTERVAL: usize = 0x34;
    pub const FM_REMAINING: usize = 0x38;
    pub const FM_NUMBER: usize = 0x3c;
    pub const PERIODIC_START: usize = 0x40;
    pub const LS_THRESHOLD: usize = 0x44;
    pub const RH_DESCRIPTOR_A: usize = 0x48;
    pub const RH_DESCRIPTOR_B: usize = 0x4c;
    pub const RH_STATUS: usize = 0x50;
    /// Port `n` (from 1) is at `RH_PORT_STATUS + 4 * (n - 1)`.
    pub const RH_PORT_STATUS: usize = 0x54;
    /// The legacy support interface (OHCI 1.0a appendix B), present when HcRevision's bit 8 is set: the BIOS's
    /// keyboard emulation. Only touched when the revision says it is there; QEMU's register window ends at 0x100.
    pub const HCE_CONTROL: usize = 0x100;
    pub const HCE_INPUT: usize = 0x104;
    pub const HCE_OUTPUT: usize = 0x108;
    pub const HCE_STATUS: usize = 0x10c;
}

/// HcRevision: the legacy support interface is implemented.
pub const REVISION_LEGACY: u32 = 1 << 8;

/// HcControl.
pub mod control {
    /// Control/bulk service ratio 4:1, as Linux sets it (`OHCI_CONTROL_INIT`).
    pub const CBSR: u32 = 3;
    pub const PLE: u32 = 1 << 2;
    pub const IE: u32 = 1 << 3;
    pub const CLE: u32 = 1 << 4;
    pub const BLE: u32 = 1 << 5;
    pub const HCFS: u32 = 3 << 6;
    pub const RESET: u32 = 0 << 6;
    pub const RESUME: u32 = 1 << 6;
    pub const OPERATIONAL: u32 = 2 << 6;
    pub const SUSPEND: u32 = 3 << 6;
    /// InterruptRouting: interrupts go to SMI, the BIOS's tag that it owns the controller.
    pub const IR: u32 = 1 << 8;
    pub const RWC: u32 = 1 << 9;
    pub const RWE: u32 = 1 << 10;
}

/// HcCommandStatus.
pub mod command {
    pub const HCR: u32 = 1 << 0;
    pub const CLF: u32 = 1 << 1;
    pub const BLF: u32 = 1 << 2;
    /// OwnershipChangeRequest: asks the BIOS's SMI handler to give the controller up.
    pub const OCR: u32 = 1 << 3;
}

/// HcInterruptStatus, HcInterruptEnable and HcInterruptDisable.
pub mod interrupt {
    pub const SO: u32 = 1 << 0;
    pub const WDH: u32 = 1 << 1;
    pub const SF: u32 = 1 << 2;
    pub const RD: u32 = 1 << 3;
    pub const UE: u32 = 1 << 4;
    pub const FNO: u32 = 1 << 5;
    pub const RHSC: u32 = 1 << 6;
    pub const OC: u32 = 1 << 30;
    pub const MIE: u32 = 1 << 31;
    /// Every source, MIE included: written to HcInterruptDisable, the controller can raise nothing.
    pub const ALL: u32 = SO | WDH | SF | RD | UE | FNO | RHSC | OC | MIE;
    /// What the driver runs with (Linux `OHCI_INTR_INIT`): done queue, root hub changes, errors, resume.
    pub const RUNNING: u32 = MIE | WDH | RHSC | UE | RD;
}

/// HcRhDescriptorA, HcRhStatus and HcRhPortStatus.
pub mod root {
    pub const A_NDP: u32 = 0xff;
    pub const A_PSM: u32 = 1 << 8;
    pub const A_NPS: u32 = 1 << 9;
    pub const A_OCPM: u32 = 1 << 11;
    pub const A_NOCP: u32 = 1 << 12;
    /// Power-on to power-good time, in 2 ms units.
    pub const A_POTPGT_SHIFT: u32 = 24;
    pub const B_PPCM_ALL: u32 = 0xffff_0000;
    pub const STATUS_LPSC: u32 = 1 << 16;
    pub const STATUS_DRWE: u32 = 1 << 15;
    pub const PORT_CCS: u32 = 1 << 0;
    pub const PORT_PES: u32 = 1 << 1;
    pub const PORT_PSS: u32 = 1 << 2;
    pub const PORT_POCI: u32 = 1 << 3;
    pub const PORT_PRS: u32 = 1 << 4;
    pub const PORT_PPS: u32 = 1 << 8;
    pub const PORT_LSDA: u32 = 1 << 9;
    pub const PORT_CSC: u32 = 1 << 16;
    pub const PORT_PESC: u32 = 1 << 17;
    pub const PORT_PSSC: u32 = 1 << 18;
    pub const PORT_OCIC: u32 = 1 << 19;
    pub const PORT_PRSC: u32 = 1 << 20;
    /// Write-one-to-clear change bits.
    pub const PORT_CHANGES: u32 = PORT_CSC | PORT_PESC | PORT_PSSC | PORT_OCIC | PORT_PRSC;
}

/// The Host Controller Communications Area: 256 bytes, 256-byte aligned.
pub mod hcca {
    pub const INTERRUPT_TABLE: usize = 0x00;
    pub const FRAME_NUMBER: usize = 0x80;
    pub const DONE_HEAD: usize = 0x84;
    pub const SIZE: usize = 256;
    pub const ENTRIES: usize = 32;
}

/// HcFmInterval's frame interval for 12000 bit times (Linux `FI`).
pub const FRAME_INTERVAL: u32 = 0x2edf;

/// HcFmInterval as Linux's `ohci_run` and `periodic_reinit` write it: the frame interval, the largest data packet
/// that fits in a frame (`FSMP`), and the toggle bit inverted from what the register holds now.
pub fn fm_interval(fi: u32, current: u32) -> u32 {
    let fi = if fi & 0x3fff == 0 { FRAME_INTERVAL } else { fi & 0x3fff };
    let fsmp = (6 * (fi - 210) / 7) & 0x7fff;
    (current & 1 << 31 ^ 1 << 31) | fsmp << 16 | fi
}

/// HcPeriodicStart for a frame interval: 90% of the frame, the rest left to control and bulk.
pub fn periodic_start(fi: u32) -> u32 {
    let fi = if fi & 0x3fff == 0 { FRAME_INTERVAL } else { fi & 0x3fff };
    9 * fi / 10 & 0x3fff
}

/// The direction field of an endpoint descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdDirection {
    /// Taken from each TD: control endpoints.
    FromTd,
    Out,
    In,
}

/// An endpoint descriptor's first word.
pub fn ed_info(address: u8, endpoint: u8, direction: EdDirection, low_speed: bool, max_packet: u16) -> u32 {
    let d = match direction {
        EdDirection::FromTd => 0,
        EdDirection::Out => 1,
        EdDirection::In => 2,
    };
    (address as u32 & 0x7f) | (endpoint as u32 & 0xf) << 7 | d << 11 | (low_speed as u32) << 13
        | (max_packet as u32 & 0x7ff) << 16
}

/// ED word 0: sKip, the controller passes over the endpoint.
pub const ED_SKIP: u32 = 1 << 14;
/// ED word 2 (HeadP): Halted, and toggleCarry.
pub const ED_HALTED: u32 = 1;
pub const ED_CARRY: u32 = 2;
pub const ED_POINTER: u32 = !0xf;

/// A TD's packet identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pid {
    Setup,
    Out,
    In,
}

/// A TD's data toggle: from the endpoint's toggleCarry, or a fixed DATA0 or DATA1 (control stages).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Carry,
    Data0,
    Data1,
}

/// TD condition codes.
pub mod cc {
    pub const NO_ERROR: u8 = 0;
    pub const CRC: u8 = 1;
    pub const BIT_STUFFING: u8 = 2;
    pub const DATA_TOGGLE_MISMATCH: u8 = 3;
    pub const STALL: u8 = 4;
    pub const DEVICE_NOT_RESPONDING: u8 = 5;
    pub const PID_CHECK_FAILURE: u8 = 6;
    pub const UNEXPECTED_PID: u8 = 7;
    pub const DATA_OVERRUN: u8 = 8;
    pub const DATA_UNDERRUN: u8 = 9;
    pub const BUFFER_OVERRUN: u8 = 12;
    pub const BUFFER_UNDERRUN: u8 = 13;
    pub const NOT_ACCESSED: u8 = 15;
}

/// A condition code's name, for logs that have to explain a first run on hardware.
pub fn cc_name(code: u8) -> &'static str {
    match code {
        0 => "no error",
        1 => "CRC",
        2 => "bit stuffing",
        3 => "data toggle mismatch",
        4 => "stall",
        5 => "device not responding",
        6 => "PID check failure",
        7 => "unexpected PID",
        8 => "data overrun",
        9 => "data underrun",
        12 => "buffer overrun",
        13 => "buffer underrun",
        14 | 15 => "not accessed",
        _ => "reserved",
    }
}

/// Delay Interrupt for every TD of a transfer but its last, as Linux's `td_fill` sets it: no interrupt of their own, but
/// the controller still writes its done queue back within six frames.
pub const DI_INTERMEDIATE: u8 = 6;

/// A general TD's first word. Condition code "not accessed", so a TD the controller never touched shows it.
pub fn td_info(pid: Pid, toggle: Toggle, round: bool, delay_interrupt: u8) -> u32 {
    let dp = match pid {
        Pid::Setup => 0,
        Pid::Out => 1,
        Pid::In => 2,
    };
    let t = match toggle {
        Toggle::Carry => 0,
        Toggle::Data0 => 2,
        Toggle::Data1 => 3,
    };
    (round as u32) << 18 | dp << 19 | (delay_interrupt as u32 & 7) << 21 | t << 24 | (cc::NOT_ACCESSED as u32) << 28
}

/// A retired TD's condition code and error count.
pub fn td_condition(info: u32) -> u8 {
    (info >> 28) as u8
}
pub fn td_errors(info: u32) -> u8 {
    (info >> 26 & 3) as u8
}

/// CurrentBufferPointer and BufferEnd for `len` bytes at `iova`: zero for none.
pub fn td_buffer(iova: u32, len: usize) -> (u32, u32) {
    if len == 0 { (0, 0) } else { (iova, iova + len as u32 - 1) }
}

/// Bytes a retired TD moved: all of them when its CurrentBufferPointer is zero, else up to where it stopped (the
/// buffers here are physically contiguous, so that also holds across the TD's page crossing).
pub fn td_actual(iova: u32, len: usize, cbp: u32) -> usize {
    if cbp == 0 || len == 0 { len } else { cbp.wrapping_sub(iova).min(len as u32) as usize }
}

/// The most one TD carries here, as Linux's `td_submit_urb`: 4 KiB never crosses more than the one page boundary a
/// TD may cross.
pub const TD_MAX: usize = 4096;

/// A bulk or interrupt transfer as TDs: (address, length, round). Only the last may end short without an error
/// (Linux: TD_R on the final TD only). A zero-length transfer is one empty TD.
pub fn split(iova: u32, len: usize) -> alloc::vec::Vec<(u32, usize, bool)> {
    let mut parts = alloc::vec::Vec::new();
    if len == 0 {
        parts.push((0, 0, true));
        return parts;
    }
    let mut at = 0;
    while at < len {
        let n = (len - at).min(TD_MAX);
        parts.push((iova + at as u32, n, at + n == len));
        at += n;
    }
    parts
}

/// A root hub port's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    pub connected: bool,
    pub enabled: bool,
    pub resetting: bool,
    pub low_speed: bool,
    pub powered: bool,
    pub over_current: bool,
    pub connect_changed: bool,
    pub reset_changed: bool,
    /// The change bits set, to write back to clear them.
    pub changes: u32,
}

impl Port {
    pub fn read(v: u32) -> Self {
        use root::*;
        Port {
            connected: v & PORT_CCS != 0,
            enabled: v & PORT_PES != 0,
            resetting: v & PORT_PRS != 0,
            low_speed: v & PORT_LSDA != 0,
            powered: v & PORT_PPS != 0,
            over_current: v & PORT_POCI != 0,
            connect_changed: v & PORT_CSC != 0,
            reset_changed: v & PORT_PRSC != 0,
            changes: v & PORT_CHANGES,
        }
    }
}

/// How long to hold a root port in reset (Linux `PORT_RESET_MSEC`), as pulses of `PORT_RESET_PULSE_MS`.
pub const PORT_RESET_MS: u64 = 50;
pub const PORT_RESET_PULSE_MS: u64 = 10;

/// The polling period the schedule gives an interrupt endpoint: bInterval rounded down to a power of two (Linux's
/// `usb_submit_urb` for full and low speed), at most the 32 ms the interrupt table spans.
pub fn interval(b_interval: u8) -> usize {
    let i = b_interval.max(1) as usize;
    (1 << (usize::BITS - 1 - i.leading_zeros())).min(hcca::ENTRIES)
}

/// Which of `period`'s branches (the frames `branch`, `branch + period`, ...) an endpoint polled every `period` frames
/// goes on: the one whose busiest frame has the fewest endpoints (Linux `balance` counts bus time; a count is enough
/// for keyboards, mice and hub ports).
pub fn branch(load: &[u32; hcca::ENTRIES], period: usize) -> usize {
    let period = period.clamp(1, hcca::ENTRIES);
    (0..period)
        .min_by_key(|&b| (b..hcca::ENTRIES).step_by(period).map(|f| load[f]).max().unwrap_or(0))
        .unwrap_or(0)
}

/// The static tree's node an endpoint of `period` on `branch` hangs from: nodes are numbered level by level, 32 of
/// period 32 first (the interrupt table points at them), then 16 of period 16, down to the one of period 1. Each
/// node's next is its parent, so a frame visits one node of each period.
pub fn tree_node(period: usize, branch: usize) -> usize {
    let mut base = 0;
    let mut level = hcca::ENTRIES;
    while level > period.clamp(1, hcca::ENTRIES) {
        base += level;
        level /= 2;
    }
    base + branch % level
}

/// Nodes in the static tree (32 + 16 + 8 + 4 + 2 + 1).
pub const TREE_NODES: usize = 63;

/// A tree node's parent, or None for the root (period 1).
pub fn tree_parent(node: usize) -> Option<usize> {
    let mut base = 0;
    let mut level = hcca::ENTRIES;
    while level > 1 {
        if node < base + level {
            let branch = node - base;
            return Some(base + level + branch % (level / 2));
        }
        base += level;
        level /= 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn frame_registers_as_linux_writes_them() {
        // FSMP(0x2edf) = 6 * (11999 - 210) / 7 = 10104 = 0x2778, the value QEMU resets to.
        assert_eq!(fm_interval(0x2edf, 0), 1 << 31 | 0x2778 << 16 | 0x2edf);
        assert_eq!(fm_interval(0x2edf, 1 << 31), 0x2778 << 16 | 0x2edf);
        // A register that reads zero gets the standard interval.
        assert_eq!(fm_interval(0, 0) & 0x3fff, 0x2edf);
        assert_eq!(periodic_start(0x2edf), 0x2a2f);
    }

    #[test]
    fn descriptor_words() {
        // Address 5, endpoint 2 IN, low speed, 8-byte packets.
        assert_eq!(ed_info(5, 2, EdDirection::In, true, 8), 5 | 2 << 7 | 2 << 11 | 1 << 13 | 8 << 16);
        assert_eq!(ed_info(0, 0, EdDirection::FromTd, false, 64), 64 << 16);
        // SETUP DATA0 (Linux TD_CC | TD_DP_SETUP | TD_T_DATA0), interrupt at once.
        assert_eq!(td_info(Pid::Setup, Toggle::Data0, false, 0), 0xf000_0000 | 0x0200_0000);
        // Data IN DATA1 rounding, held interrupt: Linux TD_CC | TD_R | TD_T_DATA1 | TD_DP_IN | TD_DI_SET(6).
        assert_eq!(td_info(Pid::In, Toggle::Data1, true, 6), 0xf000_0000 | 0x0004_0000 | 0x0300_0000 | 0x0010_0000 | 6 << 21);
        assert_eq!(td_info(Pid::Out, Toggle::Carry, false, 0), 0xf000_0000 | 0x0008_0000);
        assert_eq!(td_condition(0xf000_0000), cc::NOT_ACCESSED);
        assert_eq!(td_condition(0x4c00_0000), cc::STALL);
        assert_eq!(td_errors(0x4c00_0000), 3);
        assert_eq!(cc_name(5), "device not responding");
    }

    #[test]
    fn buffers_and_what_moved() {
        assert_eq!(td_buffer(0x1000, 0), (0, 0));
        assert_eq!(td_buffer(0x1ff0, 0x20), (0x1ff0, 0x200f));
        assert_eq!(td_actual(0x1ff0, 0x20, 0), 0x20);
        // Stopped 4 bytes after the page boundary.
        assert_eq!(td_actual(0x1ff0, 0x20, 0x2004), 0x14);
        assert_eq!(td_actual(0x1000, 0, 0), 0);
    }

    #[test]
    fn transfers_split_at_four_kilobytes_and_round_only_last() {
        let parts = split(0x10_0800, 9000);
        assert_eq!(parts, [(0x10_0800, 4096, false), (0x10_1800, 4096, false), (0x10_2800, 808, true)]);
        // Each part crosses at most one page boundary.
        for (at, n, _) in parts {
            assert!((at as usize + n - 1) / 4096 - at as usize / 4096 <= 1);
        }
        assert_eq!(split(0x1000, 0), [(0, 0, true)]);
        assert_eq!(split(0x1000, 4096), [(0x1000, 4096, true)]);
    }

    #[test]
    fn port_status_decodes() {
        let p = Port::read(root::PORT_CCS | root::PORT_PES | root::PORT_LSDA | root::PORT_CSC | root::PORT_PRSC | root::PORT_PPS);
        assert!(p.connected && p.enabled && p.low_speed && p.connect_changed && p.reset_changed && p.powered);
        assert_eq!(p.changes, root::PORT_CSC | root::PORT_PRSC);
        assert!(!Port::read(0).connected);
    }

    #[test]
    fn intervals_round_down_to_the_table() {
        assert_eq!(interval(0), 1);
        assert_eq!(interval(1), 1);
        assert_eq!(interval(10), 8);
        assert_eq!(interval(24), 16);
        assert_eq!(interval(255), 32);
    }

    #[test]
    fn branches_balance_load() {
        let mut load = [0u32; 32];
        let first = branch(&load, 8);
        for f in (first..32).step_by(8) { load[f] += 1; }
        let second = branch(&load, 8);
        assert_ne!(first, second);
        // A period-1 endpoint is in every frame.
        assert_eq!(branch(&load, 1), 0);
    }

    #[test]
    fn tree_visits_one_node_of_each_period_per_frame() {
        assert_eq!(tree_node(32, 5), 5);
        assert_eq!(tree_node(16, 5), 32 + 5);
        assert_eq!(tree_node(1, 0), 62);
        assert_eq!(tree_parent(62), None);
        for frame in 0..32 {
            // Walk from the interrupt table's entry to the root: periods 32, 16, ..., 1, each on this frame's branch.
            let mut node = frame;
            let mut seen = Vec::new();
            loop {
                seen.push(node);
                match tree_parent(node) {
                    Some(p) => node = p,
                    None => break,
                }
            }
            let expect: Vec<usize> = [32, 16, 8, 4, 2, 1].iter().map(|&p| tree_node(p, frame % p)).collect();
            assert_eq!(seen, expect, "frame {frame}");
        }
    }
}
