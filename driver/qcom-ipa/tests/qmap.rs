//! QMAP v1 framing: the bytes, the aggregation walk and the structural IP
//! checks that keep a malformed modem buffer from becoming packets.

use qcom_ipa::qmap::{self, Frame, Summary};

/// A minimal, structurally valid IPv4 packet of `len` bytes (no checksum checks
/// here; OIPL's peers supply valid checksums).
fn ipv4(len: usize) -> Vec<u8> {
    let mut p = vec![0u8; len];
    p[0] = 0x45;
    let total = (len as u16).to_be_bytes();
    p[2] = total[0];
    p[3] = total[1];
    p
}

#[test]
fn header_is_big_endian_and_includes_pad() {
    let (header, pad) = qmap::header(1, 1500).unwrap();
    // 1500 is a multiple of four, so no pad.
    assert_eq!(pad, 0);
    assert_eq!(header, [0, 1, 0x05, 0xdc]);

    let (header, pad) = qmap::header(1, 1501).unwrap();
    assert_eq!(pad, 3);
    assert_eq!(header, [3, 1, 0x05, 0xe0], "1504 bytes including three pad");
}

#[test]
fn encode_writes_header_payload_and_zero_pad() {
    let packet = ipv4(21);
    let mut out = [0xffu8; 32];
    let n = qmap::encode(1, &packet, &mut out).unwrap();
    assert_eq!(n, 4 + 24);
    assert_eq!(&out[..4], &[3, 1, 0, 24]);
    assert_eq!(&out[4..25], &packet[..]);
    assert_eq!(&out[25..28], &[0, 0, 0]);
    // The encoder refuses a buffer that cannot hold the frame.
    assert!(qmap::encode(1, &packet, &mut out[..8]).is_err());
}

#[test]
fn decode_walks_an_aggregation() {
    let first = ipv4(40);
    let second = ipv4(61);
    let mut aggregate = [0u8; 256];
    let a = qmap::encode(1, &first, &mut aggregate).unwrap();
    let b = qmap::encode(1, &second, &mut aggregate[a..]).unwrap();
    let total = a + b;

    let mut seen = 0;
    let summary = qmap::decode(&aggregate[..total], |frame: Frame| {
        let expect = if seen == 0 { &first } else { &second };
        assert_eq!(frame.mux_id, 1);
        assert_eq!(frame.payload, &expect[..]);
        seen += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, 2);
    assert_eq!(summary, Summary { frames: 2, commands: 0, payload_bytes: 40 + 61 });
}

#[test]
fn a_command_frame_is_counted_not_delivered() {
    let packet = ipv4(20);
    let mut buf = [0u8; 64];
    let n = qmap::encode(1, &packet, &mut buf).unwrap();
    // Turn it into a MAP command frame: flag bit 7.
    buf[0] |= qmap::CMD_FLAG;
    let summary = qmap::decode(&buf[..n], |_| panic!("a command frame must not be delivered")).unwrap();
    assert_eq!(summary, Summary { frames: 0, commands: 1, payload_bytes: 0 });
}

#[test]
fn truncated_and_overlong_aggregations_are_refused() {
    let packet = ipv4(20);
    let mut buf = [0u8; 64];
    let n = qmap::encode(1, &packet, &mut buf).unwrap();
    // Missing bytes.
    assert!(qmap::decode(&buf[..n - 1], |_| Ok(())).is_err());
    // A header whose length runs past the buffer.
    let mut long = [0u8; 8];
    long[..4].copy_from_slice(&[0, 1, 0xff, 0xff]);
    assert!(qmap::decode(&long, |_| Ok(())).is_err());
    // A pad larger than the length.
    let mut bad_pad = [0u8; 8];
    bad_pad[..4].copy_from_slice(&[0x3f, 1, 0, 4]);
    assert!(qmap::decode(&bad_pad, |_| Ok(())).is_err());
    // A header that is not all there.
    assert!(qmap::decode(&[0, 1], |_| Ok(())).is_err());
}

#[test]
fn ip_structural_checks() {
    let good = ipv4(40);
    assert_eq!(qmap::ip_family(&good, 1500), Ok(4));
    // Length field disagreeing with the buffer.
    let mut bad = good.clone();
    bad[3] = 41;
    assert!(qmap::ip_family(&bad, 1500).is_err());
    // Above the MTU.
    assert!(qmap::ip_family(&good, 32).is_err());
    // Not IP at all.
    let mut junk = good.clone();
    junk[0] = 0x95;
    assert!(qmap::ip_family(&junk, 1500).is_err());
    // Empty.
    assert!(qmap::ip_family(&[], 1500).is_err());
    // IPv6 with a matching payload length is accepted as family 6.
    let mut v6 = vec![0u8; 40];
    v6[0] = 0x60;
    assert_eq!(qmap::ip_family(&v6, 1500), Ok(6));
}
