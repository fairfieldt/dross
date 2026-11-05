extern crate alloc;
use crate::ecm::{Config, mac_string};
use alloc::{vec, vec::Vec};

fn config() -> Vec<u8> {
    let mut b = vec![9, 2, 0, 0, 2, 2, 0, 0x80, 50];
    for d in [
        &[9, 4, 0, 0, 1, 2, 6, 0, 0][..],
        &[5, 0x24, 6, 0, 1],
        &[13, 0x24, 15, 3, 0, 0, 0, 0, 0xea, 5, 0, 0, 0],
        &[7, 5, 0x81, 3, 16, 0, 8],
        &[9, 4, 1, 0, 0, 10, 0, 0, 0],
        &[9, 4, 1, 1, 2, 10, 0, 0, 0],
        &[7, 5, 0x82, 2, 0, 2, 0],
        &[6, 0x30, 3, 0, 0, 0],
        &[7, 5, 0x02, 2, 0, 2, 0],
        &[6, 0x30, 1, 0, 0, 0],
    ] {
        b.extend_from_slice(d);
    }
    let len = b.len() as u16;
    b[2..4].copy_from_slice(&len.to_le_bytes());
    b
}

#[test]
fn union_data_alternate_and_bursts() {
    let b = config();
    let c = Config::parse(&b).unwrap();
    assert_eq!(
        (c.value, c.control, c.data, c.alternate, c.mac_string),
        (2, 0, 1, 1, 3)
    );
    assert_eq!((c.input.number, c.input.mps, c.input.burst), (2, 512, 3));
    assert_eq!((c.output.number, c.output.burst), (2, 1));
    for n in 0..b.len() {
        assert!(Config::parse(&b[..n]).is_none());
    }
    let mut invalid = b.clone();
    invalid[9] = 0;
    assert!(Config::parse(&invalid).is_none());
    invalid.copy_from_slice(&b);
    invalid[26] = 0; // Remove MAC string.
    assert!(Config::parse(&invalid).is_none());
}

#[test]
fn mac_requires_twelve_hex_digits_and_unicast_address() {
    let mut b = vec![26, 3];
    for x in b"02aB34567890" {
        b.extend_from_slice(&[*x, 0]);
    }
    assert_eq!(mac_string(&b), Some([2, 0xab, 0x34, 0x56, 0x78, 0x90]));
    b[4] = b'3';
    assert!(mac_string(&b).is_none());
    b[4] = b'2';
    b[3] = 1;
    assert!(mac_string(&b).is_none());
}

#[test]
fn captured_anker_rtl8153_superspeed_configuration() {
    let bytes = include_bytes!("../tests/data/anker-rtl8153-superspeed.bin");
    let mut pos = bytes[0] as usize;
    let mut configs = Vec::new();
    while pos < bytes.len() {
        assert_eq!(bytes[pos + 1], 2);
        let size = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
        if let Some(c) = Config::parse(&bytes[pos..pos + size]) {
            configs.push(c);
        }
        pos += size;
    }
    assert_eq!(configs.len(), 1);
    let c = configs[0];
    assert_eq!((c.value, c.control, c.data, c.alternate), (2, 0, 1, 1));
    assert_eq!(
        (c.input.number, c.output.number, c.notify.number),
        (1, 2, 3)
    );
    assert_eq!((c.input.mps, c.output.mps, c.notify.mps), (1024, 1024, 16));
    assert_eq!((c.input.burst, c.output.burst), (3, 3));
}
