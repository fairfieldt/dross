extern crate std;
use super::*;
use std::collections::BTreeMap;
const BRIDGE: u16 = 8;
const CHILD: u16 = 0x100;
#[derive(Clone, Copy, Debug)]
struct Write {
    bdf: u16,
    at: u16,
    width: u8,
    value: u32,
}
struct Fake {
    config: BTreeMap<u16, [u8; 4096]>,
    tables: BTreeMap<(u16, u16), [u32; 4]>,
    writes: Vec<Write>,
    delays: Vec<u32>,
    refuse: Option<(u16, u16)>,
    route_guard: bool,
}
impl Fake {
    fn new() -> Self {
        Self {
            config: BTreeMap::new(),
            tables: BTreeMap::new(),
            writes: Vec::new(),
            delays: Vec::new(),
            refuse: None,
            route_guard: false,
        }
    }
    fn put(&mut self, bdf: u16, at: u16, width: u8, value: u32) {
        let bytes = self.config.entry(bdf).or_insert([0; 4096]);
        bytes[at as usize..at as usize + width as usize]
            .copy_from_slice(&value.to_le_bytes()[..width as usize]);
    }
    fn get(&self, bdf: u16, at: u16, width: u8) -> u32 {
        let Some(bytes) = self.config.get(&bdf) else {
            return u32::MAX;
        };
        let mut out = [0; 4];
        out[..width as usize].copy_from_slice(&bytes[at as usize..at as usize + width as usize]);
        u32::from_le_bytes(out)
    }
    fn device(&mut self, bdf: u16, bridge: bool) {
        self.put(bdf, 0, 4, 0x1234_5678);
        self.put(bdf, 8, 4, if bridge { 0x0604_0001 } else { 0x0300_0001 });
        self.put(bdf, 0xe, 1, u32::from(bridge));
        self.put(bdf, 4, 2, 0x407);
        self.put(bdf, 6, 2, 0xa510); // Includes W1C errors, plus cap-list flag.
        self.put(bdf, 0x34, 1, 0x40);
        self.put(bdf, 0x40, 2, 0x6001);
        self.put(bdf, 0x42, 2, 3);
        self.put(bdf, 0x44, 2, 0x8100); // Pending PME.
        self.put(bdf, 0x60, 2, 0x8005);
        self.put(bdf, 0x62, 2, 0x181);
        self.put(bdf, 0x64, 4, 0xfee0_1000);
        self.put(bdf, 0x68, 4, 1);
        self.put(bdf, 0x6c, 2, 0x45);
        self.put(bdf, 0x70, 4, 0x5555_0000);
        self.put(bdf, 0x74, 4, 0x1234_5678); // Pending MSI bits, never replayed.
        self.put(bdf, 0x80, 2, 0x10);
        self.put(bdf, 0x82, 2, if bridge { 0x42 } else { 2 });
        self.put(bdf, 0x88, 2, 0x2841);
        self.put(bdf, 0x90, 2, 0x42);
        self.put(bdf, 0x10, 4, 0x8000_0004);
        self.put(bdf, 0x14, 4, 2);
        if bridge {
            self.put(bdf, 0x18, 4, 0x0001_0100);
            self.put(bdf, 0x1c, 2, 0xf001);
            self.put(bdf, 0x1e, 2, 0xa500);
            self.put(bdf, 0x20, 4, 0x8000_8000);
            self.put(bdf, 0x24, 4, 0xa000_9001);
            self.put(bdf, 0x28, 4, 3);
            self.put(bdf, 0x2c, 4, 4);
            self.put(bdf, 0x3e, 2, 0x408); // Discard-timer status is W1C.
        }
    }
    fn power_lost(&mut self) {
        for bdf in [BRIDGE, CHILD] {
            self.put(bdf, 4, 2, 0);
            self.put(bdf, 0x10, 4, 0);
            self.put(bdf, 0x14, 4, 0);
            self.put(bdf, 0x44, 2, 0x8003);
            self.put(bdf, 0x62, 2, 0x180);
            self.put(bdf, 0x64, 4, 0);
            self.put(bdf, 0x68, 4, 0);
            self.put(bdf, 0x6c, 2, 0);
            self.put(bdf, 0x70, 4, 0xffff_ffff);
        }
        self.put(BRIDGE, 0x18, 4, 0);
        self.put(BRIDGE, 0x20, 4, 0);
        self.put(BRIDGE, 0x24, 4, 0);
        self.put(BRIDGE, 0x28, 4, 0);
        self.put(BRIDGE, 0x2c, 4, 0);
        self.writes.clear();
        self.route_guard = true;
    }
}
impl Host for Fake {
    fn read(&mut self, bdf: u16, at: u16, width: u8) -> u32 {
        if self.route_guard
            && bdf == CHILD
            && (self.get(BRIDGE, 0x18, 4) != 0x0001_0100 || self.get(BRIDGE, 4, 2) & 3 != 3)
        {
            return u32::MAX;
        }
        self.get(bdf, at, width)
    }
    fn write(&mut self, bdf: u16, at: u16, width: u8, value: u32) {
        self.writes.push(Write {
            bdf,
            at,
            width,
            value,
        });
        if self.refuse == Some((bdf, at)) {
            return;
        }
        for byte in 0..width {
            let offset = at + byte as u16;
            let value = (value >> (byte * 8)) & 255;
            let old = self.get(bdf, offset, 1);
            let next = if matches!(offset, 6 | 7 | 0x1e | 0x1f) {
                old & !value
            } else if offset == 0x3f {
                (value & !4) | (old & 4 & !value)
            } else if offset == 0x45 {
                (value & !0x80) | (old & 0x80 & !value)
            } else {
                value
            };
            self.put(bdf, offset, 1, next);
        }
    }
    fn table_read(&mut self, bdf: u16, entry: u16, word: u8) -> Option<u32> {
        self.tables.get(&(bdf, entry)).map(|e| e[word as usize])
    }
    fn table_write(&mut self, bdf: u16, entry: u16, word: u8, value: u32) -> bool {
        let Some(e) = self.tables.get_mut(&(bdf, entry)) else {
            return false;
        };
        e[word as usize] = value;
        true
    }
    fn delay_ms(&mut self, ms: u32) {
        self.delays.push(ms);
    }
}
fn functions() -> Vec<Function> {
    alloc::vec![
        Function {
            bdf: BRIDGE,
            kernel_owned: false,
            retention: Retention {
                owner: None,
                domain: None,
                irqs: Vec::new()
            }
        },
        Function {
            bdf: CHILD,
            kernel_owned: false,
            retention: Retention {
                owner: Some(2),
                domain: Some(77),
                irqs: alloc::vec![31, 32]
            }
        }
    ]
}
fn fixture() -> (Fake, Vec<Function>, Session) {
    let mut host = Fake::new();
    host.device(BRIDGE, true);
    host.device(CHILD, false);
    (host, functions(), Session::default())
}
fn request(opcode: u8, epoch: u64) -> Request {
    Request {
        opcode,
        epoch,
        iommu_ready: opcode == 2,
    }
}
#[test]
fn bridges_bars_and_interrupts_restore_before_bus_master_thaw_with_same_resources() {
    let (mut h, f, mut s) = fixture();
    let original = f[1].retention.clone();
    s.command(&mut h, &f, request(1, 1)).unwrap();
    assert_eq!(s.state(), State::Frozen);
    for bdf in [BRIDGE, CHILD] {
        assert_eq!(h.get(bdf, 4, 2) & 4, 0);
        assert_eq!(h.get(bdf, 0x62, 2) & 1, 0);
    }
    h.power_lost();
    s.command(&mut h, &f, request(2, 1)).unwrap();
    assert_eq!(s.state(), State::Restored);
    assert_eq!(f[1].retention, original);
    assert!(h.writes.iter().all(|w| w.at != 4 || w.value & 4 == 0));
    assert_eq!(h.get(CHILD, 0x10, 4), 0x8000_0004);
    assert_eq!(h.get(CHILD, 0x14, 4), 2);
    assert_eq!(h.get(CHILD, 0x64, 4), 0xfee0_1000);
    assert_eq!(h.get(CHILD, 0x68, 4), 1);
    assert_eq!(h.get(CHILD, 0x6c, 2), 0x45);
    assert_eq!(h.get(CHILD, 0x70, 4), 0x5555_0000);
    assert_eq!(h.get(CHILD, 0x74, 4), 0x1234_5678);
    assert_eq!(h.get(CHILD, 0x44, 2), 0x8100);
    assert_eq!(h.delays, alloc::vec![10, 10]);
    let first_child = h.writes.iter().position(|w| w.bdf == CHILD).unwrap();
    let bridge_window = h
        .writes
        .iter()
        .position(|w| w.bdf == BRIDGE && w.at == 0x24)
        .unwrap();
    assert!(bridge_window < first_child);
    s.command(&mut h, &f, request(3, 1)).unwrap();
    assert_eq!(s.state(), State::Running);
    for bdf in [BRIDGE, CHILD] {
        assert_eq!(h.get(bdf, 4, 2), 0x407);
    }
}
#[test]
fn restore_requires_iommu_attestation_and_epoch_and_blocks_early_thaw() {
    let (mut h, f, mut s) = fixture();
    s.command(&mut h, &f, request(1, 12)).unwrap();
    h.writes.clear();
    for r in [
        request(3, 12),
        request(2, 11),
        Request {
            opcode: 2,
            epoch: 12,
            iommu_ready: false,
        },
    ] {
        assert_eq!(s.command(&mut h, &f, r).unwrap_err().error, Error::State);
        assert_eq!(s.state(), State::Frozen);
    }
    assert!(h.writes.is_empty());
    s.command(&mut h, &f, request(2, 12)).unwrap();
}
#[test]
fn changed_identity_quarantines_without_replaying_that_devices_configuration() {
    let (mut h, f, mut s) = fixture();
    s.command(&mut h, &f, request(1, 1)).unwrap();
    h.writes.clear();
    h.put(CHILD, 0, 4, 0x2222_3333);
    assert_eq!(
        s.command(&mut h, &f, request(2, 1)).unwrap_err().error,
        Error::Identity
    );
    assert_eq!(s.state(), State::Quarantined);
    assert!(!h.writes.iter().any(|w| w.bdf == CHILD && w.at == 0x10));
    assert!(!h.writes.iter().any(|w| w.bdf == CHILD && w.at == 0x62));
    assert_eq!(h.get(CHILD, 4, 2) & 4, 0);
}
#[test]
fn malformed_capability_chains_and_unsupported_active_translation_fail_before_writes() {
    for mutation in 0..5 {
        let (mut h, f, mut s) = fixture();
        match mutation {
            0 => h.put(CHILD, 0x81, 1, 0x60), // cycle
            1 => h.put(CHILD, 0x61, 1, 0x42), // unaligned
            2 => h.put(CHILD, 0x61, 1, 0x64), // overlapping MSI payload
            3 => {
                h.put(CHILD, 0x100, 4, 0x1000f);
                h.put(CHILD, 0x106, 2, 0x8000);
            }
            _ => {
                h.put(CHILD, 0x100, 4, 0x1000b);
            } // unsupported VSEC
        }
        assert!(s.command(&mut h, &f, request(1, 1)).is_err());
        assert!(h.writes.is_empty());
        assert_eq!(s.state(), State::Running);
    }
}
#[test]
fn bus_master_and_msi_mask_readback_failure_retain_snapshot_and_quarantine() {
    for offset in [4, 0x62, 0x70] {
        let (mut h, f, mut s) = fixture();
        h.refuse = Some((CHILD, offset));
        assert_eq!(
            s.command(&mut h, &f, request(1, 1)).unwrap_err().error,
            Error::Readback
        );
        assert_eq!(s.state(), State::Quarantined);
        assert_eq!(s.count(), 2);
        assert_eq!(f[1].retention.domain, Some(77));
    }
}
#[test]
fn subword_control_writes_do_not_acknowledge_adjacent_w1c_status() {
    let (mut h, f, mut s) = fixture();
    s.command(&mut h, &f, request(1, 1)).unwrap();
    s.command(&mut h, &f, request(2, 1)).unwrap();
    s.command(&mut h, &f, request(3, 1)).unwrap();
    for bdf in [BRIDGE, CHILD] {
        assert_eq!(h.get(bdf, 6, 2), 0xa510);
        assert_eq!(h.get(bdf, 0x44, 2) & 0x8000, 0x8000);
    }
    assert_eq!(h.get(BRIDGE, 0x1e, 2), 0xa500);
    assert_eq!(h.get(BRIDGE, 0x3e, 2), 0x408);
    assert!(
        h.writes
            .iter()
            .filter(|w| [4, 0x44, 0x62].contains(&w.at) || (w.bdf == BRIDGE && w.at == 0x1c))
            .all(|w| w.width == 2)
    );
    // The fake really models W1C, rather than ordinary RAM assignment.
    h.write(CHILD, 4, 4, 0xa510_0407);
    assert_eq!(h.get(CHILD, 6, 2), 0);
}
#[test]
fn changed_domain_or_irq_handles_cannot_be_substituted_during_restore() {
    for change_domain in [true, false] {
        let (mut h, mut f, mut s) = fixture();
        s.command(&mut h, &f, request(1, 1)).unwrap();
        if change_domain {
            f[1].retention.domain = Some(78);
        } else {
            f[1].retention.irqs[0] = 99;
        }
        assert_eq!(
            s.command(&mut h, &f, request(2, 1)).unwrap_err().error,
            Error::Retention
        );
        assert_eq!(s.state(), State::Quarantined);
    }
}
#[test]
fn unknown_dma_owner_fails_but_explicit_kernel_owned_iommu_is_never_written() {
    let (mut h, mut f, mut s) = fixture();
    h.device(2, false);
    f.push(Function {
        bdf: 2,
        kernel_owned: false,
        retention: Retention {
            owner: None,
            domain: None,
            irqs: Vec::new(),
        },
    });
    assert_eq!(
        s.command(&mut h, &f, request(1, 1)).unwrap_err().error,
        Error::Retention
    );
    assert!(h.writes.is_empty());
    f[2].kernel_owned = true;
    s.command(&mut h, &f, request(1, 1)).unwrap();
    s.command(&mut h, &f, request(2, 1)).unwrap();
    s.command(&mut h, &f, request(3, 1)).unwrap();
    assert!(!h.writes.iter().any(|w| w.bdf == 2));
    assert_eq!(h.get(2, 4, 2) & 4, 4);
}
#[test]
fn msix_table_contents_restore_under_function_mask_without_changing_handles() {
    let (mut h, f, mut s) = fixture();
    h.put(CHILD, 0x81, 1, 0xc0);
    h.put(CHILD, 0xc0, 2, 0x11);
    h.put(CHILD, 0xc2, 2, 0x8001);
    h.put(CHILD, 0xc4, 4, 0x1000);
    h.put(CHILD, 0xc8, 4, 0x2000);
    let entries = [[0xfee0_0000, 0, 0x51, 0], [0xfee0_1000, 1, 0x52, 1]];
    for (i, &entry) in entries.iter().enumerate() {
        h.tables.insert((CHILD, i as u16), entry);
    }
    s.command(&mut h, &f, request(1, 1)).unwrap();
    assert_eq!(h.get(CHILD, 0xc2, 2) & 0xc000, 0x4000);
    for entry in h.tables.values_mut() {
        *entry = [0; 4];
    }
    s.command(&mut h, &f, request(2, 1)).unwrap();
    for (i, &entry) in entries.iter().enumerate() {
        assert_eq!(h.tables[&(CHILD, i as u16)], entry);
    }
    assert_eq!(h.get(CHILD, 0xc2, 2), 0x8001);
    assert_eq!(f[1].retention.irqs, alloc::vec![31, 32]);
}
#[test]
fn wire_request_is_strict_and_query_does_not_mutate() {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(b"PPM1");
    bytes[4] = 1;
    bytes[8..].copy_from_slice(&2u64.to_le_bytes());
    assert_eq!(Request::decode(&bytes).unwrap().epoch, 2);
    bytes[5] = 2;
    assert!(Request::decode(&bytes).is_none());
    bytes[5] = 0;
    bytes[6] = 1;
    assert!(Request::decode(&bytes).is_none());
    let (mut h, f, mut s) = fixture();
    s.command(&mut h, &f, request(4, 0)).unwrap();
    assert!(h.writes.is_empty());
    assert_eq!(&s.reply(0)[..4], b"PPM1");
    assert_eq!(s.state(), State::Running);
}
#[test]
fn l1_substate_timing_precedes_parent_then_child_enable_and_aspm() {
    let (mut h, f, mut s) = fixture();
    for bdf in [BRIDGE, CHILD] {
        h.put(bdf, 0x100, 4, 0x1001e);
        h.put(bdf, 0x108, 4, 0x40b6_1e0f);
        h.put(bdf, 0x10c, 4, 0x79);
    }
    s.command(&mut h, &f, request(1, 1)).unwrap();
    h.writes.clear();
    s.command(&mut h, &f, request(2, 1)).unwrap();
    let writes = &h.writes;
    let child_disable = writes
        .iter()
        .position(|w| w.bdf == CHILD && w.at == 0x108 && w.value & 5 == 0)
        .unwrap();
    let parent_disable = writes
        .iter()
        .position(|w| w.bdf == BRIDGE && w.at == 0x108 && w.value & 5 == 0)
        .unwrap();
    let parent_timing = writes
        .iter()
        .position(|w| w.bdf == BRIDGE && w.at == 0x10c)
        .unwrap();
    let child_timing = writes
        .iter()
        .position(|w| w.bdf == CHILD && w.at == 0x10c)
        .unwrap();
    let parent_enable = writes
        .iter()
        .position(|w| w.bdf == BRIDGE && w.at == 0x108 && w.value & 5 == 5)
        .unwrap();
    let child_enable = writes
        .iter()
        .position(|w| w.bdf == CHILD && w.at == 0x108 && w.value & 5 == 5)
        .unwrap();
    assert!(
        child_disable < parent_disable
            && parent_disable < parent_timing
            && parent_timing < child_timing
    );
    assert!(child_timing < parent_enable && parent_enable < child_enable);
    assert!(
        writes
            .iter()
            .enumerate()
            .filter(|(_, w)| w.at == 0x90 && w.value & 3 != 0)
            .all(|(i, _)| i > child_enable)
    );
    assert_eq!(h.get(BRIDGE, 0x108, 4), 0x40b6_1e0f);
    assert_eq!(h.get(CHILD, 0x90, 2), 0x42);
}
#[test]
fn active_l1_substates_without_a_saved_link_partner_refuse_before_mutation() {
    let (mut h, f, mut s) = fixture();
    h.put(CHILD, 0x100, 4, 0x1001e);
    h.put(CHILD, 0x108, 4, 15);
    assert_eq!(
        s.command(&mut h, &f, request(1, 1)).unwrap_err().error,
        Error::Unsupported
    );
    assert!(h.writes.is_empty());
}
#[test]
fn every_validated_standard_bridge_is_frozen_even_without_a_leased_leaf() {
    let (mut h, mut f, mut s) = fixture();
    h.device(0x10, true);
    h.put(0x10, 0x18, 4, 0x0002_0200);
    f.push(Function {
        bdf: 0x10,
        kernel_owned: false,
        retention: Retention {
            owner: None,
            domain: None,
            irqs: Vec::new(),
        },
    });
    s.command(&mut h, &f, request(1, 1)).unwrap();
    assert_eq!(s.count(), 3);
    assert_eq!(h.get(0x10, 4, 2) & 4, 0);
}
#[test]
fn known_amd_vendor_metadata_is_verified_but_never_replayed() {
    let (mut h, f, mut s) = fixture();
    h.put(CHILD, 0, 4, 0x163f_1002);
    h.put(CHILD, 0x81, 1, 0xc0);
    h.put(CHILD, 0xc0, 4, 0x0008_0009);
    h.put(CHILD, 0xc4, 4, 0x0123_1002);
    h.put(CHILD, 0x100, 4, 0x0001_000b);
    h.put(CHILD, 0x104, 4, 0x0101_0001);
    s.command(&mut h, &f, request(1, 1)).unwrap();
    h.writes.clear();
    h.put(CHILD, 0x108, 4, 1);
    assert_eq!(
        s.command(&mut h, &f, request(2, 1)).unwrap_err().error,
        Error::Capability
    );
    assert_eq!(s.state(), State::Quarantined);
    assert!(!h.writes.iter().any(
        |w| w.bdf == CHILD && ((0xc0..0xc8).contains(&w.at) || (0x100..0x110).contains(&w.at))
    ));
}
