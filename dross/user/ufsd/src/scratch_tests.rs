use super::*;
use crate::fake::{self, Event, Fault, Match, Rig};
use std::{cell::RefCell, rc::Rc};
#[derive(Clone)]
struct Cpu(Rc<RefCell<Vec<u8>>>);
impl Window for Cpu {
    fn len(&self) -> usize {
        self.0.borrow().len()
    }
    fn write(&self, o: usize, b: &[u8]) {
        self.0.borrow_mut()[o..o + b.len()].copy_from_slice(b)
    }
}
impl ScratchWindow for Cpu {
    fn read(&self, o: usize, b: &mut [u8]) {
        b.copy_from_slice(&self.0.borrow()[o..o + b.len()])
    }
}
fn rig(sparse: bool) -> Rig {
    let r = Rig::phone();
    r.bring_up().unwrap().into_parts();
    let mut h = r.hci();
    h.write(reg::UTRLRSR, 0);
    h.write(reg::UTMRLRSR, 0);
    {
        let mut f = r.fake.borrow_mut();
        f.capabilities = 0x1587031f;
        f.hcs = 0x10f;
        f.is = 0x400;
        f.vendor.insert(reg::VERSION, 0x210);
        f.log.clear();
        f.trace.borrow_mut().clear();
        if sparse {
            f.luns.insert(0, fake::Lu::sparse(4096, 30_437_376));
        }
    }
    r
}
/// Captured typed observations only. Unprinted GPT array bytes are NOT rebuilt.
/// Parser tests below use separate synthetic complete GPTs and explicit refusal.
fn report() -> OsIdentityReport {
    let parts = [
        ("ssd", 6, 7),
        ("persist", 8, 8199),
        ("misc", 8200, 8455),
        ("param", 8456, 8711),
        ("keystore", 8712, 8839),
        ("frp", 8840, 8967),
        ("op2", 8968, 74503),
        ("oem_dycnvbk", 74504, 77063),
        ("oem_stanvbk", 77064, 79623),
        ("reserve1", 79624, 81647),
        ("reserve2", 81648, 83695),
        ("config", 83696, 85823),
        ("system_a", 85824, 817983),
        ("system_b", 817984, 1550143),
        ("odm_a", FIRST, 1575743),
        ("odm_b", 1575744, 1601343),
        ("userdata", 1601344, 30437370),
    ];
    let partitions: Vec<_> = parts
        .into_iter()
        .map(|(name, first, last)| Partition {
            name: name.into(),
            first,
            last,
        })
        .collect();
    let candidates = [
        (12, SYSTEM_KIND, SYSTEM_ID, 0x007b000000000000),
        (14, ODM_KIND, ODM_ID, 0),
    ]
    .into_iter()
    .map(|(i, kind, unique, attributes)| OsEntryIdentity {
        index: i as u32 + 1,
        partition: partitions[i].clone(),
        identity: PartitionIdentity {
            kind,
            unique,
            attributes,
        },
    })
    .collect();
    OsIdentityReport {
        table: GptReport {
            identification: Identification {
                blocks: 30_437_376,
                block_bytes: 4096,
                inquiry: [0; 36],
            },
            header: Header {
                alternate: 30_437_375,
                first_usable: 6,
                last_usable: 30_437_370,
                disk: DISK,
                entries_at: 2,
                entry_count: 32,
                entries_crc: 0xb61223bd,
            },
            partitions,
        },
        header_crcs: [0x700e3e78, 0xc53c8dbf],
        candidates,
    }
}
fn disk(r: &Rig) -> ScratchDisk<fake::Bus, fake::Shared, Cpu> {
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    ScratchDisk::from_report(
        p,
        Cpu(Rc::new(RefCell::new(vec![0xa5; WINDOW_BYTES]))),
        &report(),
    )
    .ok()
    .unwrap()
}
#[test]
fn exact_captured_policy_refuses_every_identity_and_geometry_mismatch() {
    policy(&report()).unwrap();
    for i in 0..16 {
        for bit in 0..8 {
            let mut r = report();
            r.table.header.disk[i] ^= 1 << bit;
            assert!(policy(&r).is_err());
            for c in 0..2 {
                for unique in [false, true] {
                    let mut r = report();
                    let g = if unique {
                        &mut r.candidates[c].identity.unique
                    } else {
                        &mut r.candidates[c].identity.kind
                    };
                    g[i] ^= 1 << bit;
                    assert!(policy(&r).is_err())
                }
            }
        }
    }
    for field in 0..16 {
        let mut r = report();
        match field {
            0 => r.table.identification.blocks -= 1,
            1 => r.table.identification.block_bytes = 512,
            2 => r.table.header.first_usable += 1,
            3 => r.table.header.last_usable -= 1,
            4 => r.table.header.entry_count = 128,
            5 => r.table.header.entries_crc ^= 1,
            6 => r.header_crcs[0] ^= 1,
            7 => r.header_crcs[1] ^= 1,
            8 => r.candidates[1].partition.first += 1,
            9 => r.candidates[1].partition.last -= 1,
            10 => r.candidates[1].index = 16,
            11 => r.candidates[1].identity.attributes = 1,
            12 => r.candidates[1].partition.name = "odm_b".into(),
            13 => r.table.partitions.pop().map(|_| ()).unwrap(),
            14 => r.table.header.alternate ^= 1,
            _ => r.table.header.entries_at ^= 1,
        };
        assert!(policy(&r).is_err())
    }
}
#[test]
fn full_geometry_sparse_model_writes_only_exact_first_and_last_sector_then_flushes() {
    let r = rig(true);
    let mut d = disk(&r);
    assert!(d.window.0.borrow().iter().all(|b| *b == 0));
    d.window.0.borrow_mut()[..4096].fill(0x5a);
    d.write(0, 1).unwrap();
    d.write(BLOCKS - 1, 1).unwrap();
    assert!(d.dirty());
    {
        let f = r.fake.borrow();
        let s = f.luns[&0].sparse.as_ref().unwrap();
        assert_eq!(s.data.len(), 2);
        assert_eq!(s.data[&FIRST], vec![0x5a; 4096]);
        assert_eq!(s.data[&(END - 1)], vec![0x5a; 4096]);
        assert!(s.stable.is_empty());
    }
    d.flush().unwrap();
    assert!(!d.dirty());
    let mut request = [0; 32];
    r.control.read(UCD, &mut request);
    assert_eq!(&request[16..], &range_sync());
    assert_eq!(&request[18..22], &[0, 0x17, 0xa7, 0x40]);
    assert_eq!(&request[23..25], &[8, 0]);
    assert_eq!(request[17], 0);
    assert_eq!(
        r.fake.borrow().luns[&0]
            .sparse
            .as_ref()
            .unwrap()
            .stable
            .len(),
        2
    );
    d.read(0, 1).unwrap();
    assert!(d.window.0.borrow()[..4096].iter().all(|&b| b == 0x5a));
    d.stop().unwrap();
    r.assert_clean();
    for e in &r.fake.borrow().log {
        if let Event::Scsi {
            lun,
            opcode,
            lba,
            count,
        } = e
        {
            assert_eq!(*lun, 0);
            if *opcode == scsi::WRITE_10 {
                assert_eq!(*count, 1);
                assert!((FIRST..END).contains(lba));
            }
        }
    }
}
#[test]
fn client_and_actual_cdb_fences_refuse_before_any_doorbell() {
    let r = rig(true);
    let mut d = disk(&r);
    let doors = r.fake.borrow().doorbells;
    for (l, c) in [(0, 0), (0, 17), (BLOCKS, 1), (BLOCKS - 1, 2), (u64::MAX, 1)] {
        assert_eq!(d.write(l, c), Err(Error::OutOfRange));
        assert_eq!(d.read(l, c), Err(Error::OutOfRange));
    }
    for l in [0, 1, FIRST - 1, END, 30_437_375] {
        let c = scsi::read_write_10(scsi::WRITE_10, l, 1).unwrap();
        assert!(d.write_request(&c, &[9; 4096]).is_err());
    }
    let c = scsi::read_write_10(scsi::WRITE_10, FIRST, 1).unwrap();
    for index in [0, 1, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
        let mut bad = c;
        bad[index] ^= 1;
        assert!(d.write_request(&bad, &[9; 4096]).is_err());
    }
    assert!(d.write_request(&c, &[9; 4095]).is_err());
    for i in 0..16 {
        let mut c = range_sync();
        c[i] ^= 1;
        assert_eq!(d.flush_request(&c), Err(Error::Refused(Refusal::Gate)));
    }
    assert_eq!(r.fake.borrow().doorbells, doors);
    d.stop().unwrap();
}
#[test]
fn malformed_backup_and_protected_unit_refuse_before_media_writes() {
    let r = rig(false);
    r.fake.borrow_mut().luns.get_mut(&0).unwrap().data[255 * 4096 + 16] ^= 1;
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    let (mut p, e) = ScratchDisk::open(p, Cpu(Rc::new(RefCell::new(vec![0; WINDOW_BYTES]))))
        .err()
        .unwrap();
    assert_eq!(e, Error::Refused(Refusal::BadGpt(gpt::GptError::HeaderCrc)));
    p.finish().unwrap();
    assert!(!r.fake.borrow().log.iter().any(|e| matches!(
        e,
        Event::Scsi {
            opcode: scsi::WRITE_10,
            ..
        }
    )));
    let r = rig(true);
    r.fake.borrow_mut().luns.get_mut(&0).unwrap().write_protect = 1;
    let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
    p.identify_lun0().unwrap();
    let doors = r.fake.borrow().doorbells;
    let (mut p, e) = ScratchDisk::open(p, Cpu(Rc::new(RefCell::new(vec![0; WINDOW_BYTES]))))
        .err()
        .unwrap();
    assert_eq!(e, Error::Refused(Refusal::LunWriteProtected));
    assert_eq!(r.fake.borrow().doorbells, doors);
    p.finish().unwrap();
}
#[test]
fn write_and_flush_uncertainty_never_retry_restore_reclaim_or_report_success() {
    for opcode in [scsi::WRITE_10, scsi::SYNCHRONIZE_CACHE_10] {
        for fault in [
            Fault::Hang,
            Fault::Short,
            Fault::Status(2),
            Fault::Response(1),
        ] {
            let r = rig(true);
            let mut d = disk(&r);
            r.fake.borrow_mut().inject(Match::Scsi(opcode), fault);
            let result = if opcode == scsi::WRITE_10 {
                d.write(0, 1)
            } else {
                d.flush()
            };
            assert!(result.is_err());
            assert!(d.uncertain());
            let doors = r.fake.borrow().doorbells;
            assert!(d.write(0, 1).is_err());
            assert!(d.read(0, 1).is_err());
            assert!(d.flush().is_err());
            assert!(d.stop().is_err());
            assert_eq!(r.fake.borrow().doorbells, doors);
        }
    }
}
#[test]
fn dirty_source_cache_sync_is_real_and_never_discarded_as_destination() {
    for skip in [false, true] {
        let r = rig(true);
        let mut d = disk(&r);
        if skip {
            r.control.skip_flush(SMALL, SMALL_BYTES)
        }
        d.window.0.borrow_mut()[..4096].fill(0x9b);
        d.write(0, 1).unwrap();
        assert_eq!(
            r.fake.borrow().luns[&0].sparse.as_ref().unwrap().data[&FIRST] == vec![0x9b; 4096],
            !skip
        );
        d.stop().unwrap();
    }
}

#[test]
fn full2048_block_provision_readback_and_stable_media_never_touch_other_extents() {
    let r = rig(true);
    let mut d = disk(&r);
    let mut image = vec![0; BYTES];
    for (i, b) in image.iter_mut().enumerate() {
        *b = ((i * 13 + 7) % 251) as u8;
    }
    assert_eq!(d.provision(&image[..BYTES - 1]), Err(Error::BadMemory));
    d.provision(&image).unwrap();
    let s = d.stats();
    assert_eq!(
        (s.write_attempts, s.writes, s.reads, s.flushes),
        (2048, 2048, 2048, 1)
    );
    assert!(!d.dirty());
    let f = r.fake.borrow();
    let medium = f.luns[&0].sparse.as_ref().unwrap();
    assert_eq!(medium.data.len(), 2048);
    assert_eq!(medium.stable.len(), 2048);
    for (&lba, bytes) in &medium.stable {
        assert!((FIRST..END).contains(&lba));
        let at = (lba - FIRST) as usize * 4096;
        assert_eq!(bytes, &image[at..at + 4096]);
    }
    drop(f);
    d.stop().unwrap();
    r.assert_clean();
}
#[test]
fn the_gpt_survey_reads_each_lun_table_with_read_only_commands_and_skips_boot_luns() {
    let r = rig(false);
    let mut s = GptSurvey::attach(r.hci(), r.control.clone()).unwrap();
    let mut seen = Vec::new();
    for lun in 0..SURVEY_LUNS {
        s.select(lun).unwrap();
        let names = match s.identify() {
            Ok(_) => s.read_gpt().unwrap().table.partitions.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
            Err(e) => vec![format!("{e:?}")],
        };
        seen.push(names);
        if s.uncertain() {
            break;
        }
    }
    assert_eq!(seen[0], ["ssd", "persist", "misc", "userdata", "frp"]);
    assert_eq!(seen[1], [format!("{:?}", Error::Refused(Refusal::BootLun(1)))]);
    assert_eq!(seen[2], ["abl_a", "tz_a", "boot_a"]);
    assert_eq!(seen[3], ["modemst1", "modemst2", "fsg"]);
    assert_eq!(seen.len(), SURVEY_LUNS as usize, "{seen:?}");
    assert!(s.select(SURVEY_LUNS).is_err());
    s.finish().unwrap();
    let f = r.fake.borrow();
    // TEST UNIT READY, REQUEST SENSE, INQUIRY, READ CAPACITY(10) and READ(10); nothing at all to the boot LUN.
    for event in &f.log {
        if let Event::Scsi { lun, opcode, .. } = event {
            assert!([0x00, 0x03, 0x12, 0x25, 0x28].contains(opcode), "{event:?}");
            assert_ne!(*lun, 1, "{event:?}");
        }
    }
    assert!(f.violations.is_empty(), "{:?}", f.violations);
}
