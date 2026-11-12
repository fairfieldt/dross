use super::*;

fn identify() -> [u8; 4096] {
    let mut d = [0; 4096];
    d[0..8].copy_from_slice(&1024u64.to_le_bytes());
    d[8..16].copy_from_slice(&1024u64.to_le_bytes());
    d[130] = 12;
    d
}
fn request(op: u8, lba: u64, count: u32) -> [u8; 13] {
    let mut d = [0; 13];
    d[0] = op;
    d[1..9].copy_from_slice(&lba.to_le_bytes());
    d[9..13].copy_from_slice(&count.to_le_bytes());
    d
}
#[test]
fn source_inventory_is_reference_only() {
    assert_eq!(T8112_REFERENCE.validate(), Ok(T8112_REFERENCE));
    assert!(T8112_REFERENCE.matches_t8112());
    let mut d = T8112_REFERENCE;
    d.ans.base = d.nvme.base;
    assert_eq!(d.validate(), Err(EINVAL));
    d = T8112_REFERENCE;
    d.nvme.base = u64::MAX - 4095;
    assert_eq!(d.validate(), Err(EINVAL));
    d = T8112_REFERENCE;
    d.nvme.bytes = 4096;
    assert_eq!(d.validate(), Err(EINVAL));
    d = T8112_REFERENCE;
    d.sart.bytes = 0;
    assert_eq!(d.validate(), Err(EINVAL));
    d = T8112_REFERENCE;
    d.irq += 1;
    assert!(!d.matches_t8112());
}
#[test]
fn source_tcb_offsets_and_endianness() {
    let mut d = [0xa5; 128];
    d[..6].copy_from_slice(&[0, 1, 63, 0, 0x34, 0x12]);
    d[24..32].copy_from_slice(&0x123456789abcdef0u64.to_le_bytes());
    d[32..40].copy_from_slice(&0xfedcba9876543210u64.to_le_bytes());
    assert_eq!(
        TcbObservation::decode(&d),
        Ok(TcbObservation {
            opcode: 0,
            dma_flags: 1,
            tag: 63,
            length: 0x1234,
            prp1: 0x123456789abcdef0,
            prp2: 0xfedcba9876543210,
        })
    );
    for n in 0..128 {
        assert_eq!(TcbObservation::decode(&d[..n]), Err(EINVAL));
    }
    // Unknown fields are observations, not silently claimed safe.
    d[1] = 255;
    assert_eq!(TcbObservation::decode(&d).unwrap().dma_flags, 255);
}
#[test]
fn common_namespace_identity_rejects_unsupported_layouts() {
    let d = identify();
    let n = Namespace::decode(&d).unwrap();
    assert_eq!((n.blocks, n.capacity, n.block_bytes), (1024, 1024, 4096));
    for (at, value) in [
        (25, 16),
        (26, 1),
        (26, 16),
        (29, 1),
        (128, 1),
        (130, 8),
        (130, 13),
    ] {
        let mut bad = d;
        bad[at] = value;
        assert!(Namespace::decode(&bad).is_err(), "{at}:{value}");
    }
    for n in [0, 1, 128, 4095] {
        assert!(Namespace::decode(&d[..n]).is_err());
    }
    let mut bad = d;
    bad[0..8].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(Namespace::decode(&bad).is_err());
    let mut bad = d;
    bad[8..16].copy_from_slice(&1025u64.to_le_bytes());
    assert!(Namespace::decode(&bad).is_err());
    let mut bad = d;
    bad[16..24].copy_from_slice(&1025u64.to_le_bytes());
    assert!(Namespace::decode(&bad).is_err());
    let mut alt = d;
    alt[25] = 1;
    alt[26] = 1;
    alt[134] = 9;
    assert_eq!(Namespace::decode(&alt).unwrap().block_bytes, 512);
}
#[test]
fn readonly_extent_and_common_wire_protocol() {
    let ro = ReadOnly::new(7, &identify(), 100, 16, 16384, 4).unwrap();
    assert_eq!(
        ro.plan(&[0]),
        Ok(Plan::Info {
            block_bytes: 4096,
            blocks: 16
        })
    );
    assert_eq!(ro.plan(&[3]), Ok(Plan::Flush));
    assert_eq!(
        ro.plan(&request(1, 12, 4)),
        Ok(Plan::Read {
            namespace: 7,
            lba: 112,
            count: 4
        })
    );
    assert_eq!(ro.plan(&request(2, 0, 1)), Err(EROFS));
    for (lba, count) in [(0, 0), (0, 5), (16, 1), (15, 2), (u64::MAX, 1)] {
        assert_eq!(ro.plan(&request(1, lba, count)), Err(EINVAL));
    }
    for op in 4..=255 {
        assert_eq!(ro.plan(&request(op, 0, 1)), Err(EINVAL));
    }
    for n in 0..13 {
        assert_eq!(ro.plan(&request(1, 0, 1)[..n]), Err(EINVAL));
    }
    assert_eq!(ro.plan(&[0, 0]), Err(EINVAL));
}
#[test]
fn readonly_constructor_bounds() {
    let d = identify();
    for (ns, first, blocks, window, most) in [
        (0, 0, 1, 4096, 1),
        (u32::MAX, 0, 1, 4096, 1),
        (1, 0, 0, 4096, 1),
        (1, 1024, 1, 4096, 1),
        (1, u64::MAX, 1, 4096, 1),
        (1, 0, 1, 0, 1),
        (1, 0, 1, 4097, 1),
        (1, 0, 1, 2 * 1024 * 1024, 1),
        (1, 0, 1, 4096, 0),
        (1, 0, 1, 4096, 65537),
    ] {
        assert!(ReadOnly::new(ns, &d, first, blocks, window, most).is_err());
    }
    let mut thin = d;
    thin[8..16].copy_from_slice(&512u64.to_le_bytes());
    assert!(ReadOnly::new(1, &thin, 0, 1, 4096, 1).is_err());
    let ro = ReadOnly::new(1, &d, 0, 1024, 4096, 4).unwrap();
    assert_eq!(ro.plan(&request(1, 0, 2)), Err(EINVAL));
}
#[test]
fn tag_space_and_uncertain_completion_never_allow_reuse() {
    for tag in 0..64 {
        let mut s = CommandState::Unpublished;
        s.begin(tag, 10, 20).unwrap();
        assert!(s.begin(tag, 10, 20).is_err());
        s.completion(tag, 3, 29).unwrap();
        assert_eq!(s, CommandState::CompletionObserved { tag, status: 3 });
        assert!(s.begin(tag, 30, 20).is_err());
        s.uncertain();
        assert_eq!(s, CommandState::Retain);
        assert!(s.begin(tag, 30, 20).is_err());
    }
    for (tag, now) in [(2, 11), (1, 30), (1, 31), (1, 9)] {
        let mut s = CommandState::Unpublished;
        s.begin(1, 10, 20).unwrap();
        assert_eq!(s.completion(tag, 0, now), Err(EINVAL));
        assert_eq!(s, CommandState::Retain);
    }
    for (tag, now, limit) in [
        (64, 0, 1),
        (1, 0, 0),
        (1, u64::MAX, 1),
        (1, 1, u64::MAX - 1),
    ] {
        let mut s = CommandState::Unpublished;
        assert!(s.begin(tag, now, limit).is_err());
        assert_eq!(s, CommandState::Unpublished);
    }
}
