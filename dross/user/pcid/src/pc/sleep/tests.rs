use super::*;
use std::collections::BTreeMap;

#[derive(Default, Clone)]
struct Space {
    words: BTreeMap<(u16, u16), u32>,
    socket: Option<cardbus::Socket>,
    event_on_inhibit: bool,
    writes: Vec<(u16, u16, u8, u32)>,
    stuck: Option<(u16, u16)>,
}
impl Space {
    fn set(&mut self, b: u16, o: u16, v: u32) {
        self.words.insert((b, o), v);
    }
    fn func(&mut self, bdf: u16, id: u32, class: u32, opened: bool) -> Expected {
        self.set(bdf, 0, id);
        self.set(bdf, 8, class << 8 | 1);
        Expected {
            bdf,
            id,
            class,
            opened,
            bound: None,
            participant: opened,
        }
    }
    fn change(&mut self, b: u16, o: u16, n: u8, v: u32) {
        self.writes.push((b, o, n, v));
        if self.stuck == Some((b, o)) {
            return;
        }
        let shift = (o & 3) * 8;
        let mask = (u32::MAX >> ((4 - n) * 8)) << shift;
        let old = self.read32(b, o & !3);
        self.set(b, o & !3, old & !mask | ((v << shift) & mask));
    }
}
impl ConfigSpace for Space {
    fn ricoh_socket(&mut self, base: u32) -> Option<cardbus::Socket> {
        self.socket.filter(|_| base == 0xffdf_f000)
    }
    fn read32(&mut self, b: u16, o: u16) -> u32 {
        self.words
            .get(&(b, o))
            .copied()
            .unwrap_or(if o == 0 { u32::MAX } else { 0 })
    }
    fn write32(&mut self, b: u16, o: u16, v: u32) {
        self.change(b, o, 4, v);
    }
    fn write16(&mut self, b: u16, o: u16, v: u16) {
        self.change(b, o, 2, v.into());
        if b == RICOH && o == 4 && self.event_on_inhibit {
            self.socket.as_mut().unwrap().event = 6;
        }
    }
    fn write8(&mut self, b: u16, o: u16, v: u8) {
        self.change(b, o, 1, v.into());
    }
}
#[path = "cardbus_tests.rs"]
mod cardbus_tests;

const ISA: u16 = 7 << 3;
const USB: u16 = 15 << 3;
const RICOH: u16 = 18 << 3;
fn sony() -> (Space, Vec<Expected>) {
    let mut c = Space::default();
    let e = alloc::vec![
        c.func(ISA, ALI_M1533, 0x060100, false),
        c.func(USB, 0x5237_10b9, 0x0c0310, true),
        c.func(PMU, M7101, 0, false),
        c.func(RICOH, 0x0475_1180, 0x060700, false)
    ];
    c.set(ISA, 0x48, 0x11010111);
    c.set(ISA, 0x74, 0x81);
    c.set(USB, 4, 0x0290_0002);
    c.set(USB, 0x34, 0x40);
    c.set(USB, 0x40, 1);
    c.set(USB, 0x3c, 0x109);
    c.set(USB, 0x10, 0xe8103000);
    c.socket = Some(cardbus::Socket { event: 0, mask: 0, state: 0x3000_0006, control: 0,
        exca_status: 0, exca_power: 0, exca_irq_mask: 0, exca_detect: 0 });
    c.set(RICOH, 4, 0x0210_0003);
    c.set(RICOH, 8, 0x06070080);
    c.set(RICOH, 0x40, 0x80ec_104d);
    c.set(RICOH, 0x10, 0xffdf_f000);
    c.set(RICOH, 0x14, 0xdc);
    c.set(RICOH, 0xdc, 1);
    c.set(RICOH, 0x0c, 2 << 16);
    c.set(RICOH, 0x18, 0x00030100);
    c.set(RICOH, 0x3c, 0x109);
    (c, e)
}

#[test]
fn ali_isa_normal_command_requires_a_legacy_dma_proof() {
    let (mut c, mut e) = sony();
    c.set(ISA, 4, 0x000f); // physical inventory: results/vaio-acpi-20261213/s3-check-4.log
    for opened in [false, true] {
        e[0].opened = opened;
        e[0].participant = opened;
        for check in [true, false] {
            assert_eq!(
                Snapshot::read(&mut c, &e, check).err(),
                Some(Fault(ISA, "ALi ISA bridge: legacy DMA not proven idle"))
            );
        }
    }
    assert!(c.writes.is_empty());
}

#[test]
fn check_observes_only_known_owners_park_requires_every_master_clear() {
    let (mut c, mut e) = sony();
    c.set(USB, 4, 6);
    assert!(Snapshot::read(&mut c, &e, true).is_ok());
    assert!(Snapshot::read(&mut c, &e, false).is_err());
    e[1].participant = false;
    assert!(Snapshot::read(&mut c, &e, true).is_err());
    c.set(USB, 4, 2);
    assert!(Snapshot::read(&mut c, &e, false).is_err());
    e[1].participant = true;
    c.set(ISA, 4, 7);
    assert!(Snapshot::read(&mut c, &e, true).is_err());
    c.set(ISA, 4, 0xffff);
    assert!(Snapshot::read(&mut c, &e, false).is_err());
    assert!(c.writes.is_empty());
}

#[test]
fn restore_only_lost_routes_and_decode_never_command_status_or_79() {
    let (mut c, e) = sony();
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    old.valid_routes(&e).unwrap();
    old.restore(&mut c, &e, true).unwrap();
    assert!(c.writes.is_empty());
    c.set(ISA, 0x48, 0x11000111);
    c.set(ISA, 0x74, 0x60);
    c.set(USB, 4, 0xf290_0400);
    c.set(USB, 0x3c, 0x1ff);
    old.restore(&mut c, &e, true).unwrap();
    assert_eq!(
        c.writes,
        [
            (ISA, 0x4a, 1, 1),
            (ISA, 0x74, 1, 0x61),
            (USB, 0x3c, 1, 9),
            (USB, 4, 2, 2)
        ]
    );
    assert_eq!(c.read32(USB, 4), 0xf2900002);
}

#[test]
fn reject_loss_before_any_decode_even_if_an_earlier_function_needs_repair() {
    let (mut c, e) = sony();
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    c.set(ISA, 0x74, 0);
    for (b, o, v) in [
        (USB, 0, 0xffff_ffff),
        (USB, 4, 6),
        (USB, 0x44, 3),
        (USB, 0x3c, 0x209),
        (USB, 0x10, 0xe9000000),
        (USB, 0x40, 0x4001),
        (PMU, 8, 7),
        (RICOH, 0x18, 0x00020100),
        (RICOH, 4, 4),
        (1 << 8, 0, 0x10101234),
        (31 << 3, 0, 0x10101234),
    ] {
        let mut faulty = c.clone();
        faulty.set(b, o, v);
        assert!(old.restore(&mut faulty, &e, true).is_err(), "{b:x}:{o:x}");
        assert!(faulty.writes.is_empty());
    }
}

#[test]
fn changed_ali_link_and_stuck_restore_do_not_report_ready() {
    let (mut c, e) = sony();
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    c.set(ISA, 0x48, 0);
    assert!(
        Snapshot::read(&mut c, &e, false)
            .unwrap()
            .valid_routes(&e)
            .is_err()
    );
    c.stuck = Some((ISA, 0x48));
    assert!(old.restore(&mut c, &e, true).is_err());
    assert!(c.writes.iter().all(|w| w.0 == ISA));
}

#[test]
fn firmware_gate_allows_only_sony_usb_gpio_field() {
    let (mut c, e) = sony();
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    c.set(PMU, 0x88, 0xf3 << 16);
    assert!(old.firmware_write(&mut c, PMU.into(), 0x8a, 1, 0xf0));
    for (b, o, n, v) in [
        (PMU, 0x8a, 1, 0xf4),
        (PMU, 0x8a, 1, 0x1f0),
        (PMU, 0x8a, 2, 0),
        (PMU, 4, 2, 7),
        (ISA, 0x79, 1, 0),
        (USB, 0x8a, 1, 0xf0),
    ] {
        assert!(!old.firmware_write(&mut c, b.into(), o, n, v));
    }
    c.set(PMU, 0, 0xffffffff);
    assert!(!old.firmware_write(&mut c, PMU.into(), 0x8a, 1, 0xf0));
}

#[test]
fn piix3_pic_router_bytes_and_intline_readback() {
    let mut c = Space::default();
    let e = alloc::vec![
        c.func(8, PIIX3, 0x060100, false),
        c.func(USB, 0x003f106b, 0x0c0310, true)
    ];
    c.set(8, 0x60, 0x0b0b0a0a);
    c.set(USB, 0x3c, 0x10b);
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    old.valid_routes(&e).unwrap();
    c.set(8, 0x60, 0x0b800a0a);
    c.set(USB, 0x3c, 0x1ff);
    c.stuck = Some((USB, 0x3c));
    assert!(old.restore(&mut c, &e, true).is_err());
    assert_eq!(c.writes, [(8, 0x62, 1, 11), (USB, 0x3c, 1, 11)]);
}
#[test]
fn check_verifies_the_retained_irq_binding_not_just_a_valid_irq_number() {
    let (mut c, mut e) = sony();
    e[1].bound = Some(0x10b);
    assert!(
        Snapshot::read(&mut c, &e, true)
            .unwrap()
            .valid_routes(&e)
            .is_err()
    );
    e[1].bound = Some(0x109);
    Snapshot::read(&mut c, &e, true)
        .unwrap()
        .valid_routes(&e)
        .unwrap();
    let mut c = Space::default();
    let mut e = alloc::vec![
        c.func(8, PIIX3, 0x060100, false),
        c.func(USB, 0x003f106b, 0x0c0310, true)
    ];
    c.set(USB, 0x3c, 0x10b);
    e[1].bound = Some(0x10b);
    c.set(8, 0x60, 0x0b0b0a0a); // slot 15 pin A: PIRQC
    Snapshot::read(&mut c, &e, true)
        .unwrap()
        .valid_routes(&e)
        .unwrap();
    c.set(8, 0x60, 0x0b800a0a);
    assert!(
        Snapshot::read(&mut c, &e, true)
            .unwrap()
            .valid_routes(&e)
            .is_err()
    );
}

#[test]
fn cancel_or_wake_restores_only_gpio_bits_pts_may_change() {
    let (mut c, e) = sony();
    c.set(PMU, 0x88, 0xf3 << 16);
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    c.set(PMU, 0x88, 0x8b400010);
    c.stuck = Some((PMU, 0x8a));
    assert!(old.restore(&mut c, &e, true).is_err());
    c.stuck = None;
    old.restore(&mut c, &e, true).unwrap();
    assert_eq!(c.read32(PMU, 0x88), 0x8b430010);
    assert!(c.writes.iter().all(|w| *w == (PMU, 0x8a, 1, 0x43)));
}

#[test]
fn only_the_crusoe_cpu_host_bridge_has_a_fixed_master_bit() {
    for (bdf, id, class, command, allowed) in [
        (0, 0x0395_1279, 0x060000, 6, true),
        (0, 0x0395_1279, 0x060000, 0xffff, false),
        (0, 0x0395_1279, 0x060000, 2, false),
        (8, 0x0395_1279, 0x060000, 6, false),
        (0, 0x0395_1279, 0x050000, 6, false),
        (0, 0x0396_1279, 0x060000, 6, false),
    ] {
        let (mut c, mut e) = sony();
        e.push(c.func(bdf, id, class, false));
        c.set(bdf, 4, command);
        for check in [true, false] {
            assert_eq!(Snapshot::read(&mut c, &e, check).is_ok(), allowed);
        }
        assert!(c.writes.is_empty());
    }
}

fn i440fx() -> (Space, Snapshot, Vec<Expected>) {
    let mut c = Space::default();
    let e = alloc::vec![
        c.func(0, I440FX, 0x060000, false),
        c.func(8, PIIX3, 0x060100, false),
        c.func(USB, 0x003f106b, 0x0c0310, true),
    ];
    c.set(0, 4, 0x103);
    c.set(USB, 4, 0x103);
    c.set(USB, 0x10, 0xfd000008);
    c.set(USB, 0x14, 0xc201);
    c.set(USB, 0x30, 0xfebc0000);
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    c.set(0, 4, 0);
    c.set(USB, 4, 0);
    c.set(USB, 0x10, 8);
    c.set(USB, 0x14, 1);
    c.set(USB, 0x30, 0);
    (c, old, e)
}

#[test]
fn piix_wake_restores_reset_bars_before_any_command_or_irq_write() {
    let (mut c, old, e) = i440fx();
    old.restore(&mut c, &e, true).unwrap();
    assert_eq!(
        c.writes,
        [
            (USB, 0x10, 4, 0xfd000008),
            (USB, 0x14, 4, 0xc201),
            (USB, 0x30, 4, 0xfebc0000),
            (0, 4, 2, 0x103),
            (USB, 4, 2, 0x103)
        ]
    );
}

#[test]
fn piix_refuses_non_reset_mappings_and_command_before_any_write() {
    let (c, old, e) = i440fx();
    for (off, live) in [
        (0x10, 0xfe000008),
        (0x10, 0),
        (0x14, 0),
        (0x30, 1),
        (4, 1),
        (4, 2),
        (4, 4),
        (4, 0x40),
        (0x3c, 0x100),
    ] {
        let mut c = c.clone();
        c.set(USB, off, live);
        assert!(old.restore(&mut c, &e, true).is_err(), "{off:x}={live:x}");
        assert!(c.writes.is_empty());
    }
    let mut c = c;
    assert!(old.restore(&mut c, &e, false).is_err());
    assert!(c.writes.is_empty());
    c.stuck = Some((USB, 0x30));
    assert_eq!(
        old.restore(&mut c, &e, true),
        Err(Fault(USB, "BAR restore readback"))
    );
    assert!(c.writes.iter().all(|w| w.1 >= 0x10));
}

#[test]
fn reset_repair_never_treats_wide_bar_high_dword_or_enabled_rom_as_free_address() {
    for (off, parked, reset) in [(0x10, 0xfd00_000c, 0x0c), (0x30, 0xfebc_0001, 0)] {
        let (mut c, _, e) = i440fx();
        c.set(USB, off, parked);
        let old = Snapshot::read(&mut c, &e, false).unwrap();
        c.set(USB, off, reset);
        assert!(old.restore(&mut c, &e, true).is_err());
        assert!(c.writes.is_empty());
    }
}

#[test]
fn never_rewrite_the_processor_bridge_command() {
    let (mut c, mut e) = sony();
    e.push(c.func(0, 0x0395_1279, 0x060000, false));
    c.set(0, 4, 6);
    let old = Snapshot::read(&mut c, &e, false).unwrap();
    c.set(0, 4, 4);
    for wake in [false, true] {
        assert_eq!(
            old.restore(&mut c, &e, wake),
            Err(Fault(0, "changed Transmeta bridge command"))
        );
        assert!(c.writes.is_empty());
    }
}
