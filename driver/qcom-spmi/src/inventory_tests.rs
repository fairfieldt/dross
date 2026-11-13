// SPDX-License-Identifier: GPL-2.0-only
use crate::inventory::*;
use crate::{Entry, Error};

#[test]
fn every_register_the_inventory_reads_is_allowed() {
    // (slave, first address, bytes): the registers named by plan sections 4 and 11.
    let reads: [(u8, u16, u64); 31] = [
        (0, 0x0804, 2), (0, 0x0810, 1), (0, 0x0840, 8), (0, 0x0848, 4), (0, 0x085a, 2), (0, 0x0870, 2), (0, 0x0874, 2),
        (0, 0x088f, 1), (0, 0x08c0, 1), (0, 0x08c2, 1), (0, 0x08c5, 1), (0, 0x08c7, 1), (0, 0x08c8, 1), (0, 0x08ca, 1),
        (0, 0xc404, 2), (0, 0xc410, 1), (0, 0xc440, 3), (0, 0xc446, 1), (0, 0xc504, 2), (0, 0xc510, 1), (0, 0xc540, 3),
        (0, 0xc546, 1), (3, 0xc004, 2), (3, 0xc00a, 3), (3, 0xc046, 1), (3, 0xc04c, 6), (3, 0xc051, 2),
        (3, 0xb340, 8), (3, 0xb540, 8), (3, 0xd045, 3), (3, 0xd004, 2),
    ];
    for (slave, address, bytes) in reads {
        assert!(read_allowed(flat(slave, address), bytes), "{slave}:{address:04x}x{bytes}");
    }
}

#[test]
fn nothing_else_is_readable() {
    for (slave, address) in [
        (0u8, 0x0700u16), (0, 0x0900), (0, 0xc300), (0, 0xc600), (0, 0xc000), (1, 0x0810), (2, 0xc000), (3, 0xb200), (3, 0xb600),
        (3, 0xc100), (3, 0xd100), (3, 0xcfff), (4, 0x0800), (0, 0x1000), (0, 0x0000),
    ] {
        assert!(!read_allowed(flat(slave, address), 1), "{slave}:{address:04x}");
    }
    // A read may not run past the end of its row.
    assert!(!read_allowed(flat(0, 0x08ff), 2));
    assert!(!read_allowed(flat(3, 0xd0ff), 8));
    assert!(!read_allowed(u64::MAX, 8));
    assert!(!read_allowed(flat(0, 0x0810), u64::MAX));
}

#[test]
fn rows_are_whole_peripherals_and_do_not_overlap() {
    for (i, &(_, slave, first, length)) in READ_GRANTS.iter().enumerate() {
        assert_eq!(first & 0xff, 0);
        assert_eq!(length & 0xff, 0);
        assert!(length > 0 && slave < 16);
        for &(_, s2, f2, l2) in &READ_GRANTS[i + 1..] {
            assert!(flat(slave, first) + length as u64 <= flat(s2, f2) || flat(s2, f2) + l2 as u64 <= flat(slave, first));
        }
    }
}

#[test]
fn ppid_pages_of_the_inventory_peripherals_lie_inside_their_rows() {
    for (ppid, name) in [(0x008, "pon"), (0x0c4, "keys"), (0x0c5, "keys"), (0x3b3, "lpg"), (0x3b4, "lpg"), (0x3b5, "lpg"), (0x3c0, "haptics"), (0x3d0, "triled")] {
        assert!(
            READ_GRANTS.iter().any(|&(n, slave, first, length)| {
                let base = flat(slave, first);
                n.contains(name) && page_of_ppid(ppid) >= base && page_of_ppid(ppid) + 0x100 <= base + length as u64
            }),
            "{ppid:03x}"
        );
    }
    assert_eq!(page_of_ppid(0x008), 0x0800);
    assert_eq!(page_of_ppid(0x3c0), 3 << 16 | 0xc000);
}

#[test]
fn packing() {
    let e = Entry { ppid: 0x3c0, write_owner: 2, irq_owner: true, used: true };
    let v = pack_peripheral(100, e, true, 3);
    assert_eq!((v & 0x3ff, (v >> 10) & 7, (v >> 13) & 1, (v >> 14) & 1, (v >> 16) & 0x3ff), (100, 2, 1, 1, 3));
    assert_eq!(failure_code(Error::Denied(5)), (1, 5));
    assert_eq!(failure_code(Error::Timeout(0)), (4, 0));
    assert_eq!(failure_code(Error::UnsupportedVersion(0x2001_0000)), (9, 0x2001_0000));
}

#[test]
fn every_battery_read_is_allowed_and_in_its_named_grant() {
    for read in pmi8998_battery::READS {
        let at = flat(pmi8998_battery::SLAVE, read.address);
        assert!(read_allowed(at, read.bytes as u64), "{:04x}x{}", read.address, read.bytes);
        let grant = pmi8998_battery::grant_for(read).expect("battery grant");
        let (name, first, length) = pmi8998_battery::GRANTS[grant];
        assert!(READ_GRANTS.iter().any(|&row| row == (name, pmi8998_battery::SLAVE, first, length)), "{name}");
    }
    // Nothing else on slave 2 is readable: not the gauge's memory interface, the RRADC, BCL or the PD PHY.
    for address in [0x0000u16, 0x0800, 0x1700, 0x4200, 0x4400, 0x4500, 0xc000] {
        assert!(!read_allowed(flat(2, address), 1), "2:{address:04x}");
    }
}
