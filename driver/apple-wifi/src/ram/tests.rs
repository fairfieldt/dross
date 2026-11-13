use super::*;
use alloc::{vec, vec::Vec};
fn identity() -> Identity {
    Identity { chip_raw: 0x10074387, manufacturer: 0x4bf, core_id: 0x83e, core_revision: 18, core_base: CORE_BASE }
}
fn aperture(bytes: u32) -> [Extent; 1] {
    [Extent { base: RAM_BASE, bytes }]
}
fn geometry() -> Geometry {
    Geometry::decode(identity(), 2, &[127, 127], &aperture(0x200000)).unwrap()
}
fn nvram() -> Vec<u8> {
    crate::nvram::pack_normalized(b"boardrev=0x1100\n", [2, 0, 0, 0, 0, 1]).unwrap()
}
#[test]
fn captured_identity_is_cr4_only() {
    for id in [
        Identity { chip_raw: 0x10064387, ..identity() },
        Identity { core_id: 0x847, ..identity() },
        Identity { core_revision: 17, ..identity() },
        Identity { core_base: 0x18000000, ..identity() },
        Identity { manufacturer: 0x43b, ..identity() },
    ] {
        assert_eq!(Geometry::decode(id, 1, &[0], &aperture(8192)), Err(Error::Unsupported));
    }
}
#[test]
fn sizes_units_counts_and_source_limit() {
    assert_eq!(bank_count(0xffff_ffff), MAX_BANKS);
    assert_eq!(bank_bytes(0), 8192);
    assert_eq!(bank_bytes(0x200), 1024);
    assert_eq!(bank_bytes(0x27f), 128 * 1024);
    assert_eq!(bank_bytes(0xffff_fdff), 1024 * 1024);
    assert_eq!(Geometry::decode(identity(), 0, &[], &[]), Err(Error::Malformed));
    assert_eq!(Geometry::decode(identity(), 0x11, &[0], &[]), Err(Error::Malformed));
    assert_eq!(Geometry::decode(identity(), 1, &[0, 0], &[]), Err(Error::Malformed));
    assert_eq!(Geometry::decode(identity(), 5, &[127; 5], &aperture(8 << 20)), Err(Error::Limit));
    assert_eq!(Geometry::decode(identity(), 4, &[127; 4], &aperture(4 << 20)).unwrap().extent().bytes, 4 << 20);
}
#[test]
fn apertures_are_not_capacity_and_holes_overflows_overlaps_refuse() {
    let captured = aperture(0x1f9000);
    assert_eq!(Geometry::decode(identity(), 1, &[0], &captured).unwrap().extent().bytes, 8192);
    assert_eq!(Geometry::decode(identity(), 2, &[127; 2], &captured), Err(Error::Unsupported));
    let split = [Extent { base: RAM_BASE, bytes: 4096 }, Extent { base: RAM_BASE + 4096, bytes: 4096 }];
    assert!(Geometry::decode(identity(), 1, &[0], &split).is_ok());
    for second in [Extent { base: RAM_BASE + 4097, bytes: 4096 }, Extent { base: RAM_BASE + 4095, bytes: 4096 }] {
        assert!(Geometry::decode(identity(), 1, &[0], &[split[0], second]).is_err());
    }
    assert_eq!(Extent { base: u32::MAX, bytes: 1 }.end(), Err(Error::Limit));
    assert!(Geometry::decode(identity(), 1, &[0], &aperture(0)).is_err());
}
#[test]
fn firmware_length_is_not_capacity_and_token_shares_final_word() {
    let fw = vec![0; 1_568_607]; // Receipt length only; entirely modeled bytes.
    let nv = nvram();
    let g = geometry();
    let p = g.placement(&fw, &nv).unwrap();
    assert_eq!(p.firmware.base, RAM_BASE);
    assert_eq!(p.firmware.bytes, 1_568_607);
    assert_eq!(p.nvram.end().unwrap(), g.extent().end().unwrap());
    assert_eq!(p.shared_word, p.nvram.end().unwrap() - 4);
    assert_eq!(p.seed_rtlv.end().unwrap(), p.nvram.base);
    assert_eq!(g.extent().bytes, 2 << 20);
}
#[test]
fn placement_exact_footer_heap_boundary_and_one_byte_over() {
    let g = geometry();
    let nv = nvram();
    let max = g.extent().bytes as usize - nv.len() - 0x108 - 0x11000;
    assert!(g.placement(&vec![0; max], &nv).is_ok());
    assert_eq!(g.placement(&vec![0; max + 1], &nv), Err(Error::Limit));
    assert_eq!(g.placement(&vec![0; 2 << 20], &nv), Err(Error::Limit));
}
#[test]
fn override_and_malformed_packed_data_refuse() {
    let mut fw = vec![0; 0x74];
    let mut nv = nvram();
    let g = geometry();
    assert_eq!(g.placement(&fw[..0x73], &nv), Err(Error::Truncated));
    fw[0x6c..0x70].copy_from_slice(&0x534d4152u32.to_le_bytes());
    assert_eq!(g.placement(&fw, &nv), Err(Error::Unsupported));
    fw[0x6c..0x70].fill(0);
    nv[0] = 0; // Content admission stays in nvram::pack, not a second parser.
    let n = nv.len();
    nv[n - 1] ^= 1;
    assert_eq!(g.placement(&fw, &nv), Err(Error::Malformed));
    assert_eq!(g.placement(&fw, &nv[..n - 1]), Err(Error::Malformed));
    assert_eq!(g.placement(&fw, &[]), Err(Error::Malformed));
}
#[test]
fn exact_trace_requires_passive_owner_before_cap_then_selector_read_pairs() {
    let mut p = DiscoveryPlan::modeled(identity(), 0x11, 100, 10).unwrap();
    let expected = [
        Operation::RequireQualifiedPassiveOwner,
        Operation::ReadCapability { address: CORE_BASE + 4 },
        Operation::WriteBankSelector { address: CORE_BASE + 0x40, value: 0 },
        Operation::ReadBankInfo { address: CORE_BASE + 0x44 },
        Operation::WriteBankSelector { address: CORE_BASE + 0x40, value: 1 },
        Operation::ReadBankInfo { address: CORE_BASE + 0x44 },
    ];
    for op in expected {
        assert_eq!(p.next(11).unwrap(), Some(op));
    }
    assert_eq!(p.next(12), Ok(None));
}
#[test]
fn original_deadline_and_regression_are_terminal_at_every_step() {
    for step in 0..62 {
        let mut p = DiscoveryPlan::modeled(identity(), 0xff, 100, 10).unwrap();
        for _ in 0..step {
            assert!(p.next(20).unwrap().is_some());
        }
        assert_eq!(p.next(100), Err(Error::TimedOut));
        assert_eq!(p.next(21), Err(Error::Stale));
    }
    let mut p = DiscoveryPlan::modeled(identity(), 1, 100, 10).unwrap();
    assert_eq!(p.next(9), Err(Error::TimedOut));
    assert_eq!(p.next(10), Err(Error::Stale));
    assert!(DiscoveryPlan::modeled(identity(), 1, u64::MAX, 10).is_err());
    assert!(DiscoveryPlan::modeled(identity(), 1, 10, 10).is_err());
}
