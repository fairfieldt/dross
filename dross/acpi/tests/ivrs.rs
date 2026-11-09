use acpi::{
    Sdt,
    ivrs::{Block, Ivrs},
};

fn wrap(blocks: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 48];
    b[..4].copy_from_slice(b"IVRS");
    b[8] = 1;
    b.extend_from_slice(blocks);
    let len = b.len() as u32;
    b[4..8].copy_from_slice(&len.to_le_bytes());
    b[9] = 0u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)));
    b
}

fn hardware(kind: u8, entries: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; if kind == 0x10 { 24 } else { 40 }];
    b[0] = kind;
    b[4..6].copy_from_slice(&0x80u16.to_le_bytes());
    b[6..8].copy_from_slice(&0x40u16.to_le_bytes());
    b[8..16].copy_from_slice(&0xfed8_0000u64.to_le_bytes());
    b.extend_from_slice(entries);
    let len = b.len() as u16;
    b[2..4].copy_from_slice(&len.to_le_bytes());
    b
}

#[test]
fn alternate_unit_descriptors_and_device_lengths() {
    let entries = [
        2, 0x10, 0, 0, 3, 0, 1, 0, 4, 0xff, 1, 0, 0x42, 0, 2, 0, 0, 0x10, 0, 0,
    ];
    let mut blocks = hardware(0x10, &entries);
    blocks.extend(hardware(0x11, &entries));
    let bytes = wrap(&blocks);
    let table = Sdt::parse(&bytes).unwrap();
    let ivrs = Ivrs::parse(&table).unwrap();
    let mut seen = 0;
    for b in ivrs.blocks() {
        let Block::Hardware(h) = b.unwrap() else {
            panic!()
        };
        assert_eq!(
            (h.base, h.bdf, h.capability, h.segment),
            (0xfed8_0000, 0x80, 0x40, 0)
        );
        let ds: Vec<_> = h.devices().map(Result::unwrap).collect();
        assert_eq!(
            ds.iter()
                .map(|d| (d.kind, d.bdf, d.bytes.len()))
                .collect::<Vec<_>>(),
            [(2, 0x10, 4), (3, 0x100, 4), (4, 0x1ff, 4), (0x42, 0x200, 8)]
        );
        seen += 1;
    }
    assert_eq!(seen, 2);
}

#[test]
fn malformed_blocks_and_entries_terminate() {
    for blocks in [
        &[0x10, 0, 0, 0][..],
        &[0x10, 0, 24, 0, 0, 0],
        &[0x20, 0, 8, 0, 0, 0, 0, 0],
    ] {
        let bytes = wrap(blocks);
        let t = Sdt::parse(&bytes).unwrap();
        let ivrs = Ivrs::parse(&t).unwrap();
        let mut it = ivrs.blocks();
        assert!(it.next().unwrap().is_err());
        assert!(it.next().is_none());
    }
    for entries in [&[0x42, 0, 0, 0][..], &[0xf0, 0, 0, 0], &[0x48, 0]] {
        let bytes = wrap(&hardware(0x11, entries));
        let t = Sdt::parse(&bytes).unwrap();
        let ivrs = Ivrs::parse(&t).unwrap();
        let Block::Hardware(h) = ivrs.blocks().next().unwrap().unwrap() else {
            panic!()
        };
        let mut it = h.devices();
        assert!(it.next().unwrap().is_err());
        assert!(it.next().is_none());
    }
}

#[test]
fn memory_requirements_and_variable_hid_are_retained() {
    let mut hid = vec![0u8; 25];
    hid[0] = 0xf0;
    hid[21] = 3;
    hid[22..].copy_from_slice(b"usb");
    let mut blocks = hardware(0x40, &hid);
    let mut memory = vec![0u8; 32];
    memory[0] = 0x22;
    memory[1] = 7;
    memory[2..4].copy_from_slice(&32u16.to_le_bytes());
    memory[4..6].copy_from_slice(&0x10u16.to_le_bytes());
    memory[6..8].copy_from_slice(&0x20u16.to_le_bytes());
    memory[16..24].copy_from_slice(&0x100000u64.to_le_bytes());
    memory[24..32].copy_from_slice(&0x2000u64.to_le_bytes());
    blocks.extend(memory);
    let bytes = wrap(&blocks);
    let t = Sdt::parse(&bytes).unwrap();
    let ivrs = Ivrs::parse(&t).unwrap();
    let mut it = ivrs.blocks();
    let Block::Hardware(h) = it.next().unwrap().unwrap() else {
        panic!()
    };
    assert_eq!(&h.devices().next().unwrap().unwrap().bytes[22..], b"usb");
    assert!(matches!(
        it.next().unwrap().unwrap(),
        Block::Memory {
            kind: 0x22,
            flags: 7,
            first: 0x10,
            aux: 0x20,
            base: 0x100000,
            len: 0x2000
        }
    ));
    let mut corrupt = bytes.clone();
    corrupt[9] ^= 1;
    assert!(Ivrs::parse(&Sdt::parse(&corrupt).unwrap()).is_err());
}

#[test]
fn deck_aliases_and_firmware_requesters_stay_out_of_pci_domains() {
    let table = Sdt::parse(include_bytes!("steamdeck-lcd/IVRS")).unwrap();
    let ivrs = Ivrs::parse(&table).unwrap();
    let units: Vec<_> = ivrs.blocks().map(|b| match b.unwrap() {
        Block::Hardware(h) => h,
        _ => panic!("unexpected Deck memory requirement"),
    }).collect();
    assert_eq!(units.len(), 3);
    let h = units.last().unwrap();
    assert_eq!((h.kind, h.base, h.bdf, h.capability), (0x40, 0xa0200000, 2, 0x40));
    for bdf in [0x400, 0x403, 0x404, 0x100, 0x300] {
        let p = h.device_policy(bdf).unwrap();
        assert!(p.attachable(), "normal PCI function {bdf:#x}");
        assert_eq!(p.blocked_dte(), [1, 0, 0, 0]);
    }
    for bdf in [1, 2, 0xa0, 0xa5, 0xff00, 0xfffe, 0xffff] {
        assert!(!h.device_policy(bdf).unwrap().attachable(), "protected {bdf:#x}");
    }
    let p = h.device_policy(0xa0).unwrap();
    assert_eq!(p.flags, 0xd7);
    assert_eq!(p.blocked_dte(), [1 | 1 << 62, 1 << 40, 0xc700_0000_0000_0000, 0]);
    assert!(h.device_policy(0xa5).unwrap().shared);
    assert!(h.describes_ioapic());
}
