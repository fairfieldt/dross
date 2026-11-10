use super::*;
use std::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Config(u16, u8, u32),
    Mmio(usize, u8, u32),
    IrqOff,
    Stage(Stage),
    SdSnapshot(SdState),
    Mismatch(Space, u16, u32, u32, u32),
}
struct Mock {
    id: Identity,
    cfg: [u8; 256],
    mmio: [u8; 256],
    time: u64,
    events: Vec<Event>,
    stall_shutdown: bool,
    stall_disable: bool,
    stall_reset: bool,
    fail_irq: bool,
    ignore_command: bool,
    stuck_msi: bool,
    restarted_after_irq: bool,
    reject_bme_clear: bool,
}
impl Mock {
    fn new(kind: Kind) -> Self {
        let id = match kind {
            Kind::Nvme => Identity {
                bdf: NVME_BDF,
                vendor: 0x2646,
                device: 0x500d,
                class: 0x010802,
                bar0_size: 0x4000,
                bar0_flags: 2,
                ..Identity::default()
            },
            Kind::Sd => Identity {
                bdf: SD_BDF,
                vendor: 0x1217,
                device: 0x8621,
                class: 0x080501,
                bar0_size: 0x1000,
                bar1_size: 0x800,
                ..Identity::default()
            },
        };
        let mut m = Self {
            id,
            cfg: [0; 256],
            mmio: [0; 256],
            time: 0,
            events: Vec::new(),
            stall_shutdown: false,
            stall_disable: false,
            stall_reset: false,
            fail_irq: false,
            ignore_command: false,
            stuck_msi: false,
            restarted_after_irq: false,
            reject_bme_clear: false,
        };
        m.c32(0, (id.device as u32) << 16 | id.vendor as u32);
        m.c32(4, 0x0010_0006);
        m.c32(8, id.class << 8 | 1);
        m.cfg[0x34] = 0x50;
        m.c32(0x50, 0x0081_6005);
        if kind == Kind::Nvme {
            m.c32(0x60, 0x8000_0011);
            m.m32(0, 1);
            m.m32(4, 1 << 5);
            m.m32(8, 0x0001_0400);
            m.m32(NVME_CC, 0x0046_0001);
            m.m32(NVME_CSTS, CSTS_RDY);
        } else {
            m.cfg[0x51] = 0;
            m.mmio[0xfe] = 2;
            m.mmio[0xff] = 0x10;
            m.m32(0x40, 0x076a_32b2);
            m.m32(SD_PRESENT, SD_CARD_PRESENT | SD_DAT0);
            m.mmio[SD_POWER] = 0x0f;
            m.mmio[SD_CLOCK] = 7;
            m.mmio[SD_WAKE] = 7;
            m.m32(SD_INT_ENABLE, 0x00ff_01ff);
            m.m32(SD_SIGNAL, 0x00ff_01ff);
            m.m32(SD_STATUS, 0x0041_0080);
        }
        m
    }
    fn c32(&mut self, at: usize, value: u32) {
        self.cfg[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn m32(&mut self, at: usize, value: u32) {
        self.mmio[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn mv(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.mmio[at..at + 4].try_into().unwrap())
    }
    fn command(&self) -> u16 {
        u16::from_le_bytes(self.cfg[4..6].try_into().unwrap())
    }
    fn run(&mut self) -> Result<Report> {
        park(self, self.id)
    }
    fn clears_bme(&self) -> bool {
        self.events
            .iter()
            .any(|e| matches!(e, Event::Config(4,2,v) if v & BME == 0))
    }
    fn mmio_writes(&self) -> Vec<usize> {
        self.events.iter().filter_map(|e| match e { Event::Mmio(o, _, _) => Some(*o), _ => None }).collect()
    }
    fn writes(&self) -> bool {
        self.events
            .iter()
            .any(|e| !matches!(e, Event::Stage(_) | Event::SdSnapshot(_)))
    }
}
impl Io for Mock {
    fn config_read(&mut self, offset: u16, size: u8) -> Result<u32> {
        let mut bytes = [0; 4];
        bytes[..size as usize]
            .copy_from_slice(&self.cfg[offset as usize..offset as usize + size as usize]);
        Ok(u32::from_le_bytes(bytes))
    }
    fn config_write(&mut self, offset: u16, size: u8, value: u32) -> Result<()> {
        self.events.push(Event::Config(offset, size, value));
        if !(offset == 4 && (self.ignore_command || self.reject_bme_clear && value & BME == 0)) {
            self.cfg[offset as usize..offset as usize + size as usize]
                .copy_from_slice(&value.to_le_bytes()[..size as usize]);
        }
        Ok(())
    }
    fn disable_irqs(&mut self) -> Result<()> {
        self.events.push(Event::IrqOff);
        if self.fail_irq {
            return Err(Error::Transport);
        }
        if !self.stuck_msi {
            self.cfg[0x52] &= !1;
        }
        self.cfg[0x63] &= !0x80;
        if self.restarted_after_irq {
            if self.id.bdf == NVME_BDF {
                self.m32(NVME_CSTS, CSTS_RDY);
            } else {
                self.m32(SD_PRESENT, 1);
            }
        }
        Ok(())
    }
    fn read8(&mut self, offset: usize) -> Result<u8> {
        Ok(self.mmio[offset])
    }
    fn write8(&mut self, offset: usize, value: u8) -> Result<()> {
        self.events.push(Event::Mmio(offset, 1, value as u32));
        self.mmio[offset] = value;
        if offset == SD_RESET && value & 1 != 0 && !self.stall_reset {
            self.mmio[SD_RESET] = 0;
            self.mmio[SD_POWER] = 0;
            self.mmio[SD_CLOCK] = 0;
            // Reset-all returns host control and host control 2 to their defaults too.
            self.mmio[0x28] = 0;
            self.mmio[0x3e] = 0;
            self.mmio[0x3f] = 0;
            self.m32(SD_PRESENT, SD_CARD_PRESENT);
            self.m32(SD_INT_ENABLE, 0);
            self.m32(SD_SIGNAL, 0);
        }
        Ok(())
    }
    fn read16(&mut self, offset: usize) -> Result<u16> {
        Ok(u16::from_le_bytes(
            self.mmio[offset..offset + 2].try_into().unwrap(),
        ))
    }
    fn read32(&mut self, offset: usize) -> Result<u32> {
        assert!(
            !(self.id.bdf == NVME_BDF && offset == 0xc),
            "INTMS must not be accessed"
        );
        Ok(self.mv(offset))
    }
    fn write32(&mut self, offset: usize, value: u32) -> Result<()> {
        self.events.push(Event::Mmio(offset, 4, value));
        assert!(
            !(self.id.bdf == NVME_BDF && offset == 0xc),
            "INTMS must not be accessed"
        );
        if self.id.bdf == SD_BDF && offset == SD_STATUS {
            self.m32(offset, self.mv(offset) & !value);
        } else {
            self.m32(offset, value);
        }
        if self.id.bdf == NVME_BDF && offset == NVME_CC {
            if value & CC_SHN == CC_NORMAL && !self.stall_shutdown {
                self.m32(NVME_CSTS, CSTS_RDY | CSTS_COMPLETE);
            }
            if value & CC_EN == 0 && !self.stall_disable {
                self.m32(NVME_CSTS, 0);
            }
        }
        Ok(())
    }
    fn read64(&mut self, offset: usize) -> Result<u64> {
        Ok(u64::from_le_bytes(
            self.mmio[offset..offset + 8].try_into().unwrap(),
        ))
    }
    fn now_us(&mut self) -> u64 {
        self.time
    }
    fn relax(&mut self) {
        self.time += 1000;
    }
    fn readback_error(
        &mut self,
        space: Space,
        register: u16,
        mask: u32,
        expected: u32,
        actual: u32,
    ) {
        self.events
            .push(Event::Mismatch(space, register, mask, expected, actual));
    }
    fn sd_state(&mut self, state: SdState) {
        self.events.push(Event::SdSnapshot(state));
    }
    fn stage(&mut self, stage: Stage, _: u32, _: u32) {
        self.events.push(Event::Stage(stage));
    }
}

#[test]
fn nvme_normal_shutdown_precedes_reset_irq_and_bme() {
    let mut m = Mock::new(Kind::Nvme);
    let r = m.run().unwrap();
    assert!(r.normal_shutdown);
    assert_eq!(r.final_control & CC_EN, 0);
    assert_eq!(r.final_status & CSTS_RDY, 0);
    assert_eq!(m.command(), 0x402);
    let position = |stage| {
        m.events
            .iter()
            .position(|e| *e == Event::Stage(stage))
            .unwrap()
    };
    assert!(position(Stage::NormalShutdown) < position(Stage::NvmeDisabled));
    assert!(position(Stage::NvmeDisabled) < position(Stage::InterruptsOff));
    assert!(position(Stage::InterruptsOff) < position(Stage::BmeOff));
    assert!(
        m.events
            .iter()
            .all(|e| !matches!(e, Event::Mmio(at,_,_) if *at >= 0x20))
    );
}
#[test]
fn stopped_nvme_is_never_started_or_given_commands() {
    let mut m = Mock::new(Kind::Nvme);
    m.m32(NVME_CC, 0);
    m.m32(NVME_CSTS, 0);
    assert!(!m.run().unwrap().normal_shutdown);
    assert!(m.clears_bme());
    assert!(
        !m.events
            .iter()
            .any(|e| matches!(e, Event::Mmio(NVME_CC,_,v) if v & CC_EN != 0))
    );
}
#[test]
fn shutdown_timeout_never_disables_controller_or_bus_mastering() {
    let mut m = Mock::new(Kind::Nvme);
    m.stall_shutdown = true;
    assert_eq!(m.run(), Err(Error::ShutdownTimeout));
    assert_eq!(m.time, SHUTDOWN_US);
    assert!(!m.clears_bme());
    assert_eq!(m.mv(NVME_CC) & CC_EN, CC_EN);
    assert!(!m.events.contains(&Event::IrqOff));
}
#[test]
fn disable_timeout_is_bounded_and_keeps_bme() {
    let mut m = Mock::new(Kind::Nvme);
    m.stall_disable = true;
    assert_eq!(m.run(), Err(Error::DisableTimeout));
    assert_eq!(m.time, NVME_DISABLE_US);
    assert!(!m.clears_bme());
    assert!(!m.events.contains(&Event::IrqOff));
}
#[test]
fn unknown_identity_layout_header_and_power_never_write() {
    for change in 0..6 {
        let mut m = Mock::new(Kind::Nvme);
        match change {
            0 => m.id.device ^= 1,
            1 => m.id.bar0_size = 0x1000,
            2 => m.cfg[0xe] = 1,
            3 => m.cfg[4] &= !2,
            4 => {
                m.cfg[0x61] = 0x70;
                m.c32(0x70, 1);
                m.cfg[0x74] = 3
            }
            _ => m.c32(8, 0x01080100),
        }
        assert!(m.run().is_err());
        assert!(!m.writes(), "case {change}");
    }
}
#[test]
fn malformed_capability_lists_and_missing_irq_caps_refuse() {
    for value in [0x41, 0xfc, 0x50, 0x3c, 0] {
        let mut m = Mock::new(Kind::Nvme);
        m.cfg[0x34] = value;
        if value == 0x50 {
            m.cfg[0x51] = 0x50;
        }
        assert!(m.run().is_err());
        assert!(!m.writes());
    }
}
#[test]
fn absent_or_fatal_nvme_never_writes() {
    for (offset, value) in [
        (NVME_CSTS, u32::MAX),
        (NVME_CC, u32::MAX),
        (NVME_CSTS, CSTS_RDY | CSTS_FATAL),
        (NVME_CSTS, 0),
    ] {
        let mut m = Mock::new(Kind::Nvme);
        m.m32(offset, value);
        assert!(m.run().is_err());
        assert!(!m.writes());
    }
}
#[test]
fn interrupt_delivery_or_mask_failure_prevents_bme_clear() {
    for case in 0..3 {
        let mut m = Mock::new(Kind::Nvme);
        match case {
            0 => m.fail_irq = true,
            1 => m.ignore_command = true,
            _ => m.stuck_msi = true,
        }
        assert!(m.run().is_err());
        assert!(!m.clears_bme());
    }
}
#[test]
fn sd_idle_reset_and_irqs_are_proven_before_bme_clear() {
    let mut m = Mock::new(Kind::Sd);
    let r = m.run().unwrap();
    assert_eq!(r.sd_interrupt_enables, 0);
    assert_eq!(m.command(), 0x402);
    let stages: Vec<_> = m
        .events
        .iter()
        .filter_map(|e| {
            if let Event::Stage(s) = e {
                Some(*s)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        stages,
        [
            Stage::Validated,
            Stage::ControllerState,
            Stage::SdIdle,
            Stage::SdReset,
            Stage::InterruptsOff,
            Stage::BmeOff
        ]
    );
    assert_eq!(m.mv(SD_STATUS), 0);
    assert!(
        m.events
            .iter()
            .all(|e| !matches!(e,Event::Mmio(at,_,_)if *at>=0x40))
    );
}
#[test]
fn sd_busy_card_or_engine_is_never_reset_or_bus_master_disabled() {
    for state in [
        SD_CARD_PRESENT,
        SD_DAT0 | 1,
        SD_DAT0 | 2,
        SD_DAT0 | 4,
        SD_DAT0 | 0x100,
        SD_DAT0 | 0x200,
    ] {
        let mut m = Mock::new(Kind::Sd);
        m.m32(SD_PRESENT, state);
        assert_eq!(m.run(), Err(Error::SdIdleTimeout));
        assert_eq!(m.time, SD_IDLE_US);
        assert!(!m.writes());
        assert!(!m.clears_bme());
    }
}
#[test]
fn empty_unpowered_slot_does_not_treat_dat0_low_as_a_busy_card() {
    let mut m = Mock::new(Kind::Sd);
    m.mmio[SD_POWER] = 0;
    m.m32(SD_PRESENT, 0);
    m.run().unwrap();
    assert!(m.clears_bme());
}
#[test]
fn sd_reset_timeout_keeps_bme() {
    let mut m = Mock::new(Kind::Sd);
    m.stall_reset = true;
    assert_eq!(m.run(), Err(Error::SdResetTimeout));
    assert_eq!(m.time, SD_RESET_US);
    assert!(!m.clears_bme());
    assert!(!m.events.contains(&Event::IrqOff));
}
#[test]
fn unsupported_sd_slots_versions_or_modes_are_untouched() {
    for case in 0..4 {
        let mut m = Mock::new(Kind::Sd);
        match case {
            0 => m.cfg[0x40] = 0x10,
            1 => m.mmio[0xfe] = 4,
            2 => m.mmio[SD_POWER] |= 0x10,
            _ => m.mmio[0x3e] = 7,
        }
        assert!(m.run().is_err());
        assert!(!m.writes());
    }
}
#[test]
fn reserved_sd_status_is_not_written_back_or_bus_master_disabled() {
    let mut m = Mock::new(Kind::Sd);
    m.m32(SD_STATUS, 1 << 31);
    assert_eq!(m.run(), Err(Error::UnsupportedState));
    assert!(
        !m.events
            .iter()
            .any(|e| matches!(e, Event::Mmio(SD_STATUS, _, _)))
    );
    assert!(!m.clears_bme());
}
#[test]
fn bme_clear_preserves_unrelated_command_bits() {
    let mut m = Mock::new(Kind::Nvme);
    m.cfg[4] = 0x47;
    m.run().unwrap();
    assert_eq!(m.command(), 0x443);
}
#[test]
fn isa_is_never_an_implicitly_supported_bridge() {
    assert_eq!(
        Identity {
            bdf: ISA_BDF,
            vendor: 0x1022,
            device: 0x790e,
            class: 0x060100,
            ..Identity::default()
        }
        .kind(),
        Err(Error::Identity)
    );
}
#[test]
fn cached_health_rejects_mutation_and_never_claims_platform_ready() {
    let h = wire::Health {
        parked: 3,
        unsupported: ISA_MASK,
        completed_us: 123,
        ..wire::Health::default()
    };
    assert!(h.storage_ready());
    assert_eq!(wire::Health::decode(&h.encode()), Some(h));
    assert_eq!(h.reply(wire::QUERY), Some(h.encode()));
    assert_eq!(h.reply(b"resume"), None);
    assert_eq!(h.reply(b"DPK1GET\nextra"), None);
    assert!(!wire::Health { failed: 1, ..h }.storage_ready());
}

#[test]
fn already_disabled_but_flushing_nvme_must_finish_shutdown() {
    let mut m = Mock::new(Kind::Nvme);
    m.m32(NVME_CC, CC_NORMAL);
    m.m32(NVME_CSTS, 1 << 2);
    assert_eq!(m.run(), Err(Error::ShutdownTimeout));
    assert_eq!(m.time, SHUTDOWN_US);
    assert!(!m.writes());
    assert!(!m.clears_bme());
}
#[test]
fn capability_overlap_and_truncation_are_rejected_before_writes() {
    for case in 0..3 {
        let mut m = Mock::new(Kind::Nvme);
        match case {
            0 => m.cfg[0x51] = 0x54,
            1 => {
                m.cfg[0x61] = 0xfc;
                m.c32(0xfc, 1);
            }
            _ => {
                m.cfg[0x61] = 0xf8;
                m.c32(0xf8, 0x80000011);
            }
        }
        assert!(m.run().is_err());
        assert!(!m.writes());
    }
}

#[test]
fn controller_reactivation_during_irq_changes_prevents_bme_clear() {
    for kind in [Kind::Nvme, Kind::Sd] {
        let mut m = Mock::new(kind);
        m.restarted_after_irq = true;
        assert_eq!(m.run(), Err(Error::Readback));
        assert!(!m.clears_bme());
    }
}
#[test]
fn rejected_bme_clear_is_failure_and_never_reported_parked() {
    let mut m = Mock::new(Kind::Nvme);
    m.reject_bme_clear = true;
    assert_eq!(m.run(), Err(Error::Readback));
    assert_ne!(m.command() & BME as u16, 0);
    assert!(!m.events.contains(&Event::Stage(Stage::BmeOff)));
}

#[test]
fn failed_irq_readbacks_report_exact_register_mask_and_actual_value() {
    let mut m = Mock::new(Kind::Nvme);
    m.stuck_msi = true;
    assert_eq!(m.run(), Err(Error::Readback));
    assert!(
        m.events
            .contains(&Event::Mismatch(Space::Config, 0x52, 1, 0, 0x81))
    );
    assert!(!m.clears_bme());
    let mut m = Mock::new(Kind::Nvme);
    m.ignore_command = true;
    assert_eq!(m.run(), Err(Error::Readback));
    assert!(
        m.events
            .contains(&Event::Mismatch(Space::Config, 4, 0xffff, 0x406, 6))
    );
    assert!(!m.clears_bme());
}

#[test]
fn unsupported_sd_version_emits_complete_read_only_state_without_controller_writes() {
    let mut m = Mock::new(Kind::Sd);
    m.mmio[0xfe] = 3;
    m.m32(0x44, 0x12345678);
    assert_eq!(m.run(), Err(Error::UnsupportedState));
    assert!(!m.writes());
    assert!(m.events.contains(&Event::SdSnapshot(SdState {
        slot_info: 0,
        version: 0x1003,
        capabilities: 0x076a32b2,
        capabilities2: 0x12345678,
        present: SD_CARD_PRESENT | SD_DAT0,
        power: 0x0f,
        clock: 7,
        reset: 0,
        host_control2: 0,
        host_control: 0,
        interrupt_status: 0x00410080,
        interrupt_enable: 0x00ff01ff,
        signal_enable: 0x00ff01ff
    })));
}

fn deck_v4() -> Mock {
    let mut m = Mock::new(Kind::Sd);
    m.mmio[0xfe] = 3;
    m.mmio[0xff] = 6;
    m.m32(0x40, 0x25f8c8bf);
    m.m32(0x44, 0x2077);
    m.m32(SD_PRESENT, 0x01f80000);
    m.mmio[SD_POWER] = 0;
    m.mmio[SD_CLOCK] = 2;
    m
}
#[test]
fn exact_deck_v400_empty_legacy_mode_still_requires_full_reset_irq_bme_proofs() {
    let mut m = deck_v4();
    let r = m.run().unwrap();
    assert_eq!(r.version, 0x0603);
    assert_eq!(m.command(), 0x402);
    assert!(m.events.contains(&Event::Stage(Stage::SdReset)));
    assert!(m.events.contains(&Event::Stage(Stage::BmeOff)));
}
/// The Deck's controller as firmware leaves it with the user's card in (boot pf-s3-1, 2026-11-09): card present,
/// 3.3 V bus on, SD clock running, 4-bit bus with 32-bit ADMA2 selected, idle.
fn deck_v4_card() -> Mock {
    let mut m = deck_v4();
    m.m32(SD_PRESENT, 0x01ff0000);
    m.mmio[SD_POWER] = 0x0f;
    m.mmio[SD_CLOCK] = 0x07;
    m.mmio[SD_CLOCK + 1] = 0x04;
    m.mmio[0x28] = 0x12;
    m
}
#[test]
fn idle_powered_card_in_v400_legacy_mode_is_reset_without_card_commands() {
    let mut m = deck_v4_card();
    m.run().unwrap();
    assert!(m.events.contains(&Event::Stage(Stage::SdReset)));
    assert!(m.events.contains(&Event::Stage(Stage::BmeOff)));
    assert_eq!((m.mmio[SD_POWER], m.mmio[SD_CLOCK]), (0, 0));
    // Only interrupt, wake, reset and interrupt-status (write-1-to-clear) registers are written: no command,
    // argument or transfer register.
    assert!(m.mmio_writes().iter().all(|&o| [SD_SIGNAL, SD_INT_ENABLE, SD_WAKE, SD_RESET, SD_STATUS].contains(&o)),
        "{:x?}", m.mmio_writes());
}
#[test]
fn powered_card_in_flight_is_refused_untouched() {
    for case in 0..5 {
        let mut m = deck_v4_card();
        match case {
            0 => m.m32(SD_PRESENT, 0x01ff0001),        // command inhibit
            1 => m.m32(SD_PRESENT, 0x01ff0002),        // data inhibit
            2 => m.m32(SD_PRESENT, 0x01ff0004),        // DAT line active
            3 => m.m32(SD_PRESENT, 0x01ff0200),        // read transfer active
            _ => m.m32(SD_PRESENT, 0x01ef0000),        // card busy: DAT0 low
        }
        assert_eq!(m.run(), Err(Error::UnsupportedState), "case{case}");
        assert!(!m.writes(), "case{case}");
    }
}
#[test]
fn v400_active_extended_modes_or_capabilities_are_not_silently_parked() {
    for case in 0..10 {
        let mut m = deck_v4();
        match case {
            0 => m.mmio[0x3f] = 0x10,
            1 => m.mmio[0x3f] = 1,
            2 => m.m32(0x44, 0x08002077),
            3 => m.m32(0x44, 0x207f),
            4 => m.mmio[0x28] = 0x18,
            5 => m.mmio[SD_POWER] = 0x1f,
            6 => m.mmio[0x28] = 0x40,
            7 => m.mmio[0x28] = 0x08,
            8 => m.m32(SD_INT_ENABLE, 0x4000),
            _ => m.mmio[0xfe] = 4,
        }
        assert_eq!(m.run(), Err(Error::UnsupportedState), "case{case}");
        assert!(!m.writes(), "case{case}");
    }
}
