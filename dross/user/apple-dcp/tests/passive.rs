use apple_dcp::{Error, inventory, timing};
fn ver(v: [u32; 3]) -> Vec<u8> {
    v.into_iter().flat_map(u32::to_be_bytes).collect()
}
#[test]
fn exact_internal_firmware_and_borrowed_inventory() {
    let fw = ver([13, 5, 0]);
    let compat = ver([13, 3, 0]);
    let regs = [0u8; 16];
    let properties = [
        ("compatible", b"apple,t8112-dcp\0apple,dcp\0".as_slice()),
        ("apple,firmware-version", &fw),
        ("apple,firmware-compat", &compat),
        ("reg", &regs),
    ];
    let info = inventory(properties).unwrap();
    assert_eq!(info.require_13_5(), Ok(()));
    assert!(core::ptr::eq(info.reg.unwrap().as_ptr(), regs.as_ptr()));
    for (f, c, expected) in [
        ([13, 5, 0], [13, 5, 0], Ok(())),
        ([13, 3, 0], [13, 3, 0], Err(Error::Unsupported)),
        ([14, 7, 0], [13, 5, 0], Err(Error::Unsupported)),
        ([13, 5, 0], [13, 3, 1], Err(Error::Unsupported)),
    ] {
        let f = ver(f);
        let c = ver(c);
        let mut p = properties;
        p[1].1 = &f;
        p[2].1 = &c;
        assert_eq!(inventory(p).unwrap().require_13_5(), expected);
    }
    for c in [
        b"apple,t8112-dcpext\0".as_slice(),
        b"apple,dcp\0",
        b"apple,t8112-dcp",
        b"apple,t8112-dcp\0\0",
    ] {
        let mut p = properties;
        p[0].1 = c;
        assert!(inventory(p).is_err());
    }
    assert_eq!(
        inventory(properties.into_iter().chain([properties[1]])).unwrap_err(),
        Error::Duplicate
    );
    for len in 0..21 {
        if len == 12 {
            continue;
        }
        let f = vec![0; len];
        let mut p = properties;
        p[1].1 = &f;
        assert!(inventory(p).is_err());
    }
    assert_eq!(
        inventory(properties[..2].iter().copied()).unwrap_err(),
        Error::Missing
    );
}
fn tag(out: &mut Vec<u8>, kind: u32, size: u32) {
    while out.len() % 4 != 0 {
        out.push(0)
    }
    out.extend((kind << 24 | size).to_le_bytes());
}
fn pair(out: &mut Vec<u8>, key: &[u8], v: i64) {
    tag(out, 9, key.len() as u32);
    out.extend(key);
    tag(out, 4, 64);
    out.extend(v.to_le_bytes());
}
fn dimension() -> Vec<u8> {
    let mut out = 0xd3u32.to_le_bytes().to_vec();
    tag(&mut out, 1, 5);
    for (key, v) in [
        (b"Active".as_slice(), 2560),
        (b"Total", 2720),
        (b"FrontPorch", 48),
        (b"SyncWidth", 32),
        (b"PreciseSyncRate", 60 << 16),
    ] {
        pair(&mut out, key, v);
    }
    out
}
#[test]
fn dimension_golden_and_all_truncations() {
    let bytes = dimension();
    assert_eq!(
        timing::decode(&bytes),
        Ok(timing::Dimension {
            active: 2560,
            total: 2720,
            front_porch: 48,
            sync_width: 32,
            precise_sync_rate: 60 << 16
        })
    );
    for n in 0..bytes.len() {
        assert!(timing::decode(&bytes[..n]).is_err(), "{n}");
    }
    let mut extra = bytes.clone();
    extra.extend([0; 4]);
    assert!(timing::decode(&extra).is_err());
    let mut bad = bytes.clone();
    bad[0] = 0;
    assert!(timing::decode(&bad).is_err());
    bad = bytes.clone();
    bad[7] |= 0x20;
    assert!(timing::decode(&bad).is_err());
    // LAST is metadata; container element counts remain authoritative.
    bad = bytes.clone();
    bad[7] |= 0x80;
    assert_eq!(timing::decode(&bad), timing::decode(&bytes));
}
#[test]
fn geometry_duplicates_unknowns_and_budgets() {
    for (key, v) in [
        (b"Active".as_slice(), 0),
        (b"Active", -1),
        (b"Total", 2559),
        (b"Total", 65536),
        (b"FrontPorch", 160),
        (b"PreciseSyncRate", 0x1_0000_0000),
    ] {
        let mut b = 0xd3u32.to_le_bytes().to_vec();
        tag(&mut b, 1, 5);
        for (k, default) in [
            (b"Active".as_slice(), 2560),
            (b"Total", 2720),
            (b"FrontPorch", 48),
            (b"SyncWidth", 32),
            (b"PreciseSyncRate", 60 << 16),
        ] {
            pair(&mut b, k, if key == k { v } else { default });
        }
        assert_eq!(timing::decode(&b), Err(Error::Bounds));
    }
    let mut b = dimension();
    b[4] = 6;
    pair(&mut b, b"Active", 2560);
    assert_eq!(timing::decode(&b), Err(Error::Duplicate));
    let mut b = dimension();
    b[4] = 6;
    tag(&mut b, 9, 7);
    b.extend(b"Unknown");
    tag(&mut b, 2, 1);
    tag(&mut b, 10, 3);
    b.extend([1, 2, 3]);
    assert!(timing::decode(&b).is_ok());
    b.push(0);
    assert!(timing::decode(&b).is_ok());
    let mut b = dimension();
    b[4] = 6;
    tag(&mut b, 9, 1);
    b.push(b'x');
    for _ in 0..18 {
        tag(&mut b, 2, 1);
    }
    tag(&mut b, 11, 1);
    assert_eq!(timing::decode(&b), Err(Error::Bounds));
    let mut b = dimension();
    b[4] = 6;
    tag(&mut b, 9, 1);
    b.push(b'x');
    tag(&mut b, 2, 0xff_ffff);
    assert_eq!(timing::decode(&b), Err(Error::Bounds));
    assert_eq!(timing::decode(&vec![0; 65537]), Err(Error::Bounds));
}
#[test]
fn corruptions_remain_bounded() {
    let original = dimension();
    for i in 0..original.len() {
        for bit in 0..8 {
            let mut bytes = original.clone();
            bytes[i] ^= 1 << bit;
            let _ = timing::decode(&bytes);
        }
    }
}

#[test]
fn copied_call_extents_and_borrowed_lifetime() {
    let mut bytes = b"123A".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(2u32.to_le_bytes());
    bytes.extend([1, 2, 3, 0, 0]);
    let call = apple_dcp::call::decode(&bytes).unwrap();
    assert_eq!(call.tag, *b"A321");
    assert_eq!(call.input, [1, 2, 3]);
    assert_eq!(call.output_storage, [0, 0]);
    assert!(core::ptr::eq(call.input.as_ptr(), bytes[12..].as_ptr()));
    for n in 0..bytes.len() {
        assert!(apple_dcp::call::decode(&bytes[..n]).is_err());
    }
    let mut bad = bytes.clone();
    bad[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(apple_dcp::call::decode(&bad).is_err());
    bad = bytes.clone();
    bad[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(apple_dcp::call::decode(&bad).is_err());
    bad = bytes.clone();
    bad[0] = 0;
    assert!(apple_dcp::call::decode(&bad).is_err());
    bad = bytes.clone();
    bad.push(0);
    assert!(apple_dcp::call::decode(&bad).is_err());
    assert!(apple_dcp::call::decode(&vec![0; 65537]).is_err());
}
