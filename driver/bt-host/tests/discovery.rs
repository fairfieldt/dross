//! Device discovery against scripted HCI traces: the command sequence, what is taken from
//! advertising and inquiry events, and every way a part can be refused or time out.

use bt_host::hci::PacketType;
use bt_host::host::{Config, DiscoveryConfig, Failure, FailureKind, Host, HostEvent, State, Step};
use bt_host::{Address, Error, RssiHistogram, Transport};

const T0: u64 = 50_000;

fn cc(op: u16, ret: &[u8]) -> Vec<u8> {
    let mut v = vec![0x0E, (3 + ret.len()) as u8, 1];
    v.extend(op.to_le_bytes());
    v.extend(ret);
    v
}

fn cs(status: u8, op: u16) -> Vec<u8> {
    let o = op.to_le_bytes();
    vec![0x0F, 4, status, 1, o[0], o[1]]
}

/// LE Advertising Report with one report.
fn adv(event_type: u8, address_type: u8, address: [u8; 6], data: &[u8], rssi: i8) -> Vec<u8> {
    let mut p = vec![0x02, 1, event_type, address_type];
    p.extend(address);
    p.push(data.len() as u8);
    p.extend(data);
    p.push(rssi as u8);
    let mut e = vec![0x3E, p.len() as u8];
    e.extend(p);
    e
}

/// Extended Inquiry Result for one device.
fn eir(address: [u8; 6], class: [u8; 3], rssi: i8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![1u8];
    p.extend(address);
    p.extend([1, 0]);
    p.extend(class);
    p.extend([0, 0, rssi as u8]);
    let mut d = data.to_vec();
    d.resize(240, 0);
    p.extend(d);
    let mut e = vec![0x2F, p.len() as u8];
    e.extend(p);
    e
}

struct H {
    host: Host,
    now: u64,
}

impl H {
    /// A started host: the seven start-up commands answered.
    fn ready() -> Self {
        let mut h = H { host: Host::new(Config::default()).unwrap(), now: T0 };
        h.host.start(h.now).unwrap();
        for (op, ret) in [
            (0x0C03u16, vec![0u8]),
            (0x1001, vec![0, 0x0C, 0x00, 0x10, 0x0C, 0x0F, 0x00, 0x34, 0x12]),
            (0x1009, vec![0, 1, 2, 3, 4, 5, 6]),
            (0x1005, vec![0, 0xFD, 0x03, 0x40, 0x08, 0x00, 0x01, 0x00]),
            (0x2002, vec![0, 0xFB, 0x00, 0x0F]),
            (0x0C01, vec![0]),
            (0x2001, vec![0]),
        ] {
            assert_eq!(h.cmd()[..2], op.to_le_bytes());
            h.ev(&cc(op, &ret));
        }
        assert!(matches!(h.events().as_slice(), [HostEvent::Ready(_)]));
        h
    }

    fn cmd(&mut self) -> Vec<u8> {
        let t = self.host.poll_transmit().expect("a command to send");
        assert_eq!(t.kind, PacketType::Command);
        t.bytes
    }

    fn quiet(&mut self) {
        assert_eq!(self.host.poll_transmit(), None);
    }

    fn ev(&mut self, e: &[u8]) {
        self.host.handle_event(self.now, e).unwrap();
    }

    fn events(&mut self) -> Vec<HostEvent> {
        std::iter::from_fn(|| self.host.poll_event()).collect()
    }

    fn advance(&mut self, ms: u64) {
        self.now += ms;
        self.host.tick(self.now);
    }

    /// Reports, RSSI and reports without RSSI of the DiscoveryComplete [`H::events`] holds last.
    fn counts(events: &[HostEvent]) -> (u32, RssiHistogram, u32) {
        match events.last() {
            Some(HostEvent::DiscoveryComplete { reports, rssi, rssi_unavailable, .. }) => {
                (*reports, *rssi, *rssi_unavailable)
            }
            other => panic!("expected DiscoveryComplete, got {other:?}"),
        }
    }
}

const KEYBOARD: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0xC6];
const BEACON: [u8; 6] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x46];
const PHONE: [u8; 6] = [0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6];

#[test]
fn le_scan_then_inquiry_lists_devices_with_names() {
    let mut h = H::ready();
    h.host.start_discovery(h.now, DiscoveryConfig::new()).unwrap();
    assert_eq!(h.host.state(), State::Busy);
    // Set_Event_Mask adds the four inquiry events to the three the host always wants.
    assert_eq!(h.cmd(), [0x01, 0x0C, 8, 0x13, 0x80, 0, 0, 0x02, 0x40, 0, 0x20]);
    h.ev(&cc(0x0C01, &[0]));
    // Active scan (type 1), 60 ms interval, 30 ms window, public own address, accept all.
    assert_eq!(h.cmd(), [0x0B, 0x20, 7, 0x01, 0x60, 0x00, 0x30, 0x00, 0x00, 0x00]);
    h.ev(&cc(0x200B, &[0]));
    assert_eq!(h.cmd(), [0x0C, 0x20, 2, 0x01, 0x00]);
    h.ev(&cc(0x200C, &[0]));
    h.quiet();
    assert_eq!(h.host.next_deadline(), Some(T0 + 5000));

    // A connectable keyboard: flags, appearance and the HID service; its name is in the scan response.
    h.ev(&adv(0, 1, KEYBOARD, &[2, 0x01, 0x05, 3, 0x19, 0xC1, 0x03, 3, 0x03, 0x12, 0x18], -70));
    h.ev(&adv(4, 1, KEYBOARD, &[9, 0x09, b'K', b'e', b'y', b's', b' ', b'T', b'w', b'o'], -55));
    // A non-connectable beacon without a name, seen twice.
    h.ev(&adv(3, 0, BEACON, &[2, 0x01, 0x04], -90));
    h.ev(&adv(3, 0, BEACON, &[2, 0x01, 0x04], -88));
    assert_eq!(h.events(), []);

    h.advance(5000);
    assert_eq!(h.cmd(), [0x0C, 0x20, 2, 0x00, 0x00]);
    h.ev(&cc(0x200C, &[0]));
    // An advertising report after the scan was disabled is not taken.
    h.ev(&adv(0, 0, [9; 6], &[], -40));
    assert_eq!(h.cmd(), [0x45, 0x0C, 1, 0x02]);
    h.ev(&cc(0x0C45, &[0]));
    // General inquiry (LAP 9E8B33) for 4 x 1.28 s, unlimited responses; answered by Command Status.
    assert_eq!(h.cmd(), [0x01, 0x04, 5, 0x33, 0x8B, 0x9E, 0x04, 0x00]);
    h.ev(&cs(0, 0x0401));
    assert_eq!(h.host.next_deadline(), Some(T0 + 5000 + 4 * 1280 + 2000));
    h.ev(&eir(PHONE, [0x0C, 0x02, 0x5A], -48, &[6, 0x09, b'P', b'h', b'o', b'n', b'e']));
    // Inquiry Result with RSSI for a second device, and a malformed one.
    h.ev(&[0x22, 15, 1, 7, 7, 7, 7, 7, 7, 1, 0, 0x40, 0x05, 0x00, 0, 0, 0xC0]);
    assert_eq!(h.host.handle_event(h.now, &[0x22, 3, 1, 7, 7]), Ok(()));
    assert_eq!(h.host.counters().malformed_events, 1);
    h.ev(&[0x01, 1, 0x00]);

    let events = h.events();
    // Four advertising reports between scan enable and disable; inquiry results are not reports.
    let (reports, rssi, unavailable) = H::counts(&events);
    assert_eq!((reports, unavailable, rssi.count()), (4, 0, 4));
    // -90, -88, -70, -55: the lower middle, -88, is in the bin from -90 to -86.
    assert_eq!((rssi.min, rssi.median(), rssi.max), (Some(-90), Some(-90), Some(-55)));
    assert_eq!(rssi.bins[RssiHistogram::bin_of(-90)], 2);
    let [HostEvent::DiscoveryComplete { devices, dropped, .. }] = events.as_slice() else { panic!("{events:?}") };
    let (devices, dropped) = (devices.clone(), *dropped);
    assert_eq!(dropped, 0);
    assert_eq!(h.host.state(), State::Ready);
    assert_eq!(devices.len(), 4);
    let keyboard = &devices[0];
    assert_eq!((keyboard.transport, keyboard.address, keyboard.address_type), (Transport::Le, Address(KEYBOARD), 1));
    assert_eq!((keyboard.name.as_deref(), keyboard.rssi, keyboard.appearance), (Some("Keys Two"), Some(-55), Some(0x03C1)));
    assert!(keyboard.connectable && keyboard.is_input());
    let beacon = &devices[1];
    assert_eq!((beacon.name.as_deref(), beacon.rssi, beacon.connectable), (None, Some(-88), false));
    let phone = &devices[2];
    assert_eq!((phone.transport, phone.name.as_deref(), phone.rssi), (Transport::Classic, Some("Phone"), Some(-48)));
    assert_eq!((phone.class_of_device, phone.is_input()), (Some(0x5A020C), false));
    assert!(devices[3].is_input());
    // The host is free for the next procedure, and a late inquiry event is only counted.
    h.ev(&[0x01, 1, 0x00]);
    assert_eq!(h.host.counters().unexpected_events, 2);
    h.host.start_discovery(h.now, DiscoveryConfig::new()).unwrap();
}

#[test]
fn an_inquiry_that_never_completes_is_cancelled() {
    let mut h = H::ready();
    let config = DiscoveryConfig { le_ms: 0, inquiry_length: 8, ..DiscoveryConfig::new() };
    h.host.start_discovery(h.now, config).unwrap();
    h.cmd();
    h.ev(&cc(0x0C01, &[0]));
    assert_eq!(h.cmd(), [0x45, 0x0C, 1, 0x02]);
    h.ev(&cc(0x0C45, &[0]));
    assert_eq!(h.cmd()[6], 8);
    h.ev(&cs(0, 0x0401));
    h.ev(&eir(PHONE, [0, 0, 0], 127, &[]));
    h.advance(8 * 1280 + 1999);
    h.quiet();
    h.advance(1);
    assert_eq!(h.cmd(), [0x02, 0x04, 0]);
    // Command Disallowed: the inquiry had ended; the result is the same.
    h.ev(&cc(0x0402, &[0x0C]));
    let events = h.events();
    // No LE part: no report, and the inquiry's RSSI 127 is not a report's.
    assert_eq!(H::counts(&events), (0, RssiHistogram::default(), 0));
    let [HostEvent::DiscoveryComplete { devices, .. }] = events.as_slice() else { panic!("{events:?}") };
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].rssi, None);
}

#[test]
fn a_controller_without_br_edr_still_reports_le_devices() {
    let mut h = H::ready();
    h.host.start_discovery(h.now, DiscoveryConfig { active: false, ..DiscoveryConfig::new() }).unwrap();
    h.cmd();
    h.ev(&cc(0x0C01, &[0]));
    // Passive this time.
    assert_eq!(h.cmd()[3], 0x00);
    h.ev(&cc(0x200B, &[0]));
    h.cmd();
    h.ev(&cc(0x200C, &[0]));
    h.ev(&adv(0, 0, BEACON, &[5, 0x08, b'T', b'a', b'g', 0], -60));
    h.advance(5000);
    h.cmd();
    h.ev(&cc(0x200C, &[0]));
    h.cmd();
    // Write_Inquiry_Mode: Unknown HCI Command.
    h.ev(&cc(0x0C45, &[0x01]));
    let events = h.events();
    assert_eq!(events[0], HostEvent::Failed(Failure { step: Step::InquiryMode, kind: FailureKind::Status(1) }));
    match &events[1] {
        HostEvent::DiscoveryComplete { devices, .. } => assert_eq!(devices[0].name.as_deref(), Some("Tag")),
        other => panic!("{other:?}"),
    }
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn a_refused_le_scan_still_runs_the_inquiry() {
    let mut h = H::ready();
    h.host.start_discovery(h.now, DiscoveryConfig::new()).unwrap();
    h.cmd();
    h.ev(&cc(0x0C01, &[0]));
    h.cmd();
    h.ev(&cc(0x200B, &[0x0C]));
    assert_eq!(
        h.events(),
        [HostEvent::Failed(Failure { step: Step::DiscoveryScanParameters, kind: FailureKind::Status(0x0C) })]
    );
    assert_eq!(h.cmd(), [0x45, 0x0C, 1, 0x02]);
    h.ev(&cc(0x0C45, &[0]));
    h.cmd();
    h.ev(&cs(0x0C, 0x0401));
    let events = h.events();
    assert_eq!(events[0], HostEvent::Failed(Failure { step: Step::Inquiry, kind: FailureKind::Status(0x0C) }));
    assert_eq!(
        events[1],
        HostEvent::DiscoveryComplete {
            devices: vec![],
            dropped: 0,
            reports: 0,
            rssi: RssiHistogram::default(),
            rssi_unavailable: 0
        }
    );
}

#[test]
fn failures_that_leave_the_radio_state_unknown_break_the_host() {
    // A command nothing answers.
    let mut h = H::ready();
    h.host.start_discovery(h.now, DiscoveryConfig::new()).unwrap();
    h.cmd();
    h.advance(1000);
    assert_eq!(h.events(), [HostEvent::Failed(Failure { step: Step::DiscoveryEventMask, kind: FailureKind::Timeout })]);
    assert_eq!(h.host.state(), State::Broken);

    // Scan disable refused: still scanning as far as anyone knows.
    let mut h = H::ready();
    h.host.start_discovery(h.now, DiscoveryConfig::new()).unwrap();
    for op in [0x0C01u16, 0x200B, 0x200C] {
        h.cmd();
        h.ev(&cc(op, &[0]));
    }
    h.advance(5000);
    h.cmd();
    h.ev(&cc(0x200C, &[0x03]));
    assert_eq!(
        h.events(),
        [HostEvent::Failed(Failure { step: Step::DiscoveryScanDisable, kind: FailureKind::Status(3) })]
    );
    assert_eq!(h.host.state(), State::Broken);
}

#[test]
fn parameters_and_state_are_checked() {
    let mut h = H::ready();
    for config in [
        DiscoveryConfig { le_ms: 0, inquiry_length: 0, ..DiscoveryConfig::new() },
        DiscoveryConfig { le_ms: 30_001, ..DiscoveryConfig::new() },
        DiscoveryConfig { inquiry_length: 0x31, ..DiscoveryConfig::new() },
        DiscoveryConfig { window: 0x0061, ..DiscoveryConfig::new() },
    ] {
        assert_eq!(h.host.start_discovery(h.now, config), Err(Error::InvalidParameter));
    }
    assert_eq!(h.host.state(), State::Ready);
    h.host.start_discovery(h.now, DiscoveryConfig::new()).unwrap();
    assert_eq!(h.host.start_discovery(h.now, DiscoveryConfig::new()), Err(Error::Busy));
    let mut off = Host::new(Config::default()).unwrap();
    assert_eq!(off.start_discovery(0, DiscoveryConfig::new()), Err(Error::InvalidState));
}
