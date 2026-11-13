use qcom_rmtfs::{
    metadata::{self, CAPTURED, Metadata, PARTITIONS, Partition, Refusal},
    wire::Path,
};
#[test]
fn exact_captured_policy_maps_only_four_known_aliases() {
    let p = metadata::validate(&CAPTURED).unwrap();
    for (path, name, first, blocks, bytes) in [
        (Path::Fs1, "modemst1", 32, 512, 2097152),
        (Path::Fs2, "modemst2", 544, 512, 2097152),
        (Path::Fsg, "fsg", 1056, 512, 2097152),
        (Path::Fsc, "fsc", 1568, 32, 131072),
    ] {
        assert_eq!(p.alias(path.name()), Ok(path));
        assert_eq!(p.partition(path), name);
        let s = p.span(path);
        assert_eq!((s.lun, s.first, s.blocks, s.bytes), (5, first, blocks, bytes));
    }
    for name in [
        b"/boot/modem_fsg_oem_1".as_slice(),
        b"/boot/modem_fsg_oem_2",
        b"/oem/nvbk/static",
        b"/oem/nvbk/dynamic",
        b"/oppo/oem_partion",
        b"modemst1",
        b"/boot/modem_fs1/",
        b"/boot/modem_fs1\0",
        b"ALIGN_TO_128K_2",
    ] {
        assert_eq!(p.alias(name), Err(Refusal::Alias));
    }
}
#[test]
fn every_scalar_bit_and_disk_guid_byte_mismatch_is_refused() {
    for bit in 0..8 {
        let mut m = CAPTURED;
        m.lun ^= 1 << bit;
        assert_eq!(metadata::validate(&m), Err(Refusal::Lun));
    }
    for bit in 0..32 {
        for field in 0..3 {
            let mut m = CAPTURED;
            match field {
                0 => m.block_bytes ^= 1 << bit,
                1 => m.entry_count ^= 1 << bit,
                _ => m.entry_array_crc32 ^= 1 << bit,
            };
            assert!(metadata::validate(&m).is_err());
        }
    }
    for bit in 0..64 {
        for field in 0..3 {
            let mut m = CAPTURED;
            match field {
                0 => m.blocks ^= 1 << bit,
                1 => m.usable_first ^= 1 << bit,
                _ => m.usable_last ^= 1 << bit,
            };
            assert!(metadata::validate(&m).is_err());
        }
    }
    for i in 0..16 {
        for bit in 0..8 {
            let mut m = CAPTURED;
            m.disk[i] ^= 1 << bit;
            assert_eq!(metadata::validate(&m), Err(Refusal::Disk));
        }
    }
}
fn refuse(parts: &[Partition<'_>]) {
    let m = Metadata { partitions: parts, ..CAPTURED };
    assert!(metadata::validate(&m).is_err());
}
#[test]
fn every_partition_field_and_guid_bit_mismatch_is_refused() {
    for i in 0..5 {
        for bit in 0..64 {
            for field in 0..3 {
                let mut p = PARTITIONS;
                match field {
                    0 => p[i].first ^= 1 << bit,
                    1 => p[i].last ^= 1 << bit,
                    _ => p[i].attributes ^= 1 << bit,
                };
                refuse(&p);
            }
        }
        for n in 0..16 {
            for bit in 0..8 {
                let mut p = PARTITIONS;
                p[i].kind[n] ^= 1 << bit;
                refuse(&p);
                let mut p = PARTITIONS;
                p[i].unique[n] ^= 1 << bit;
                refuse(&p);
            }
        }
        let original = PARTITIONS[i].name.as_bytes();
        for n in 0..original.len() {
            let mut name = original.to_vec();
            name[n] ^= 1;
            let name = core::str::from_utf8(&name).unwrap();
            let mut p = PARTITIONS;
            p[i].name = name;
            refuse(&p);
        }
        let mut p = PARTITIONS;
        p[i].name = "";
        refuse(&p);
    }
}
#[test]
fn missing_extra_duplicate_reordered_or_oem_partition_refuses() {
    for i in 0..5 {
        let mut p = PARTITIONS.to_vec();
        p.remove(i);
        refuse(&p);
        let mut p = PARTITIONS.to_vec();
        p.insert(i, PARTITIONS[i]);
        refuse(&p);
    }
    for i in 0..5 {
        for j in i + 1..5 {
            let mut p = PARTITIONS;
            p.swap(i, j);
            refuse(&p);
        }
    }
    let mut p = PARTITIONS;
    p[0].name = "oem_stanvbk";
    refuse(&p);
    let mut p = PARTITIONS;
    p[4] = p[3];
    refuse(&p);
}
#[test]
fn the_6t_is_its_own_exact_handset_and_maps_the_same_aliases() {
    use metadata::{FAJITA_CAPTURED, FAJITA_PARTITIONS, HANDSETS};
    let p = metadata::validate(&FAJITA_CAPTURED).unwrap();
    assert_ne!(p, metadata::validate(&CAPTURED).unwrap(), "the 6T is a different handset");
    for (path, name, first, blocks) in [(Path::Fs1, "modemst1", 32, 512), (Path::Fsc, "fsc", 1568, 32)] {
        assert_eq!(p.partition(path), name);
        let s = p.span(path);
        assert_eq!((s.lun, s.first, s.blocks), (5, first, blocks));
    }
    // Same layout as the 6, only the GUIDs and the entry-array CRC differ.
    for (a, b) in FAJITA_PARTITIONS.iter().zip(PARTITIONS.iter()) {
        assert_eq!((a.name, a.first, a.last, a.attributes, a.kind), (b.name, b.first, b.last, b.attributes, b.kind));
        assert_ne!(a.unique, b.unique);
    }
    assert_eq!(HANDSETS.len(), 2);
    // Neither handset's partitions pass under the other's disk, and a GUID bit flip in either is refused.
    assert!(metadata::validate(&Metadata { partitions: &PARTITIONS, ..FAJITA_CAPTURED }).is_err());
    assert!(metadata::validate(&Metadata { partitions: &FAJITA_PARTITIONS, ..CAPTURED }).is_err());
    assert!(metadata::validate(&Metadata { entry_array_crc32: CAPTURED.entry_array_crc32, ..FAJITA_CAPTURED }).is_err());
    for i in 0..5 {
        let mut parts = FAJITA_PARTITIONS;
        parts[i].unique[0] ^= 1;
        assert_eq!(metadata::validate(&Metadata { partitions: &parts, ..FAJITA_CAPTURED }), Err(Refusal::Partition(i)));
    }
    let mut m = FAJITA_CAPTURED;
    m.disk[15] ^= 1;
    assert_eq!(metadata::validate(&m), Err(Refusal::Entries), "an unknown disk is checked against the 6's");
}
