use super::*;
use core::cell::Cell;
use std::collections::BTreeMap;

struct Config {
    words: BTreeMap<(u16, u16), u32>,
    writes: usize,
    stuck: bool,
}

impl ConfigSpace for Config {
    fn read32(&mut self, bdf: u16, off: u16) -> u32 {
        self.words.get(&(bdf, off)).copied().unwrap_or(u32::MAX)
    }
    fn write16(&mut self, bdf: u16, off: u16, value: u16) {
        assert_eq!((bdf, off, value), (BDF, 4, 3));
        self.writes += 1;
        if !self.stuck {
            *self.words.get_mut(&(BDF, 4)).unwrap() &= !4;
        }
    }
    fn write32(&mut self, _: u16, _: u16, _: u32) {
        panic!("dword write")
    }
    fn write8(&mut self, _: u16, _: u16, _: u8) {
        panic!("byte write")
    }
}

// Register widths/offsets as well as values matter (don't sample ISR as
// the high half of IMR). Overwrite one value at a time in the refusals.
struct Ports {
    changed: Option<(u16, u32)>,
    cr_reads: Cell<usize>,
    final_cr: u8,
}
impl Ports {
    fn changed(at: u16, value: u32) -> Self {
        Self {
            changed: Some((at, value)),
            cr_reads: Cell::new(0),
            final_cr: 1,
        }
    }
    fn read(&self, at: u16, default: u32) -> u32 {
        self.changed
            .filter(|(r, _)| *r == at)
            .map(|(_, v)| v)
            .unwrap_or(default)
    }
}
impl Registers for Ports {
    fn byte(&self, at: u16) -> u8 {
        assert_eq!(at, 0x37);
        let seen = self.cr_reads.replace(self.cr_reads.get() + 1);
        self.read(
            at,
            if seen == 0 {
                1
            } else {
                u32::from(self.final_cr)
            },
        ) as u8
    }
    fn word(&self, at: u16) -> u16 {
        assert!(matches!(at, 0x3a | 0x3c));
        self.read(at, 0) as u16
    }
    fn dword(&self, at: u16) -> u32 {
        self.read(
            at,
            match at {
                0x40 => 0x7400_0000,
                0x30 | 0x20 | 0x24 | 0x28 | 0x2c => 0,
                0x10 | 0x14 | 0x18 | 0x1c => 1 << 13,
                _ => panic!("unexpected offset"),
            },
        )
    }
}

fn sony() -> (Config, Info) {
    let config = Config {
        words: [
            ((0, 0), 0x0395_1279),
            ((7 << 3, 0), super::super::ALI_M1533),
            ((BDF, 0), ID),
            ((BDF, 8), 0x0200_0010),
            ((BDF, 0x0c), 0),
            ((BDF, 0x2c), 0x80ec_104d),
            ((BDF, 4), 0x0290_0007),
            ((BDF, 0x10), 0x2401),
            ((BDF, 0x34), 0x50),
            ((BDF, 0x50), 0x7602_0001),
            ((BDF, 0x54), 0),
        ]
        .into(),
        writes: 0,
        stuck: false,
    };
    let mut info = Info {
        bdf: BDF,
        vendor: 0x10ec,
        device: 0x8139,
        class: 0x020000,
        ..Info::default()
    };
    info.bars[0] = Bar {
        phys: 0x2400,
        size: 0x100,
        flags: Bar::IO,
    };
    (config, info)
}

fn check(config: &mut Config, info: &Info, phase: Phase, regs: Ports) -> Result<()> {
    examine(
        config,
        info,
        false,
        phase,
        |base, count| {
            assert_eq!((base, count), (0x2400, 0x44));
            Ok(regs)
        },
        |_, _| {},
    )
}

#[test]
fn relinquish_once_and_never_enable_on_cancel_or_wake() {
    let (mut c, i) = sony();
    assert!(check(&mut c, &i, Phase::Verify, Ports::changed(0, 0)).is_err());
    assert_eq!(c.writes, 0);
    for phase in [
        Phase::BeforeClients,
        Phase::Verify,
        Phase::Verify,
        Phase::BeforeClients,
    ] {
        check(&mut c, &i, phase, Ports::changed(0, 0)).unwrap();
        assert_eq!(c.writes, 1);
        assert_eq!(c.read32(BDF, 4), 0x0290_0003);
    }
}

#[test]
fn no_write_for_firmware_leftovers() {
    for (at, v) in [
        (0x37, 0xff),
        (0x37, 0x11),
        (0x37, 9),
        (0x37, 5),
        (0x37, 0),
        (0x3a, 4),
        (0x3c, 1),
        (0x30, 0x1000),
        (0x40, 0x7440_0000),
        (0x40, u32::MAX),
        (0x40, 0),
        (0x10, 0),
        (0x14, 0x2040),
        (0x18, 0xa000),
        (0x1c, u32::MAX),
        (0x20, 4),
        (0x24, 4),
        (0x28, 4),
        (0x2c, 4),
    ] {
        let (mut c, i) = sony();
        assert!(
            check(&mut c, &i, Phase::BeforeClients, Ports::changed(at, v)).is_err(),
            "{at:x}/{v:x}"
        );
        assert_eq!(c.writes, 0);
        c.words.insert((BDF, 4), 0x0290_0003);
        assert!(check(&mut c, &i, Phase::Verify, Ports::changed(at, v)).is_err());
        assert_eq!(c.writes, 0);
    }
    let (mut c, i) = sony();
    let mut regs = Ports::changed(0, 0);
    regs.final_cr = 0xd;
    assert!(check(&mut c, &i, Phase::BeforeClients, regs).is_err());
    assert_eq!(c.writes, 0);
}

fn no_ports(_: u16, _: u16) -> Result<Ports> {
    panic!("unverified ports")
}

#[test]
fn wrong_platform_revision_mapping_ownership_or_power_never_accesses_ports() {
    for (bdf, at, v) in [
        (0, 0, 0x1237_8086),
        (7 << 3, 0, 0),
        (BDF, 0, 0),
        (BDF, 8, 0x0200_0020),
        (BDF, 0x0c, 1 << 16),
        (BDF, 0x2c, 0),
        (BDF, 4, u32::MAX),
        (BDF, 4, 0x0290_0006),
        (BDF, 0x10, 0x2501),
        (BDF, 0x10, 0x2400),
        (BDF, 0x34, 0),
        (BDF, 0x50, 0x5001),
        (BDF, 0x54, 3),
    ] {
        let (mut c, i) = sony();
        c.words.insert((bdf, at), v);
        assert!(examine(&mut c, &i, false, Phase::BeforeClients, no_ports, |_, _| {}).is_err());
        assert_eq!(c.writes, 0);
    }
    let (mut c, mut i) = sony();
    assert!(examine(&mut c, &i, true, Phase::BeforeClients, no_ports, |_, _| {}).is_err());
    i.bars[0].size = 0x20;
    assert!(examine(&mut c, &i, false, Phase::BeforeClients, no_ports, |_, _| {}).is_err());
    assert_eq!(c.writes, 0);
}

#[test]
fn refused_port_grant_or_stuck_master_is_not_success() {
    let (mut c, i) = sony();
    assert!(
        examine::<Ports>(
            &mut c,
            &i,
            false,
            Phase::BeforeClients,
            |_, _| Err("denied"),
            |_, _| {}
        )
        .is_err()
    );
    assert_eq!(c.writes, 0);
    c.stuck = true;
    assert!(check(&mut c, &i, Phase::BeforeClients, Ports::changed(0, 0)).is_err());
    assert_eq!(c.writes, 1);
    assert!(check(&mut c, &i, Phase::Verify, Ports::changed(0, 0)).is_err());
    assert_eq!(c.writes, 1);
}
