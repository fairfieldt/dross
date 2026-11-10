//! Bounded eSPI slave configuration reads through the host command mailbox:
//! the boot-only handoff and the Owned and FirmwareWake validations behind the
//! Deck's LPC owner (pm_fch.rs), on every boot and S3 cycle. It never disables
//! bus mastering or claims an upstream-memory drain acknowledgement.
//! PPR55772-A1 DN_TXHDR/SLAVE0_INT_STS and coreboot's AMD espi_util.c are
//! archived in results/deck-20261104/{lpc-dma-reference,espi-review}/.
pub const COMMAND_DONE: u32 = 1 << 28;
// Low24 contains documented errors and reserved bits, never a normal event
// in the retained Deck profile. Unknown low status refuses too; only the
// upper VW/OOB/flash/message event group may coexist with a command.
pub const COMMAND_ERRORS: u32 = 0x00ffffff;
const TIMEOUT_US: u64 = 100;

pub trait Io {
    fn read32(&mut self, offset: u16) -> u32;
    fn write32(&mut self, offset: u16, value: u32);
    fn now_us(&mut self) -> u64;
    fn relax(&mut self);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Address,
    Reset,
    InterruptOwner,
    ExistingError,
    Clock,
    ReadyTimeout,
    SentTimeout,
    CompletionTimeout,
    CompletionAck,
    ControllerError,
    ConfigurationChanged,
    Isolation,
    HistoricalCommand,
    InterruptMask,
    InterruptRestore,
    HistoricalAck,
    Quarantined,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Boot,
    Owned,
    FirmwareWake,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Isolation {
    pub exclusive_cpu0_irqs_off: bool,
    pub irq23_low: Option<u32>,
    pub smi_status90: u32,
    pub smi_controlc4: u32,
}
impl Isolation {
    fn safe(&self) -> bool {
        self.exclusive_cpu0_irqs_off
            && self
                .irq23_low
                .is_some_and(|v| v != u32::MAX && v & (1 << 16) != 0)
            && self.smi_status90 & (1 << 18) == 0
            && self.smi_controlc4 >> 4 & 3 == 0
    }
}
pub trait BootIo: Io {
    fn isolation(&mut self) -> Isolation;
    /// Must retain/log the historical raw state before any deliberate W1C.
    fn record_history(&mut self, historical: Snapshot, isolation: Isolation);
    fn record_query(&mut self, address: u16, result: Result<u32, Error>);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub dn_txhdr0: u32,
    /// Historical command data/response, NOT a fresh GET result. Especially
    /// with sticky NO_RESPONSE, this may be stale or invalid.
    pub dn_txhdr1_historical_cfg_data: u32,
    pub dn_txhdr2_historical: u32,
    pub global0: u32,
    pub global1: u32,
    pub slave_config: u32,
    pub interrupt_enable: u32,
    pub interrupt_status: u32,
    /// This is valid for OOB/flash only, NOT a memory-DMA busy/idle indicator.
    pub oob_flash_header: u32,
}
pub fn observe(io: &mut impl Io) -> Snapshot {
    Snapshot {
        dn_txhdr0: io.read32(0),
        dn_txhdr1_historical_cfg_data: io.read32(4),
        dn_txhdr2_historical: io.read32(8),
        global0: io.read32(0x30),
        global1: io.read32(0x34),
        slave_config: io.read32(0x68),
        interrupt_enable: io.read32(0x6c),
        interrupt_status: io.read32(0x70),
        oob_flash_header: io.read32(0x10),
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeSnapshot {
    pub decode40: u32,
    pub io_base44: u32,
    pub io_base48: u32,
    pub io_size4c: u32,
}
pub fn observe_decode(io: &mut impl Io) -> DecodeSnapshot {
    DecodeSnapshot {
        decode40: io.read32(0x40),
        io_base44: io.read32(0x44),
        io_base48: io.read32(0x48),
        io_size4c: io.read32(0x4c),
    }
}
impl DecodeSnapshot {
    /// Explicit first-four generic I/O windows only; no inference about
    /// subtractive decode, overlapping LPC priority or newer extended windows.
    pub fn explicit_io(&self, port: u16) -> bool {
        (0..4).any(|i| {
            let base_word = if i < 2 {
                self.io_base44
            } else {
                self.io_base48
            };
            let base = (base_word >> ((i % 2) * 16)) & 0xffff;
            let size = ((self.io_size4c >> (i * 8)) & 0xff) + 1;
            self.decode40 & (1 << (8 + i)) != 0
                && u32::from(port) >= base
                && u32::from(port) < base + size
        })
    }
}
fn wait_sent(io: &mut impl Io, timeout: Error, own_command: bool) -> Result<(), Error> {
    let deadline = io.now_us().checked_add(TIMEOUT_US).ok_or(Error::Clock)?;
    loop {
        if own_command && io.read32(0x70) & COMMAND_ERRORS != 0 {
            return Err(Error::ControllerError);
        }
        if io.read32(0) & 8 == 0 {
            return Ok(());
        }
        if io.now_us() >= deadline {
            return Err(timeout);
        }
        io.relax();
    }
}
fn acknowledge_done(io: &mut impl Io) -> Result<(), Error> {
    // Never clear another channel's VW/OOB/flash or error indication. The
    // completion flag belongs to the serialized host command mailbox alone.
    io.write32(0x70, COMMAND_DONE);
    if io.read32(0x70) & COMMAND_DONE != 0 {
        return Err(Error::CompletionAck);
    }
    Ok(())
}
pub fn configuration(io: &mut impl Io, address: u16) -> Result<u32, Error> {
    // The independent GET_CONFIGURATION command does not change the target's
    // registers. Restrict this diagnostic to standard capability registers.
    if ![0x08, 0x10].contains(&address) {
        return Err(Error::Address);
    }
    let before = observe(io);
    if before.global1 & 1 != 0 {
        return Err(Error::Reset);
    }
    if before.interrupt_enable & COMMAND_DONE != 0 {
        return Err(Error::InterruptOwner);
    }
    if before.interrupt_status & COMMAND_ERRORS != 0 {
        return Err(Error::ExistingError);
    }
    wait_sent(io, Error::ReadyTimeout, false)?;
    // Recheck after waiting; a firmware-owned command/error must not be
    // mistaken for this query's completion. No reset/cancel on uncertainty.
    let status = io.read32(0x70);
    if status & COMMAND_ERRORS != 0 {
        return Err(Error::ExistingError);
    }
    if status & COMMAND_DONE != 0 {
        acknowledge_done(io)?;
    }
    io.write32(4, 0);
    io.write32(8, 0);
    io.write32(0xc, 0);
    // Dword0 last: type1 GET_CONFIGURATION, slave0, trigger bit3, address
    // high byte at15:8 / low byte at23:16, exactly as in the AMD PPR/coreboot.
    let command = 9 | (u32::from(address & 0xff) << 16) | (u32::from(address >> 8) << 8);
    io.write32(0, command);
    wait_sent(io, Error::SentTimeout, true)?;
    let deadline = io.now_us().checked_add(TIMEOUT_US).ok_or(Error::Clock)?;
    loop {
        let status = io.read32(0x70);
        if status & COMMAND_ERRORS != 0 {
            return Err(Error::ControllerError);
        }
        if status & COMMAND_DONE != 0 {
            break;
        }
        if io.now_us() >= deadline {
            return Err(Error::CompletionTimeout);
        }
        io.relax();
    }
    if io.read32(0) != command & !8 {
        return Err(Error::ConfigurationChanged);
    }
    let value = io.read32(4);
    acknowledge_done(io)?;
    let after = observe(io);
    if after.interrupt_status & COMMAND_ERRORS != 0 {
        return Err(Error::ControllerError);
    }
    if after.global0 != before.global0
        || after.global1 != before.global1
        || after.slave_config != before.slave_config
        || after.interrupt_enable != before.interrupt_enable
        || after.dn_txhdr0 != command & !8
    {
        return Err(Error::ConfigurationChanged);
    }
    Ok(value)
}

/// First firmware handoff; later owned queries must not reuse its fault ACK.
pub fn boot_configurations(io: &mut impl BootIo) -> Result<[u32; 2], Error> {
    query_pair(io, Phase::Boot, None)
}
#[derive(Clone, Copy, Debug)]
pub struct Owner {
    setup: Snapshot,
    decode: DecodeSnapshot,
    values: [u32; 2],
    quarantined: bool,
}
impl Owner {
    pub fn boot(io: &mut impl BootIo) -> Result<(Self, [u32; 2]), Error> {
        let setup = observe(io);
        let decode = observe_decode(io);
        let values = boot_configurations(io)?;
        Ok((
            Self {
                setup,
                decode,
                values,
                quarantined: false,
            },
            values,
        ))
    }
    pub fn refresh(&mut self, io: &mut impl BootIo, phase: Phase) -> Result<[u32; 2], Error> {
        if self.quarantined {
            return Err(Error::Quarantined);
        }
        let result = if phase == Phase::Boot {
            Err(Error::HistoricalCommand)
        } else {
            query_pair(io, phase, Some(self))
        };
        if result.is_err() {
            self.quarantined = true;
        }
        result
    }
    pub fn quarantine(&mut self) {
        self.quarantined = true;
    }
}
fn same_setup(a: Snapshot, b: Snapshot) -> bool {
    a.global0 == b.global0
        && a.global1 == b.global1
        && a.slave_config == b.slave_config
        && a.interrupt_enable == b.interrupt_enable
}
fn query_pair(
    io: &mut impl BootIo,
    phase: Phase,
    owner: Option<&Owner>,
) -> Result<[u32; 2], Error> {
    let before = observe(io);
    let decode_before = observe_decode(io);
    let isolation = io.isolation();
    if !isolation.safe()
        || before.global1 >> 13 & 31 != 23
        || before.global1 >> 8 & 31 != 31
        || before.global1 & 1 != 0
    {
        return Err(Error::Isolation);
    }
    let actual_flags = before.interrupt_status & (COMMAND_ERRORS | COMMAND_DONE);
    let historical_flags = match phase {
        // Firmware's last command at boot sometimes ends the same way as on a wake, below. Refusing it left the LPC bridge
        // without its owner, and the PCI freeze then hung on it: results/deck-s3-probe-20261106.
        Phase::Boot => match actual_flags {
            v if v == COMMAND_DONE | (1 << 4) | (1 << 1) => v,
            _ => COMMAND_DONE | (1 << 4),
        },
        Phase::Owned => 0,
        Phase::FirmwareWake => match actual_flags {
            0 => 0,
            COMMAND_DONE => COMMAND_DONE,
            v if v == COMMAND_DONE | (1 << 4) => v,
            // Firmware's own command during resume sometimes also ends with a wait-state timeout. The fresh query
            // below is what shows the target is well: results/deck-s3-probe-20261106.
            v if v == COMMAND_DONE | (1 << 4) | (1 << 1) => v,
            _ => return Err(Error::HistoricalCommand),
        },
    };
    if before.dn_txhdr0 != 0x00100001
        || before.oob_flash_header & 8 != 0
        || actual_flags != historical_flags
    {
        return Err(Error::HistoricalCommand);
    }
    if let Some(owner) = owner {
        if !same_setup(before, owner.setup)
            || decode_before != owner.decode
            || before.dn_txhdr2_historical != 0
            || (phase == Phase::Owned && before.dn_txhdr1_historical_cfg_data != owner.values[1])
        {
            return Err(Error::ConfigurationChanged);
        }
    }
    if historical_flags != 0 {
        io.record_history(before, isolation);
    }
    let masked = before.interrupt_enable & !COMMAND_DONE;
    io.write32(0x6c, masked);
    let result = (|| {
        if io.read32(0x6c) != masked {
            return Err(Error::InterruptMask);
        }
        if !io.isolation().safe() {
            return Err(Error::Isolation);
        }
        let check = observe(io);
        if check.dn_txhdr0 != before.dn_txhdr0
            || check.dn_txhdr1_historical_cfg_data != before.dn_txhdr1_historical_cfg_data
            || check.dn_txhdr2_historical != before.dn_txhdr2_historical
            || check.global0 != before.global0
            || check.global1 != before.global1
            || check.slave_config != before.slave_config
            || check.interrupt_enable != masked
            || check.interrupt_status & (COMMAND_ERRORS | COMMAND_DONE) != historical_flags
            || check.oob_flash_header & 8 != 0
            || observe_decode(io) != decode_before
        {
            return Err(Error::ConfigurationChanged);
        }
        // Known completed mailbox fault only. VW/OOB/flash indications and
        // every other error remain untouched, not acknowledged as collateral.
        if historical_flags != 0 {
            io.write32(0x70, historical_flags);
            if io.read32(0x70) & historical_flags != 0 {
                return Err(Error::HistoricalAck);
            }
        }
        let mut values = [0; 2];
        for (i, address) in [8, 0x10].into_iter().enumerate() {
            let current_isolation = io.isolation();
            if !current_isolation.safe() || current_isolation.irq23_low != isolation.irq23_low {
                return Err(Error::Isolation);
            }
            let fresh = configuration(io, address);
            io.record_query(address, fresh);
            values[i] = fresh?;
        }
        if owner.is_some_and(|owner| owner.values != values) {
            return Err(Error::ConfigurationChanged);
        }
        Ok(values)
    })();
    // Always restore our enable bit, preserving any unexpected other owner's
    // changed bits instead of blindly replaying a stale whole-register value.
    let current = io.read32(0x6c);
    let restore = (current & !COMMAND_DONE) | (before.interrupt_enable & COMMAND_DONE);
    io.write32(0x6c, restore);
    if io.read32(0x6c) != restore {
        return Err(Error::InterruptRestore);
    }
    let after = observe(io);
    let after_isolation = io.isolation();
    if (current != masked && result.is_ok())
        || after.interrupt_enable != before.interrupt_enable
        || after.global0 != before.global0
        || after.global1 != before.global1
        || after.slave_config != before.slave_config
        || observe_decode(io) != decode_before
    {
        return Err(Error::ConfigurationChanged);
    }
    if !after_isolation.safe() || after_isolation.irq23_low != isolation.irq23_low {
        return Err(Error::Isolation);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        registers: [u32; 64],
        writes: Vec<(u16, u32)>,
        clock: u64,
        stuck: bool,
        no_completion: bool,
        error: bool,
        ack_stuck: bool,
        changed: bool,
        reads: Vec<u16>,
        isolation: Isolation,
        history: Option<(Snapshot, usize)>,
        queries: Vec<(u16, Result<u32, Error>)>,
        mask_stuck: bool,
        restore_stuck: bool,
        enable_changed: bool,
        fail_second: bool,
        isolation_changed: bool,
        responses: [u32; 2],
    }
    impl Fake {
        fn new() -> Self {
            let mut f = Self {
                registers: [0; 64],
                writes: Vec::new(),
                clock: 0,
                stuck: false,
                no_completion: false,
                error: false,
                ack_stuck: false,
                changed: false,
                reads: Vec::new(),
                isolation: Isolation {
                    exclusive_cpu0_irqs_off: true,
                    irq23_low: Some(1 << 16),
                    smi_status90: 0,
                    smi_controlc4: 0,
                },
                history: None,
                queries: Vec::new(),
                mask_stuck: false,
                restore_stuck: false,
                enable_changed: false,
                fail_second: false,
                isolation_changed: false,
                responses: [0x1113; 2],
            };
            f.registers[0x34 / 4] = 0x12ff02;
            f.registers[0x68 / 4] = 0x2400000c;
            f
        }
        fn boot() -> Self {
            let mut f = Self::new();
            f.registers[0] = 0x00100001;
            f.registers[1] = 0x1113;
            f.registers[0x6c / 4] = u32::MAX;
            f.registers[0x70 / 4] = COMMAND_DONE | 1 << 4;
            f
        }
    }
    impl Io for Fake {
        fn read32(&mut self, o: u16) -> u32 {
            self.reads.push(o);
            self.registers[o as usize / 4]
        }
        fn write32(&mut self, o: u16, v: u32) {
            self.writes.push((o, v));
            if o == 0x70 {
                if !self.ack_stuck {
                    self.registers[0x70 / 4] &= !v;
                }
                return;
            }
            if o == 0x6c
                && ((self.mask_stuck && v & COMMAND_DONE == 0)
                    || (self.restore_stuck && v & COMMAND_DONE != 0))
            {
                return;
            }
            self.registers[o as usize / 4] = v;
            if o == 0 {
                if !self.stuck {
                    self.registers[0] &= !8;
                }
                if !self.no_completion {
                    self.registers[0x70 / 4] |= COMMAND_DONE;
                }
                self.registers[1] = self.responses[usize::from(v >> 16 & 0xff == 0x10)];
                if self.error {
                    self.registers[0x70 / 4] |= 1 << 4;
                }
                if self.changed {
                    self.registers[0x34 / 4] ^= 2;
                }
                if self.enable_changed {
                    self.registers[0x6c / 4] ^= 1 << 24;
                }
                if self.isolation_changed {
                    self.isolation.smi_controlc4 = 0x10;
                }
            }
        }
        fn now_us(&mut self) -> u64 {
            self.clock
        }
        fn relax(&mut self) {
            self.clock += 1;
        }
    }
    impl BootIo for Fake {
        fn isolation(&mut self) -> Isolation {
            self.isolation
        }
        fn record_history(&mut self, s: Snapshot, _: Isolation) {
            self.history = Some((s, self.writes.len()));
        }
        fn record_query(&mut self, address: u16, result: Result<u32, Error>) {
            self.queries.push((address, result));
            if self.fail_second && address == 8 {
                self.error = true;
            }
        }
    }
    #[test]
    fn exact_get_packet_preserves_configuration_and_unrelated_events() {
        let mut f = Fake::new();
        f.registers[0x70 / 4] = COMMAND_DONE | 1 << 24 | 1 << 31;
        assert_eq!(configuration(&mut f, 0x10), Ok(0x1113));
        assert_eq!(
            f.writes,
            vec![
                (0x70, COMMAND_DONE),
                (4, 0),
                (8, 0),
                (0xc, 0),
                (0, 0x00100009),
                (0x70, COMMAND_DONE)
            ]
        );
        assert_eq!(f.registers[0x70 / 4], 1 << 24 | 1 << 31);
        assert_eq!(f.registers[0x34 / 4], 0x12ff02);
        assert_eq!(f.registers[0x68 / 4], 0x2400000c);
    }
    #[test]
    fn capability_address_uses_only_get_and_no_set_reset_or_slave_write() {
        let mut f = Fake::new();
        configuration(&mut f, 8).unwrap();
        assert_eq!(
            f.writes.iter().find(|&&(o, _)| o == 0),
            Some(&(0, 0x00080009))
        );
        assert!(
            f.writes
                .iter()
                .all(|&(o, _)| [0, 4, 8, 0xc, 0x70].contains(&o))
        );
        for address in [0, 0x20, 0x11, 0xffff] {
            let mut f = Fake::new();
            assert_eq!(configuration(&mut f, address), Err(Error::Address));
            assert!(f.writes.is_empty());
        }
    }
    #[test]
    fn unknown_existing_owner_error_or_reset_refuses_without_writes() {
        for (at, value, error) in [
            (0x34, 0x12ff03, Error::Reset),
            (0x6c, COMMAND_DONE, Error::InterruptOwner),
            (0x70, 1 << 4, Error::ExistingError),
        ] {
            let mut f = Fake::new();
            f.registers[at / 4] = value;
            assert_eq!(configuration(&mut f, 0x10), Err(error));
            assert!(f.writes.is_empty());
        }
        let mut f = Fake::new();
        f.registers[0] = 8;
        assert_eq!(configuration(&mut f, 0x10), Err(Error::ReadyTimeout));
        assert!(f.writes.is_empty());
        assert_eq!(f.clock, 100);
    }
    #[test]
    fn bounded_failed_command_never_resets_cancels_or_clears_errors() {
        let mut f = Fake::new();
        f.stuck = true;
        assert_eq!(configuration(&mut f, 0x10), Err(Error::SentTimeout));
        assert_eq!(f.clock, 100);
        assert_eq!(f.writes.last(), Some(&(0, 0x00100009)));
        let mut f = Fake::new();
        f.no_completion = true;
        assert_eq!(configuration(&mut f, 0x10), Err(Error::CompletionTimeout));
        assert_eq!(f.clock, 100);
        let mut f = Fake::new();
        f.error = true;
        assert_eq!(configuration(&mut f, 0x10), Err(Error::ControllerError));
        assert_eq!(f.registers[0x70 / 4] & COMMAND_ERRORS, 1 << 4);
        assert!(f.writes.iter().all(|&(o, _)| o != 0x70));
    }
    #[test]
    fn stuck_completion_ack_and_changed_configuration_refuse() {
        let mut f = Fake::new();
        f.ack_stuck = true;
        f.registers[0x70 / 4] = COMMAND_DONE;
        assert_eq!(configuration(&mut f, 0x10), Err(Error::CompletionAck));
        assert_eq!(f.writes, vec![(0x70, COMMAND_DONE)]);
        let mut f = Fake::new();
        f.changed = true;
        assert_eq!(
            configuration(&mut f, 0x10),
            Err(Error::ConfigurationChanged)
        );
    }
    #[test]
    fn snapshots_are_read_only_and_never_pop_data_fifos() {
        let mut f = Fake::new();
        f.registers[1] = 0xfeed1117;
        let s = observe(&mut f);
        let _ = observe_decode(&mut f);
        assert_eq!(s.dn_txhdr1_historical_cfg_data, 0xfeed1117);
        assert!(f.writes.is_empty());
        assert_eq!(
            f.reads,
            vec![
                0, 4, 8, 0x30, 0x34, 0x68, 0x6c, 0x70, 0x10, 0x40, 0x44, 0x48, 0x4c
            ]
        );
        assert!(!f.reads.iter().any(|p| [0x0c, 0x18, 0x7c].contains(p)));
    }
    #[test]
    fn explicit_decode_does_not_confuse_keyboard_ports_with_ec_ports() {
        let mut d = DecodeSnapshot {
            decode40: 2,
            io_base44: 0x62,
            io_base48: 0,
            io_size4c: 4,
        };
        assert!(!d.explicit_io(0x62));
        assert!(!d.explicit_io(0x66));
        d.decode40 |= 1 << 8;
        assert!(d.explicit_io(0x62));
        assert!(d.explicit_io(0x66));
        assert!(!d.explicit_io(0x67));
        d.io_size4c = 0;
        assert!(d.explicit_io(0x62));
        assert!(!d.explicit_io(0x66));
    }
    #[test]
    fn boot_handoff_logs_before_ack_and_restores_enables_preserving_other_flags() {
        let mut f = Fake::boot();
        f.registers[0x70 / 4] |= 1 << 24 | 1 << 30;
        assert_eq!(boot_configurations(&mut f), Ok([0x1113; 2]));
        let (historical, write_count) = f.history.unwrap();
        assert_eq!(write_count, 0);
        assert_eq!(
            historical.interrupt_status,
            COMMAND_DONE | 1 << 4 | 1 << 24 | 1 << 30
        );
        assert_eq!(f.writes[0], (0x6c, u32::MAX & !COMMAND_DONE));
        assert_eq!(f.writes[1], (0x70, COMMAND_DONE | 1 << 4));
        assert_eq!(f.writes.last(), Some(&(0x6c, u32::MAX)));
        assert_eq!(f.registers[0x6c / 4], u32::MAX);
        assert_eq!(f.registers[0x70 / 4], 1 << 24 | 1 << 30);
        assert_eq!(f.queries, vec![(8, Ok(0x1113)), (0x10, Ok(0x1113))]);
        assert!(
            f.writes
                .iter()
                .all(|&(o, _)| [0, 4, 8, 0xc, 0x6c, 0x70].contains(&o))
        );
    }
    #[test]
    fn boot_handoff_refuses_missing_exclusivity_or_unknown_historical_fault_before_writes() {
        for isolation in [
            Isolation {
                irq23_low: None,
                ..Fake::boot().isolation
            },
            Isolation {
                irq23_low: Some(0),
                ..Fake::boot().isolation
            },
            Isolation {
                smi_controlc4: 0x10,
                ..Fake::boot().isolation
            },
            Isolation {
                smi_status90: 1 << 18,
                ..Fake::boot().isolation
            },
            Isolation {
                exclusive_cpu0_irqs_off: false,
                ..Fake::boot().isolation
            },
        ] {
            let mut f = Fake::boot();
            f.isolation = isolation;
            assert_eq!(boot_configurations(&mut f), Err(Error::Isolation));
            assert!(f.writes.is_empty());
        }
        for (at, value) in [(0, 0x00100009), (0x70, COMMAND_DONE | 1 << 2), (0x10, 8)] {
            let mut f = Fake::boot();
            f.registers[at / 4] = value;
            assert_eq!(boot_configurations(&mut f), Err(Error::HistoricalCommand));
            assert!(f.writes.is_empty());
        }
    }
    #[test]
    fn boot_handoff_restores_interrupts_on_every_bounded_command_failure() {
        for (mode, error) in [
            (0, Error::SentTimeout),
            (1, Error::CompletionTimeout),
            (2, Error::ControllerError),
            (3, Error::HistoricalAck),
            (4, Error::InterruptMask),
        ] {
            let mut f = Fake::boot();
            match mode {
                0 => f.stuck = true,
                1 => f.no_completion = true,
                2 => f.error = true,
                3 => f.ack_stuck = true,
                4 => f.mask_stuck = true,
                _ => unreachable!(),
            };
            assert_eq!(boot_configurations(&mut f), Err(error));
            assert_eq!(f.registers[0x6c / 4], u32::MAX);
            assert!(f.clock <= 100);
            assert_eq!(f.registers[0x34 / 4], 0x12ff02);
            assert_eq!(f.registers[0x68 / 4], 0x2400000c);
            if mode == 2 {
                assert_ne!(
                    f.registers[0x70 / 4] & 1 << 4,
                    0,
                    "fresh failure remains recorded"
                );
            }
        }
    }
    #[test]
    fn boot_handoff_reports_failed_restore_without_claiming_result() {
        let mut f = Fake::boot();
        f.restore_stuck = true;
        assert_eq!(boot_configurations(&mut f), Err(Error::InterruptRestore));
        assert_eq!(f.registers[0x6c / 4], u32::MAX & !COMMAND_DONE);
    }
    #[test]
    fn boot_handoff_never_replays_unknown_configuration_or_other_enable_changes() {
        let mut f = Fake::boot();
        f.changed = true;
        assert_eq!(
            boot_configurations(&mut f),
            Err(Error::ConfigurationChanged)
        );
        assert_eq!(
            f.registers[0x34 / 4],
            0x12ff00,
            "unowned change is not blindly replayed"
        );
        assert_eq!(f.registers[0x6c / 4], u32::MAX);
        let mut f = Fake::boot();
        f.enable_changed = true;
        assert_eq!(
            boot_configurations(&mut f),
            Err(Error::ConfigurationChanged)
        );
        assert_eq!(
            f.registers[0x6c / 4],
            u32::MAX ^ (1 << 24),
            "restore only the owned enable bit"
        );
    }
    #[test]
    fn boot_handoff_restores_after_second_query_failure_and_stops_if_isolation_is_lost() {
        let mut f = Fake::boot();
        f.fail_second = true;
        assert_eq!(boot_configurations(&mut f), Err(Error::ControllerError));
        assert_eq!(
            f.queries,
            vec![(8, Ok(0x1113)), (0x10, Err(Error::ControllerError))]
        );
        assert_eq!(f.registers[0x6c / 4], u32::MAX);
        let mut f = Fake::boot();
        f.isolation_changed = true;
        assert_eq!(boot_configurations(&mut f), Err(Error::Isolation));
        assert_eq!(
            f.queries,
            vec![(8, Ok(0x1113))],
            "no second command with changed interrupt ownership"
        );
        assert_eq!(f.registers[0x6c / 4], u32::MAX);
    }
    #[test]
    fn retained_owned_queries_require_clean_own_status_and_never_reuse_boot_fault_ack() {
        let mut f = Fake::boot();
        let (mut owner, _) = Owner::boot(&mut f).unwrap();
        f.writes.clear();
        f.history = None;
        assert_eq!(owner.refresh(&mut f, Phase::Owned), Ok([0x1113; 2]));
        assert!(f.history.is_none());
        assert!(
            f.writes
                .iter()
                .filter(|&&(o, _)| o == 0x70)
                .all(|&(_, v)| v == COMMAND_DONE)
        );
        for flags in [1 << 4, COMMAND_DONE, 1 << 3, 1 << 16, 1 << 23] {
            let mut f = Fake::boot();
            let (mut owner, _) = Owner::boot(&mut f).unwrap();
            f.registers[0x70 / 4] = flags;
            f.writes.clear();
            assert_eq!(
                owner.refresh(&mut f, Phase::Owned),
                Err(Error::HistoricalCommand)
            );
            assert!(f.writes.is_empty());
            f.registers[0x70 / 4] = 0;
            assert_eq!(owner.refresh(&mut f, Phase::Owned), Err(Error::Quarantined));
            assert!(f.writes.is_empty());
        }
    }
    #[test]
    fn changed_fresh_capability_or_bus_master_enable_quarantines_retained_owner() {
        for responses in [[0x1117, 0x1113], [0x1113, 0x1117]] {
            let mut f = Fake::boot();
            let (mut owner, _) = Owner::boot(&mut f).unwrap();
            f.responses = responses;
            assert_eq!(
                owner.refresh(&mut f, Phase::Owned),
                Err(Error::ConfigurationChanged)
            );
            assert_eq!(f.registers[0x6c / 4], u32::MAX);
            f.responses = [0x1113; 2];
            assert_eq!(owner.refresh(&mut f, Phase::Owned), Err(Error::Quarantined));
        }
    }
    #[test]
    fn boot_accepts_firmware_history_with_a_wait_timeout_and_no_other() {
        let mut f = Fake::boot();
        f.registers[0x70 / 4] = COMMAND_DONE | 1 << 4 | 1 << 1;
        assert_eq!(boot_configurations(&mut f), Ok([0x1113; 2]));
        assert!(f.history.is_some());
        let mut f = Fake::boot();
        f.registers[0x70 / 4] = COMMAND_DONE | 1 << 4 | 1 << 2;
        f.writes.clear();
        assert_eq!(boot_configurations(&mut f), Err(Error::HistoricalCommand));
        assert!(f.writes.is_empty());
    }
    #[test]
    fn only_explicit_firmware_wake_may_reclaim_known_completed_firmware_history() {
        for flags in [0, COMMAND_DONE, COMMAND_DONE | 1 << 4, COMMAND_DONE | 1 << 4 | 1 << 1] {
            let mut f = Fake::boot();
            let (mut owner, _) = Owner::boot(&mut f).unwrap();
            f.registers[0x70 / 4] = flags;
            f.history = None;
            assert_eq!(owner.refresh(&mut f, Phase::FirmwareWake), Ok([0x1113; 2]));
            assert_eq!(f.history.is_some(), flags != 0);
        }
        let mut f = Fake::boot();
        let (mut owner, _) = Owner::boot(&mut f).unwrap();
        f.registers[0x70 / 4] = COMMAND_DONE | 1 << 2;
        f.writes.clear();
        assert_eq!(
            owner.refresh(&mut f, Phase::FirmwareWake),
            Err(Error::HistoricalCommand)
        );
        assert!(f.writes.is_empty());
        let mut f = Fake::boot();
        let (mut owner, _) = Owner::boot(&mut f).unwrap();
        f.registers[0x68 / 4] ^= 1;
        f.writes.clear();
        assert_eq!(
            owner.refresh(&mut f, Phase::FirmwareWake),
            Err(Error::ConfigurationChanged)
        );
        assert!(f.writes.is_empty());
    }
}
