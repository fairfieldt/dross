//! Derive HID fields independently from captured bytes, then construct reports
//! using those fields instead of the driver's hardcoded byte offsets.
extern crate std;
use super::*;
use std::vec::Vec;
#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    min: u32,
    max: u32,
    size: usize,
    count: usize,
    id: usize,
}
#[derive(Clone, Copy, Debug)]
struct Field {
    id: usize,
    page: u32,
    usage: u32,
    offset: usize,
    size: usize,
    count: usize,
    min: u32,
    max: u32,
}
fn fields() -> (Vec<Field>, [usize; 256]) {
    let mut g = Globals::default();
    let mut stack = Vec::new();
    let mut local = Vec::new();
    let mut fields = Vec::new();
    let mut bits = [0; 256];
    let mut i = 0;
    while i < REPORT_DESCRIPTOR.len() {
        let prefix = REPORT_DESCRIPTOR[i];
        i += 1;
        assert_ne!(prefix, 0xfe);
        let size = [0, 1, 2, 4][(prefix & 3) as usize];
        let mut raw = [0; 4];
        raw[..size].copy_from_slice(&REPORT_DESCRIPTOR[i..i + size]);
        i += size;
        let value = u32::from_le_bytes(raw);
        let tag = prefix >> 4;
        match (prefix >> 2) & 3 {
            1 => match tag {
                0 => g.page = value,
                1 => g.min = value,
                2 => g.max = value,
                7 => g.size = value as usize,
                8 => g.id = value as usize,
                9 => g.count = value as usize,
                10 => stack.push(g),
                11 => g = stack.pop().unwrap(),
                _ => {}
            },
            2 => {
                if tag == 0 {
                    local.push(value);
                }
            }
            0 => {
                if tag == 8 {
                    fields.push(Field {
                        id: g.id,
                        page: g.page,
                        usage: *local.first().unwrap_or(&0),
                        offset: bits[g.id],
                        size: g.size,
                        count: g.count,
                        min: g.min,
                        max: g.max,
                    });
                    bits[g.id] += g.size * g.count;
                }
                local.clear();
            }
            _ => {}
        }
    }
    (fields, bits)
}
fn field(fields: &[Field], page: u32, usage: u32, n: usize) -> Field {
    *fields
        .iter()
        .filter(|f| f.id == 1 && f.page == page && f.usage == usage)
        .nth(n)
        .unwrap()
}
fn put(report: &mut [u8], offset: usize, size: usize, value: u32) {
    for bit in 0..size {
        let at = 8 + offset + bit;
        let mask = 1 << (at % 8);
        if value & (1 << bit) != 0 {
            report[at / 8] |= mask;
        } else {
            report[at / 8] &= !mask;
        }
    }
}
fn contact(report: &mut [u8], fields: &[Field], slot: usize, id: u8, x: u16, y: u16) {
    for (page, usage, value) in [
        (0xd, 0x42, 1),
        (0xd, 0x51, id as u32),
        (1, 0x30, x as u32),
        (1, 0x31, y as u32),
    ] {
        let f = field(fields, page, usage, slot);
        put(report, f.offset, f.size, value);
    }
    let x = field(fields, 1, 0x30, slot);
    let y = field(fields, 1, 0x31, slot);
    put(report, x.offset + x.size, x.size, 700);
    put(report, y.offset + y.size, y.size, 1100);
}
fn report(fields: &[Field], bits: usize, count: u8, scan: u16) -> Vec<u8> {
    let mut bytes = std::vec![0;1+bits.div_ceil(8)];
    bytes[0] = 1;
    let cc = field(fields, 0xd, 0x54, 0);
    put(&mut bytes, cc.offset, cc.size, count as u32);
    let st = field(fields, 0xd, 0x56, 0);
    put(&mut bytes, st.offset, st.size, scan as u32);
    bytes
}
#[test]
fn descriptor_defines_sixty_bytes_with_repeated_position_and_tool_coordinates() {
    let (f, bits) = fields();
    assert_eq!(bits[1], 472);
    assert_eq!(1 + bits[6] / 8, 64);
    assert_eq!(1 + bits[7] / 8, 11);
    assert_eq!(field(&f, 1, 0x30, 0).count, 2);
    assert_eq!(field(&f, 1, 0x31, 0).count, 2);
    assert_eq!(field(&f, 0xd, 0x48, 0).size, 16);
    assert_eq!(field(&f, 0xd, 0x49, 0).size, 16);
    let mut p = report(&f, bits[1], 1, 42);
    contact(&mut p, &f, 0, 1, 123, 456);
    let mut t = Touch::default();
    assert_eq!(
        t.report(&p),
        Some(Contact {
            id: 1,
            x: 456,
            y: 676,
            down: true
        })
    );
    assert_eq!(t.report(&[1; 36]), None);
}
#[test]
fn actual_descriptor_coordinate_count_limits_and_report_ids_are_enforced() {
    let (f, bits) = fields();
    let x = field(&f, 1, 0x30, 0);
    let y = field(&f, 1, 0x31, 0);
    let cc = field(&f, 0xd, 0x54, 0);
    assert_eq!(
        (x.min, x.max, y.min, y.max, cc.min, cc.max),
        (0, 800, 0, 1280, 0, 16)
    );
    for (raw_x, raw_y, expected) in [
        (0, 0, Some((0, 799))),
        (800, 1280, Some((1279, 0))),
        (801, 100, None),
        (100, 1281, None),
    ] {
        let mut p = report(&f, bits[1], 1, 1);
        contact(&mut p, &f, 0, 1, raw_x, raw_y);
        assert_eq!(Touch::default().report(&p).map(|p| (p.x, p.y)), expected);
    }
    let mut p = report(&f, bits[1], 17, 1);
    contact(&mut p, &f, 0, 1, 2, 3);
    assert_eq!(Touch::default().report(&p), None);
    for id in [6, 7] {
        let mut p = std::vec![0;1+bits[id].div_ceil(8)];
        p[0] = id as u8;
        assert_eq!(Touch::default().report(&p), None);
    }
}
#[test]
fn multi_packet_contact_count_completes_before_releasing_the_followed_finger() {
    let (f, bits) = fields();
    let mut t = Touch::default();
    let mut p = report(&f, bits[1], 1, 41);
    contact(&mut p, &f, 0, 4, 123, 456);
    assert!(t.report(&p).unwrap().down);
    let mut p = report(&f, bits[1], 5, 42);
    for i in 0..4 {
        contact(&mut p, &f, i, i as u8, 100, 200);
    }
    assert_eq!(t.report(&p), None);
    let mut unrelated = std::vec![0;64];
    unrelated[0] = 6;
    assert_eq!(t.report(&unrelated), None);
    let mut next = report(&f, bits[1], 0, 42);
    contact(&mut next, &f, 0, 4, 200, 300);
    assert_eq!(
        t.report(&next),
        Some(Contact {
            id: 4,
            x: 300,
            y: 599,
            down: true
        })
    );
    let empty = report(&f, bits[1], 0, 43);
    assert_eq!(
        t.report(&empty),
        Some(Contact {
            id: 4,
            x: 300,
            y: 599,
            down: false
        })
    );
}
