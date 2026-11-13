//! Synthetic DMP tables, never measured core bases from hallow or another Mac.
use super::*;
use alloc::vec;
#[path = "ticket40_prefix.rs"]
mod ticket40;
#[path = "ticket41_prefix.rs"]
mod ticket41;

const SYNTHETIC_GCI: u32 = 0x18824000;
fn cia(id: u16) -> u32 {
    ((BCM as u32) << 20) | ((id as u32) << 8) | 1
}
fn cib(rev: u8, masters: u8) -> u32 {
    ((rev as u32) << 24) | ((masters as u32) << 4) | (1 << 9) | 1
}
fn region(base: u32, size: u8, kind: u8, port: u8) -> u32 {
    base | ((size as u32) << 4) | ((kind as u32) << 6) | ((port as u32) << 8) | 5
}
fn fixture() -> Vec<u32> {
    vec![
        cia(CHIPCOMMON),
        cib(71, 0) | (1 << 19),
        region(0x18000000, 0, 0, 0),
        region(0x18100000, 0, 2, 0),
        cia(GCI),
        cib(9, 0),
        region(SYNTHETIC_GCI, 1, 0, 0),
        cia(0x827),
        cib(45, 0),
        region(0x18830000, 0, 0, 0),
        0x0f,
    ]
}

#[test]
fn source_fields_and_unique_gci_use_the_actual_descriptor_base() {
    let words = fixture();
    let topology = parse(&words).unwrap();
    assert_eq!(topology.words, words.len());
    assert_eq!(topology.components.len(), 3);
    assert_eq!(
        (
            topology.components[0].manufacturer,
            topology.components[0].id,
            topology.components[0].revision
        ),
        (BCM, CHIPCOMMON, 71)
    );
    assert_eq!(
        topology.otp_region(),
        Ok(OtpRegion {
            gci_base: SYNTHETIC_GCI,
            page: SYNTHETIC_GCI + 0x1000,
            offset: 0x13c,
            words: 368
        })
    );
    let mut words = words;
    words[6] = region(SYNTHETIC_GCI + 0x40000, 1, 0, 0);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap().gci_base,
        SYNTHETIC_GCI + 0x40000
    );
}
#[test]
fn a_complete_table_does_not_depend_on_chipid_core_count() {
    // Chipid's core-count field is deliberately not an argument to the parser.
    let mut words = fixture();
    for id in 0x850..0x858 {
        words.pop();
        words.extend_from_slice(&[
            cia(id),
            cib(1, 0),
            region(0x18840000 + (id as u32 - 0x850) * 0x1000, 0, 0, 0),
            0x0f,
        ]);
    }
    let topology = parse(&words).unwrap();
    assert_eq!(topology.components.len(), 11);
    assert!(topology.otp_region().is_ok());
}
#[test]
fn every_truncated_table_or_missing_exact_eot_refuses_topology() {
    let words = fixture();
    for end in 0..words.len() {
        assert!(parse(&words[..end]).is_err(), "prefix{end}");
    }
    for end in [0x1f, u32::MAX, 0x0e] {
        let mut words = fixture();
        *words.last_mut().unwrap() = end;
        assert!(parse(&words).is_err());
    }
    let mut words = fixture();
    words.push(0);
    assert_eq!(parse(&words).unwrap_err().kind, Kind::Descriptor);
}
#[test]
fn component_pair_and_exact_master_descriptor_count_are_checked() {
    let mut words = fixture();
    words[1] = cib(71, 1) | (1 << 19);
    assert_eq!(parse(&words).unwrap_err().kind, Kind::Descriptor);
    words.insert(2, 0x03);
    let topology = parse(&words).unwrap();
    assert_eq!(topology.components[0].master_ports, 1);
    for bad in [0, 3, 5, 0x0f] {
        let mut words = fixture();
        words[5] = bad;
        assert!(parse(&words).is_err());
    }
    let mut words = fixture();
    words[2] = 7;
    assert_eq!(parse(&words).unwrap_err().kind, Kind::Descriptor);
}
#[test]
fn extended_address_and_size_payloads_are_not_mistaken_for_descriptor_tags() {
    let mut words = fixture();
    words.pop();
    words.extend_from_slice(&[
        cia(0x855),
        cib(2, 0),
        region(0x18850000, 3, 0, 0) | 8,
        0x0f,
        0x3000,
        0x0f,
    ]);
    let topology = parse(&words).unwrap();
    let parsed_region = topology.components.last().unwrap().regions[0];
    assert_eq!(
        (parsed_region.base, parsed_region.bytes),
        (0x0f18850000, 0x3000)
    );
    let mut reads = Vec::new();
    scan(|index| {
        reads.push(index);
        words.get(index).copied().ok_or(Kind::Truncated)
    })
    .unwrap();
    assert_eq!(reads, (0..words.len()).collect::<Vec<_>>());
    let mut words = fixture();
    words.pop();
    words.extend_from_slice(&[
        cia(0x855),
        cib(2, 0),
        region(0x18850000, 3, 0, 0),
        8 | 0x3000,
        0x0f,
        0x0f,
    ]);
    let t = parse(&words).unwrap();
    assert_eq!(t.components.last().unwrap().regions[0].bytes, 0x0f00003000);
}
#[test]
fn oversized_zero_or_overflowing_region_descriptors_are_not_used() {
    let mut words = fixture();
    words[6] = region(SYNTHETIC_GCI, 3, 0, 0);
    words.insert(7, 0);
    assert_eq!(parse(&words).unwrap_err().kind, Kind::Overflow);
    let mut words = fixture();
    words[6] = region(0xfffff000, 1, 0, 0);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Overflow
    );
    let mut words = fixture();
    words[6] = region(SYNTHETIC_GCI, 1, 0, 0) | 8;
    words.insert(7, 1);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Aperture
    );
}
#[test]
fn a_four_k_gci_alone_cannot_authorize_shadow_reads_beyond_its_aperture() {
    let mut words = fixture();
    words[6] = region(SYNTHETIC_GCI, 0, 0, 0);
    let topology = parse(&words).unwrap();
    assert_eq!(topology.components.len(), 3);
    assert_eq!(topology.otp_region().unwrap_err().kind, Kind::Aperture);
    // Another component's regular region cannot be borrowed.
    words[9] = region(SYNTHETIC_GCI + 0x1000, 0, 0, 0);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Aperture
    );
}
#[test]
fn only_contiguous_unambiguous_same_gci_slave_port_regions_cover_otp() {
    let mut words = fixture();
    words[6] = region(SYNTHETIC_GCI, 0, 0, 0);
    words.insert(7, region(SYNTHETIC_GCI + 0x1000, 0, 0, 0));
    assert!(parse(&words).unwrap().otp_region().is_ok());
    for (base, kind, port) in [
        (SYNTHETIC_GCI + 0x2000, 0, 0),
        (SYNTHETIC_GCI + 0x1000, 0, 1),
        (SYNTHETIC_GCI + 0x1000, 1, 0),
        (SYNTHETIC_GCI + 0x1000, 2, 0),
        (SYNTHETIC_GCI + 0x1000, 3, 0),
    ] {
        let mut bad = words.clone();
        bad[7] = region(base, 0, kind, port);
        if port == 1 {
            bad[5] = (bad[5] & !(31 << 9)) | (2 << 9);
        }
        if kind == 2 {
            bad[5] |= 1 << 19;
        }
        if kind == 3 {
            bad[5] |= 1 << 14;
        }
        assert_eq!(
            parse(&bad).unwrap().otp_region().unwrap_err().kind,
            Kind::Aperture
        );
    }
    let mut words = fixture();
    words.insert(7, region(SYNTHETIC_GCI + 0x1000, 0, 0, 0));
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Ambiguous
    );
    let mut words = fixture();
    words.insert(7, words[6]);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Ambiguous
    );
}
#[test]
fn missing_duplicated_wrong_manufacturer_or_wrong_chipcommon_refuses_otp() {
    let mut words = fixture();
    words[4] = cia(0x855);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Missing
    );
    let mut words = fixture();
    words[4] = 0x43b00000 | ((GCI as u32) << 8) | 1;
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Missing
    );
    let mut words = fixture();
    words[7] = cia(GCI);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Ambiguous
    );
    let mut words = fixture();
    words[2] = region(0x18800000, 0, 0, 0);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Aperture
    );
    let mut words = fixture();
    words[7] = cia(CHIPCOMMON);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Ambiguous
    );
}
#[test]
fn raw_word_and_component_budgets_stop_before_a_read_past_their_limit() {
    let mut reads = Vec::new();
    assert_eq!(
        scan(|index| {
            reads.push(index);
            Ok(0)
        })
        .unwrap_err(),
        Error {
            kind: Kind::Limit,
            index: MAX_WORDS
        }
    );
    assert_eq!(reads.len(), MAX_WORDS);
    assert_eq!(reads.last(), Some(&(MAX_WORDS - 1)));
    let mut words = Vec::new();
    for id in 0..MAX_COMPONENTS + 1 {
        words.extend_from_slice(&[cia(id as u16), cib(0, 0)]);
    }
    words.push(0x0f);
    assert_eq!(parse(&words).unwrap_err().kind, Kind::Limit);
    assert_eq!(
        parse(&vec![0; MAX_WORDS + 1]).unwrap_err().kind,
        Kind::Limit
    );
}
#[test]
fn callback_fault_is_terminal_without_a_followup_read() {
    let words = fixture();
    for fail in 0..words.len() {
        let mut calls = 0;
        let error = scan(|index| {
            calls += 1;
            if index == fail {
                Err(Kind::Io)
            } else {
                Ok(words[index])
            }
        })
        .unwrap_err();
        assert_eq!(error.kind, Kind::Io);
        assert_eq!(error.index, fail);
        assert_eq!(calls, fail + 1);
    }
}

#[test]
fn explicit_size_four_or_eight_k_never_replaces_the_first_inline_register_base() {
    for bytes in [0x1000, 0x2000] {
        let mut words = fixture();
        words.insert(6, region(SYNTHETIC_GCI - 0x10000, 3, 0, 0));
        words.insert(7, bytes);
        let topology = parse(&words).unwrap();
        let gci = &topology.components[1];
        assert_eq!(gci.regions[0].bytes, bytes as u64);
        assert_eq!(gci.regions[0].size_kind, SizeKind::Explicit);
        assert_eq!(gci.register_region().unwrap().base, SYNTHETIC_GCI as u64);
        assert_eq!(topology.otp_region().unwrap().gci_base, SYNTHETIC_GCI);
    }
}

#[test]
fn observed_address_ports_must_fit_their_declared_component_ranges() {
    for (word, value) in [
        (5, cib(9, 0) & !(31 << 9)),
        (6, region(SYNTHETIC_GCI, 1, 0, 1)),
        (3, region(0x18100000, 0, 3, 0)),
    ] {
        let mut words = fixture();
        words[word] = value;
        assert_eq!(parse(&words).unwrap_err().kind, Kind::Descriptor);
    }
}

#[test]
fn actual_ticket40_upper_half_extent_is_valid_but_prefix_is_still_incomplete() {
    let mut calls = Vec::new();
    assert_eq!(
        scan(|index| {
            calls.push(index);
            ticket40::WORDS.get(index).copied().ok_or(Kind::Truncated)
        }),
        Err(Error {
            kind: Kind::Truncated,
            index: 20
        })
    );
    assert_eq!(calls, (0..=20).collect::<Vec<_>>());
    // Consume only the actual address and its three contextual payload words.
    // No synthetic terminator or continuation fabricates a hardware topology.
    let mut cursor = Cursor {
        read: |i| ticket40::WORDS.get(16 + i).copied().ok_or(Kind::Truncated),
        index: 0,
        peek: None,
    };
    let parsed = cursor.region().unwrap();
    assert_eq!(cursor.index, 4);
    assert_eq!(
        (
            parsed.base,
            parsed.bytes,
            parsed.port,
            parsed.kind,
            parsed.size_kind
        ),
        (
            1u64 << 63,
            1u64 << 63,
            1,
            RegionKind::Slave,
            SizeKind::Explicit
        )
    );
    assert_eq!(parsed.end(), Some(1u128 << 64));
    assert_eq!(ticket40::SNAPSHOT_SHA256.len(), 64);
}

#[test]
fn full_u64_address_space_endpoint_is_permitted_but_larger_extents_and_zero_are_not() {
    for (base, size, valid) in [
        (1u64 << 63, 1u64 << 63, true),
        (0xfffffffefffff000, 0x100001000, true),
        (0xfffffffeffffe000, 4096, true),
        (0xfffffffefffff000, 0x100002000, false),
        ((1u64 << 63) + (1u64 << 32), 1u64 << 63, false),
        (0, 0, false),
    ] {
        let words = [
            (base as u32 & 0xfffff000) | 0x3d,
            (base >> 32) as u32,
            (size as u32 & 0xfffff000) | 8,
            (size >> 32) as u32,
        ];
        let mut cursor = Cursor {
            read: |i| words.get(i).copied().ok_or(Kind::Truncated),
            index: 0,
            peek: None,
        };
        match cursor.region() {
            Ok(region) => {
                assert!(valid);
                assert_eq!(region.end(), Some(base as u128 + size as u128));
            }
            Err(error) => {
                assert!(!valid);
                assert_eq!(error.kind, Kind::Overflow);
            }
        }
    }
}

#[test]
fn a_wide_upper_half_region_never_expands_low_gci_otp_coverage() {
    // This remains a synthetic negative coverage test, separate from the
    // actual incomplete ticket40 prefix above.
    let mut words = fixture();
    words[6] = region(SYNTHETIC_GCI, 0, 0, 0);
    words.pop();
    words.extend_from_slice(&[
        cia(0x855),
        cib(1, 0),
        0x0000003d,
        0x80000000,
        8,
        0x80000000,
        15,
    ]);
    let topology = parse(&words).unwrap();
    assert_eq!(
        topology.components.last().unwrap().regions[0].end(),
        Some(1u128 << 64)
    );
    assert_eq!(topology.otp_region().unwrap_err().kind, Kind::Aperture);
}

#[test]
fn actual_ticket41_zero_slave_component_remains_metadata_and_prefix_needs_its_next_word() {
    let mut calls = Vec::new();
    assert_eq!(
        scan(|index| {
            calls.push(index);
            ticket41::WORDS.get(index).copied().ok_or(Kind::Truncated)
        }),
        Err(Error {
            kind: Kind::Truncated,
            index: 153
        })
    );
    assert_eq!(calls, (0..=153).collect::<Vec<_>>());
    assert_eq!(
        &ticket41::WORDS[148..],
        &[0x43b03101, 0x00080011, 0x00000b03, 0x1810a085, 0x43b03101]
    );
    assert_eq!(ticket41::SNAPSHOT_SHA256.len(), 64);
}

#[test]
fn zero_slave_metadata_uses_wrapper_ordinals_without_relaxing_register_core_ports() {
    // Independent synthetic policy matrix, never a completed hardware prefix.
    for (slaves, wrappers, port, valid) in [
        (0, 1, 0, true),
        (0, 1, 1, false),
        (0, 0, 0, false),
        (1, 1, 0, true),
        (1, 1, 1, false),
        (2, 1, 0, false),
        (2, 1, 1, true),
    ] {
        let words = vec![
            0x43b03101,
            ((slaves as u32) << 9) | ((wrappers as u32) << 19) | 1,
            region(0x1810a000, 0, 2, port),
            15,
        ];
        match parse(&words) {
            Ok(topology) => {
                assert!(valid);
                let core = &topology.components[0];
                assert!(core.register_region().is_none());
            }
            Err(error) => {
                assert!(!valid);
                assert_eq!(error.kind, Kind::Descriptor);
            }
        }
    }
    for kind in [0, 1] {
        let words = vec![0x43b03101, 0x00080001, region(0x1810a000, 0, kind, 0), 15];
        assert_eq!(parse(&words).unwrap_err().kind, Kind::Descriptor);
    }
    // A GCI-shaped component with no slave/register space cannot acquire OTP
    // authority merely because its wrapper metadata is well formed.
    let mut words = fixture();
    words[5] = 1 << 19 | 1;
    words[6] = region(SYNTHETIC_GCI, 0, 2, 0);
    assert_eq!(
        parse(&words).unwrap().otp_region().unwrap_err().kind,
        Kind::Missing
    );
}
