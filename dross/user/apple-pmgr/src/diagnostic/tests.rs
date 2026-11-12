use super::*;
#[test]
fn fixed_private_diagnostic_roundtrip_and_shape_rejections() {
    let mut d = Diagnostic::default();
    d.site = Site::DenyAdvance;
    d.policy = 2;
    d.advances = 7;
    d.advance_phase = 1;
    d.call_error = 4;
    let mut s = Snapshot::default();
    s.epoch = 1;
    s.phase = 12;
    s.error = 10;
    s.irq_seen = 1;
    s.irq_at_ns = 55;
    s.irq_duplicate = 1;
    s.irq_source = 769;
    s.attempted_store = 1;
    d.cache(&s);
    d.mismatch(24, 0, 0x106);
    let b = d.encode();
    assert_eq!(Diagnostic::decode(&b), Some(d));
    for n in 0..b.len() {
        assert_eq!(Diagnostic::decode(&b[..n]), None);
    }
    for i in 0..8 {
        let mut bad = b;
        bad[i] ^= 1;
        assert_eq!(Diagnostic::decode(&bad), None);
    }
    for i in [0, 1, 2, 13, 14, 15, 16] {
        let mut bad = b;
        bad[8 + i * 8..16 + i * 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(Diagnostic::decode(&bad), None);
    }
    let mut bad = d;
    bad.flags = 0;
    assert_eq!(Diagnostic::decode(&bad.encode()), None);
    let mut bad = d;
    bad.flags = 1;
    assert_eq!(Diagnostic::decode(&bad.encode()), None);
    let mut bad = d;
    bad.word = 0;
    assert_eq!(Diagnostic::decode(&bad.encode()), None);
}

#[test]
fn unsupported_cache_metadata_never_reuses_or_invents_a_refusal_word() {
    for case in 0..10 {
        let mut d = Diagnostic {
            site: Site::DenyAdvance,
            call_error: dross_abi::Error::Busy as u64,
            advance_phase: 1,
            advances: 54,
            ..Default::default()
        };
        d.mismatch(24, 0x106, 0); // stale data must be removed even on bad metadata.
        let mut s = Snapshot {
            version: 1,
            scope: dross_abi::sio_admac_deny::SCOPE,
            epoch: 1,
            phase: 12,
            error: 5,
            ..Default::default()
        };
        match case {
            0 => s.version = 0,
            1 => s.scope = 0,
            2 => s.epoch = 2,
            3 => s.phase = 1,
            4 => s.error = 10,
            5 => d.advance_phase = 0,
            6 => d.call_error = 0,
            7 => d.query_error = 1,
            8 => d.advances = 53,
            _ => s.attempted_store = 1,
        };
        d.cache_failed_advance(&s);
        assert_eq!(d.flags & 2, 0);
        assert_eq!(d.word, 0);
        assert!(d.cached_admission().is_none());
    }
}
