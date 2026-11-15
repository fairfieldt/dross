extern crate std;
use super::*;
use crate::{fake::Fake, service::{Authority, Backend, Controller}};
use std::vec::Vec;

const KEYBOARD: DeviceId = DeviceId { transport: Transport::Le, address_type: 1, address: [1, 0x10, 0x20, 0x30, 0x40, 0xC0] };
const MOUSE: DeviceId = DeviceId { address: [2, 0x10, 0x20, 0x30, 0x40, 0xC0], ..KEYBOARD };
const PHONE: DeviceId = DeviceId { transport: Transport::Classic, address_type: 0, address: [3, 0x10, 0x20, 0x30, 0x40, 0xC0] };

fn requests() -> Vec<Request> {
    std::vec![
        Request::Describe,
        Request::Status,
        Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }),
        Request::Discover(DiscoverRequest { generation: 7, cursor: 255 }),
        Request::Pair(KEYBOARD),
        Request::Pairing,
        Request::Confirm(true),
        Request::Confirm(false),
        Request::Connect(PHONE),
        Request::Disconnect(MOUSE),
        Request::SetPower(false),
        Request::ListDevices,
        Request::Forget(KEYBOARD),
    ]
}

#[test]
fn every_request_round_trips_and_no_byte_can_change_unnoticed() {
    for (n, request) in requests().into_iter().enumerate() {
        let packet = RequestPacket { request_id: 100 + n as u64, request };
        let bytes = encode_request(&packet).unwrap();
        assert_eq!(decode_request(&bytes, 0), Ok(packet));
        assert_eq!(decode_request(&bytes, 1), Err(Error::Malformed));
        assert!(decode_request(&bytes[..bytes.len() - 1], 0).is_err());
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(decode_request(&longer, 0).is_err());
        // A flipped body bit is either refused or decodes to a different request.
        for at in 32..bytes.len() {
            for bit in 0..8 {
                let mut changed = bytes.clone();
                changed[at] ^= 1 << bit;
                assert_ne!(decode_request(&changed, 0), Ok(packet), "byte {at} bit {bit} of {request:?}");
            }
        }
    }
    let unknown = packet(s::KIND_REQUEST, 11, 1, &[]).unwrap();
    assert_eq!(decode_request(&unknown, 0), Err(Error::Unsupported));
    let reply = packet(s::KIND_REPLY, 0, 1, &[]).unwrap();
    assert_eq!(decode_request(&reply, 0), Err(Error::Malformed));
    assert!(encode_request(&RequestPacket { request_id: 1, request: Request::Pair(DeviceId { address_type: 1, ..PHONE }) }).is_err());
    assert!(encode_request(&RequestPacket {
        request_id: 1,
        request: Request::Discover(DiscoverRequest { generation: 0, cursor: 3 })
    })
    .is_err());
}

/// Every reply the fake service gives over a whole session, through the codec.
#[test]
fn a_whole_session_round_trips_through_the_reply_codec() {
    let mut controller = Controller::new(Fake::default());
    let mut id = 0;
    let mut call = |controller: &mut Controller<Fake>, request: Request| -> Result<Reply> {
        id += 1;
        let wire = encode_request(&RequestPacket { request_id: id, request }).unwrap();
        let packet = decode_request(&wire, 0).unwrap();
        let result = controller.handle(Authority::Manage, packet.request, 0);
        let reply = ReplyPacket { request_id: id, ordinal: request.ordinal(), result };
        let bytes = encode_reply(&reply).unwrap();
        let decoded = decode_reply(&bytes, 0).unwrap();
        assert_eq!(decoded, reply);
        assert!(decode_reply(&bytes[..bytes.len() - 1], 0).is_err());
        assert_eq!(decode_reply(&bytes, 1), Err(Error::Malformed));
        decoded.result
    };
    let c = &mut controller;
    assert!(matches!(call(c, Request::Describe), Ok(Reply::Describe(d)) if d.backend == BackendKind::Fake));
    let Ok(Reply::Status(status)) = call(c, Request::Status) else { panic!() };
    assert_eq!((status.power, status.discovery, status.generation, status.paired), (Power::On, DiscoveryState::Idle, 0, 0));
    assert_eq!(call(c, Request::Discover(DiscoverRequest { generation: 1, cursor: 0 })), Err(Error::BadState));
    let Ok(Reply::Discover(page)) = call(c, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
    assert_eq!((page.generation, page.state, page.next_cursor, page.entries.len()), (1, DiscoveryState::Complete, None, 4));
    assert_eq!(page.entries[0].name.as_str(), "Fake Keyboard");
    assert_eq!(page.entries[0].flags, flag::CONNECTABLE | flag::INPUT);
    assert!(page.entries[3].name.is_empty());
    // The same generation reads again; a second start is a new generation.
    let Ok(Reply::Discover(again)) = call(c, Request::Discover(DiscoverRequest { generation: 1, cursor: 2 })) else { panic!() };
    assert_eq!(again.entries, page.entries[2..]);

    // Keyboard: passkey entry.
    let Ok(Reply::Pairing(p)) = call(c, Request::Pair(KEYBOARD)) else { panic!() };
    assert_eq!(p, Pairing { state: PairingState::DisplayPasskey, device: Some(KEYBOARD), passkey: Some(Fake::PASSKEY) });
    assert_eq!(call(c, Request::Pair(MOUSE)), Err(Error::WouldBlock));
    assert_eq!(call(c, Request::Confirm(true)), Err(Error::BadState));
    c.backend().type_passkey();
    let Ok(Reply::Pairing(p)) = call(c, Request::Pairing) else { panic!() };
    assert_eq!(p, Pairing { state: PairingState::Paired, device: Some(KEYBOARD), passkey: None });
    // Mouse: nothing to enter. Phone: numeric comparison, rejected then accepted.
    assert!(matches!(call(c, Request::Pair(MOUSE)), Ok(Reply::Pairing(p)) if p.state == PairingState::Paired));
    assert!(matches!(call(c, Request::Pair(PHONE)), Ok(Reply::Pairing(p)) if p.passkey == Some(42)));
    assert!(matches!(call(c, Request::Confirm(false)), Ok(Reply::Pairing(p)) if p.state == PairingState::Failed));
    assert!(matches!(call(c, Request::Pair(PHONE)), Ok(Reply::Pairing(p)) if p.state == PairingState::ConfirmPasskey));
    assert!(matches!(call(c, Request::Confirm(true)), Ok(Reply::Pairing(p)) if p.state == PairingState::Paired));
    assert_eq!(call(c, Request::Pair(PHONE)), Err(Error::BadState));
    assert_eq!(call(c, Request::Pair(DeviceId { address: [9; 6], ..KEYBOARD })), Err(Error::Unavailable));

    let Ok(Reply::Devices(list)) = call(c, Request::ListDevices) else { panic!() };
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|d| d.flags & (flag::PAIRED | flag::CONNECTED) == flag::PAIRED | flag::CONNECTED && d.rssi.is_none()));
    assert!(matches!(call(c, Request::Disconnect(MOUSE)), Ok(Reply::Status(s)) if (s.paired, s.connected) == (3, 2)));
    assert!(matches!(call(c, Request::Connect(MOUSE)), Ok(Reply::Status(s)) if s.connected == 3));
    // A new discovery marks the paired devices.
    let Ok(Reply::Discover(page)) = call(c, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else { panic!() };
    assert_eq!(page.generation, 2);
    assert_eq!(page.entries[0].flags, flag::ALL & !flag::RECONNECTS);
    assert_eq!(call(c, Request::Discover(DiscoverRequest { generation: 1, cursor: 0 })), Err(Error::BadState));

    assert!(matches!(call(c, Request::SetPower(false)), Ok(Reply::Status(s)) if s.power == Power::Off && s.connected == 0 && s.paired == 3));
    assert_eq!(call(c, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })), Err(Error::BadState));
    assert_eq!(call(c, Request::Connect(MOUSE)), Err(Error::BadState));
    assert!(matches!(call(c, Request::SetPower(true)), Ok(Reply::Status(s)) if s.power == Power::On));
    assert_eq!(call(c, Request::Forget(KEYBOARD)), Ok(Reply::Forgotten));
    assert_eq!(call(c, Request::Forget(KEYBOARD)), Err(Error::BadState));
    assert!(matches!(call(c, Request::Status), Ok(Reply::Status(s)) if s.paired == 2));
}

#[test]
fn observers_cannot_discover_pair_or_change_anything() {
    let mut c = Controller::new(Fake::default());
    for request in requests() {
        let allowed = matches!(request, Request::Describe | Request::Status | Request::ListDevices);
        assert_eq!(c.handle(Authority::Observe, request, 0) != Err(Error::Denied), allowed, "{request:?}");
    }
    assert_eq!(c.backend().devices().len(), 0);
    assert_eq!(c.status().generation, 0);
}

#[test]
fn long_lists_page_and_names_are_cut_at_a_character() {
    struct Many(Vec<Device>);
    impl Backend for Many {
        fn description(&self) -> Description {
            Fake::default().description()
        }
        fn power(&self) -> Power {
            Power::On
        }
        fn address(&self) -> Option<[u8; 6]> {
            None
        }
        fn set_power(&mut self, _: bool, _: u64) -> Result<()> {
            Err(Error::Unsupported)
        }
        fn start_discovery(&mut self, _: u64) -> Result<()> {
            Ok(())
        }
        fn discovery(&self) -> (DiscoveryState, &[Device]) {
            (DiscoveryState::Running, &self.0)
        }
        fn pair(&mut self, _: DeviceId, _: u64) -> Result<()> {
            Err(Error::Unsupported)
        }
        fn pairing(&self) -> Pairing {
            Pairing::IDLE
        }
        fn confirm(&mut self, _: bool, _: u64) -> Result<()> {
            Err(Error::Unsupported)
        }
        fn connect(&mut self, _: DeviceId, _: u64) -> Result<()> {
            Err(Error::Unsupported)
        }
        fn disconnect(&mut self, _: DeviceId, _: u64) -> Result<()> {
            Err(Error::Unsupported)
        }
        fn forget(&mut self, _: DeviceId) -> Result<()> {
            Err(Error::Unsupported)
        }
        fn devices(&self) -> Vec<Device> {
            Vec::new()
        }
    }
    let name = Name::new("Zoë's very long keyboard name that keeps going on and on");
    assert_eq!(name.as_str(), "Zoë's very long keyboard name that keeps go");
    assert_eq!(Name::new("ééééééééééééééééééééééé").as_str().chars().count(), 22);
    let devices: Vec<Device> = (0..300u16)
        .map(|n| Device {
            id: DeviceId { address: [n as u8, (n >> 8) as u8, 0, 0, 0, 0], ..KEYBOARD },
            flags: 0,
            rssi: Some(-50),
            appearance: 0,
            class: 0,
            name,
        })
        .collect();
    let mut c = Controller::new(Many(devices));
    let (mut cursor, mut seen, mut generation) = (0, 0, 0);
    loop {
        let Ok(Reply::Discover(page)) = c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation, cursor }), 0)
        else {
            panic!()
        };
        // A running discovery is joined: still generation 1.
        assert_eq!((page.generation, page.state), (1, DiscoveryState::Running));
        let bytes = encode_reply(&ReplyPacket { request_id: 1, ordinal: 2, result: Ok(Reply::Discover(page.clone())) }).unwrap();
        assert_eq!(decode_reply(&bytes, 0).unwrap().result, Ok(Reply::Discover(page.clone())));
        generation = page.generation;
        seen += page.entries.len();
        match page.next_cursor {
            Some(next) => cursor = next,
            None => break,
        }
    }
    assert_eq!(seen, MAX_DISCOVERED);
    assert!(matches!(c.handle(Authority::Manage, Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }), 0),
        Ok(Reply::Discover(p)) if p.generation == 1));
}

#[test]
fn malformed_replies_are_refused() {
    let ok = s::STATUS_OK.to_le_bytes();
    let reply = |ordinal: u32, body: &[u8]| decode_reply(&packet(s::KIND_REPLY, ordinal, 1, &[&ok[..], body].concat()).unwrap(), 0);
    assert!(reply(11, &[]).is_err());
    assert!(reply(1, &[0; 23]).is_err());
    assert!(reply(1, &[3; 24]).is_err());
    let mut status = [0u8; 24];
    status[12] = 1; // an address without its flag
    assert!(reply(1, &status).is_err());
    assert!(reply(4, &[0; 16]).is_ok());
    let mut pairing = [0u8; 16];
    pairing[0] = 2; // a passkey state without device or passkey
    assert!(reply(4, &pairing).is_err());
    pairing[1] = 3;
    pairing[4..8].copy_from_slice(&1_000_000u32.to_le_bytes());
    pairing[15] = 1;
    assert!(reply(4, &pairing).is_err());
    let mut page = std::vec![0u8; 16 + 64];
    page[0] = 1;
    page[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
    page[12] = 1;
    page[16 + 7] = 1;
    page[16 + 9] = 127;
    assert!(reply(2, &page).is_ok());
    page[16 + 16] = 45; // name longer than the field
    assert!(reply(2, &page).is_err());
    page[16 + 16] = 1;
    page[16 + 20] = 0xFF; // not UTF-8
    assert!(reply(2, &page).is_err());
    let error = packet(s::KIND_REPLY, 3, 1, &[&s::STATUS_DENIED.to_le_bytes()[..], &[0]].concat()).unwrap();
    assert!(decode_reply(&error, 0).is_err());
}
