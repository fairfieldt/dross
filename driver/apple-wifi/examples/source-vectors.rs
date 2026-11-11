//! Host-only independent C-layout gate. No radio transport or device access.
use apple_wifi::{
    control::{Completion, GET_VAR, Ioctl, PmkCommand},
    event::{Event, StationFact},
    firmware::{CHIP_ID, EXPECTED_PCI_DEVICE},
    scan::{PartialScan, Version, passive_request},
};
use oscar_wifi_control::{Security, Ssid};
use std::{collections::BTreeMap, fs};

fn hex(text: &str) -> Vec<u8> {
    assert_eq!(text.len() % 2, 0);
    text.as_bytes().chunks_exact(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
}
fn main() {
    let path = std::env::args().nth(1).expect("explicit C vector file");
    let text = fs::read_to_string(path).unwrap();
    let vectors: BTreeMap<_, _> = text
        .lines()
        .filter(|line| !line.starts_with("layout "))
        .map(|line| {
            let (k, v) = line.split_once(' ').unwrap();
            (k, hex(v))
        })
        .collect();
    assert_eq!(
        text.lines().last().unwrap(),
        format!("layout 40 24 48 78 88 116 120 124 172 262 {CHIP_ID} {EXPECTED_PCI_DEVICE}")
    );
    assert_eq!(
        Ioctl { interface: 2, command: GET_VAR, input_len: 8, output_len: 8192, input_iova: 0x1234567800004000 }
            .encode(0x2345)
            .unwrap()
            .as_slice(),
        vectors["ioctl"]
    );
    assert_eq!(
        Completion::decode(&vectors["reply"]).unwrap(),
        Completion {
            interface: 2,
            response_buffer: 0x44556677,
            status: -16,
            response_len: 4,
            transaction: 0x2345,
            command: GET_VAR
        }
    );
    let event = Event::decode(&vectors["event"]).unwrap();
    assert_eq!(
        (
            event.version,
            event.kind,
            event.status,
            event.reason,
            event.auth_type,
            event.interface,
            event.bss_config,
            event.peer
        ),
        (2, 46, 6, 0, 0, 2, 3, [2, 3, 4, 5, 6, 7])
    );
    assert_eq!(event.station_fact(), StationFact::SupplicantCompleted);
    assert!(event.data.is_empty());
    for version in 1..=4 {
        assert_eq!(
            passive_request(Version::from_observed_major(version).unwrap(), 0x2345).unwrap(),
            vectors[format!("scan{version}").as_str()]
        );
    }
    let key = core::array::from_fn(|i| i as u8);
    assert_eq!(PmkCommand::new(&key).bytes(), vectors["pmk"]);
    let decoded = PartialScan::decode(&vectors["bss"], 0x2345).unwrap();
    assert_eq!((decoded.scan_version, decoded.bss_version), (1, 109));
    assert_eq!(decoded.bss.bssid, [2, 3, 4, 5, 6, 7]);
    assert_eq!(decoded.bss.ssid, Ssid::new(b"test").unwrap());
    assert_eq!(
        (decoded.bss.frequency_mhz, decoded.bss.signal_dbm, decoded.bss.security),
        (5240, -42, Security::Wpa2PersonalCcmp)
    );
    assert_eq!(decoded.ies, &[48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0]);
    let source = &vectors["bss"];
    for end in 0..source.len() {
        assert!(PartialScan::decode(&source[..end], 0x2345).is_err(), "truncation {end}");
    }
    assert!(PartialScan::decode(source, 0x2346).is_err());
    for (offset, value) in [(12 + 18, 33), (12 + 52, 17), (12 + 116, 255), (12 + 120, 255), (10, 2), (0, 255)] {
        let mut bad = source.clone();
        bad[offset] = value;
        assert!(PartialScan::decode(&bad, 0x2345).is_err(), "malformed {offset}");
    }
    println!(
        "PASS: exact pinned C ioctl40/completion24/event48/escan1..4/PMK262/BSS layouts, typed values, truncation and malformed bounds"
    );
}
