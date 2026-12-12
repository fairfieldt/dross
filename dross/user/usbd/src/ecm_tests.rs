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

fn with_length(mut b: Vec<u8>) -> Vec<u8> {
    let len = b.len() as u16;
    b[2..4].copy_from_slice(&len.to_le_bytes());
    b
}

/// Linux's f_ecm at full speed (drivers/usb/gadget/function/f_ecm.c), as a configfs gadget with only the ECM function
/// presents it on a dwc2: the VAIO's bridge, a Raspberry Pi Zero 2 W (1d6b:0104, device class 2, this one
/// configuration, self-powered, 4 mA). The association, the control interface with its header, union and Ethernet
/// descriptors and a 16-byte notification endpoint polled every 32 ms, then the data interface's empty alternate 0 and
/// its alternate 1 with two 64-byte bulk endpoints.
fn f_ecm_full_speed() -> Vec<u8> {
    let mut b = vec![9, 2, 0, 0, 2, 1, 0, 0xc0, 2];
    for d in [
        &[8, 0x0b, 0, 2, 2, 6, 0, 0][..],
        &[9, 4, 0, 0, 1, 2, 6, 0, 4],
        &[5, 0x24, 0, 0x10, 1],
        &[5, 0x24, 6, 0, 1],
        &[13, 0x24, 15, 5, 0, 0, 0, 0, 0xea, 5, 0, 0, 0],
        &[7, 5, 0x81, 3, 16, 0, 32],
        &[9, 4, 1, 0, 0, 10, 0, 0, 0],
        &[9, 4, 1, 1, 2, 10, 0, 0, 6],
        &[7, 5, 0x82, 2, 64, 0, 0],
        &[7, 5, 0x01, 2, 64, 0, 0],
    ] {
        b.extend_from_slice(d);
    }
    with_length(b)
}

/// QEMU's usb-net (hw/usb/dev-network.c), its second configuration: CDC-ECM, value 1 (the first is RNDIS, value 2).
fn qemu_usb_net_ecm() -> Vec<u8> {
    let mut b = vec![9, 2, 0, 0, 2, 1, 7, 0xc0, 0x32];
    for d in [
        &[9, 4, 0, 0, 1, 2, 6, 0, 0][..],
        &[5, 0x24, 0, 0x10, 1],
        &[5, 0x24, 6, 0, 1],
        &[13, 0x24, 15, 0x0f, 0, 0, 0, 0, 0xea, 5, 0, 0, 0],
        &[7, 5, 0x81, 3, 16, 0, 32],
        &[9, 4, 1, 0, 0, 10, 0, 0, 0],
        &[9, 4, 1, 1, 2, 10, 0, 0, 0],
        &[7, 5, 0x82, 2, 64, 0, 0],
        &[7, 5, 0x02, 2, 64, 0, 0],
    ] {
        b.extend_from_slice(d);
    }
    with_length(b)
}

#[test]
fn linux_gadget_and_qemu_at_full_speed() {
    let c = Config::parse(&f_ecm_full_speed()).unwrap();
    assert_eq!((c.value, c.control, c.data, c.alternate, c.mac_string), (1, 0, 1, 1, 5));
    assert_eq!((c.input.number, c.input.mps, c.output.number, c.output.mps), (2, 64, 1, 64));
    assert_eq!((c.notify.number, c.notify.mps, c.notify.interval), (1, 16, 32));
    let c = Config::parse(&qemu_usb_net_ecm()).unwrap();
    assert_eq!((c.value, c.control, c.data, c.alternate, c.mac_string), (1, 0, 1, 1, 0x0f));
    assert_eq!((c.input.number, c.output.number, c.notify.number, c.notify.mps), (2, 2, 1, 16));
}

#[test]
fn notifications_from_either_interface() {
    use crate::ecm::{Notice, notice};
    // f_ecm's NETWORK_CONNECTION, on the control interface, and QEMU's naming of the data interface.
    assert_eq!(notice(&[0xa1, 0, 1, 0, 0, 0, 0, 0], 0, 1), Some(Notice::Connection(true)));
    assert_eq!(notice(&[0xa1, 0, 0, 0, 1, 0, 0, 0], 0, 1), Some(Notice::Connection(false)));
    // Another function's interface, a bad wValue, not a class notification, too short.
    assert_eq!(notice(&[0xa1, 0, 1, 0, 2, 0, 0, 0], 0, 1), None);
    assert_eq!(notice(&[0xa1, 0, 2, 0, 0, 0, 0, 0], 0, 1), None);
    assert_eq!(notice(&[1, 0, 0, 0, 0, 0, 0, 0], 0, 1), None);
    assert_eq!(notice(&[0xa1, 0, 1, 0, 0, 0, 0], 0, 1), None);
    // f_ecm's CONNECTION_SPEED_CHANGE at full speed: 19 packets of 64 bytes a frame, 9,728,000 b/s each way.
    let mut speed = vec![0xa1, 0x2a, 0, 0, 0, 0, 8, 0];
    speed.extend_from_slice(&9_728_000u32.to_le_bytes());
    speed.extend_from_slice(&9_728_000u32.to_le_bytes());
    assert_eq!(notice(&speed, 0, 1), Some(Notice::Speed { down: 9_728_000, up: 9_728_000 }));
    // Split over two 8-byte packets: the header alone says nothing.
    assert_eq!(notice(&speed[..8], 0, 1), None);
}

#[test]
fn zero_length_packets_only_on_packet_boundaries() {
    use crate::ecm::needs_zlp;
    assert!(needs_zlp(64, 64) && needs_zlp(128, 64) && needs_zlp(1472, 64) && needs_zlp(512, 512));
    assert!(!needs_zlp(60, 64) && !needs_zlp(1514, 64) && !needs_zlp(1024, 512 + 1) && !needs_zlp(0, 64));
    assert!(!needs_zlp(64, 0));
}
