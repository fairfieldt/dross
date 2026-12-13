//! A controller without LE: CSR's Bluetooth 1.1 firmware (the VAIO C1MSX's module), and a 4.x one
//! that refuses LE commands. Start-up reads the features instead of the LE buffers and sends no
//! event mask; discovery is an inquiry, then name requests if asked for.

use bt_host::hci::PacketType;
use bt_host::host::{Config, DiscoveryConfig, Failure, FailureKind, Host, HostEvent, ScanConfig, State, Step};
use bt_host::{Address, AddressKind, Error, Transport};

const T0: u64 = 10_000;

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

/// Inquiry Result (standard, §7.7.2) for one device.
fn result(address: [u8; 6], class: u32, clock: u16) -> Vec<u8> {
    let mut e = vec![0x02, 15, 1];
    e.extend(address);
    e.extend([1, 0, 0]);
    e.extend(&class.to_le_bytes()[..3]);
    e.extend(clock.to_le_bytes());
    e
}

/// Remote Name Request Complete (§7.7.7).
fn name(status: u8, address: [u8; 6], name: &str) -> Vec<u8> {
    let mut e = vec![0x07, 255, status];
    e.extend(address);
    let mut n = name.as_bytes().to_vec();
    n.resize(248, 0);
    e.extend(n);
    e
}

/// HCI 1.1, LMP 1.1, manufacturer 10 (Cambridge Silicon Radio).
const CSR_VERSION: [u8; 9] = [0, 0x01, 0xBB, 0x01, 0x01, 0x0A, 0x00, 0xBB, 0x01];
/// 192-byte ACL buffers, 8 of them; 64-byte SCO, 8.
const CSR_BUFFERS: [u8; 8] = [0, 0xC0, 0x00, 0x40, 0x08, 0x00, 0x08, 0x00];
/// What hciconfig shows for these modules: no RSSI with inquiry results, no LE.
const CSR_FEATURES: [u8; 9] = [0, 0xFF, 0xFF, 0x0F, 0x00, 0x00, 0x00, 0x00, 0x00];
const OWN: [u8; 6] = [0x66, 0x55, 0x44, 0x5B, 0x02, 0x00];

const KEYBOARD: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
const MOUSE: [u8; 6] = [0x21, 0x22, 0x33, 0x44, 0x55, 0x66];
const PHONE: [u8; 6] = [0x31, 0x22, 0x33, 0x44, 0x55, 0x66];

struct H {
    host: Host,
    now: u64,
}

impl H {
    fn new() -> Self {
        let mut h = H { host: Host::new(Config::default()).unwrap(), now: T0 };
        h.host.start(h.now).unwrap();
        h
    }

    /// Answers the next command, which must be `op`.
    fn answer(&mut self, op: u16, ret: &[u8]) {
        assert_eq!(self.cmd()[..2], op.to_le_bytes(), "expected {op:04x}");
        self.ev(&cc(op, ret));
    }

    /// A started CSR 1.1 controller.
    fn csr() -> Self {
        let mut h = H::new();
        h.answer(0x0C03, &[0]);
        h.answer(0x1001, &CSR_VERSION);
        let mut bd = vec![0];
        bd.extend(OWN);
        h.answer(0x1009, &bd);
        h.answer(0x1005, &CSR_BUFFERS);
        h.answer(0x1003, &CSR_FEATURES);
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

    fn devices(&mut self) -> Vec<bt_host::Device> {
        let events = self.events();
        match events.as_slice() {
            [HostEvent::DiscoveryComplete { devices, reports, .. }] => {
                assert_eq!(*reports, 0);
                devices.clone()
            }
            other => panic!("expected DiscoveryComplete, got {other:?}"),
        }
    }
}

#[test]
fn a_bluetooth_1_1_controller_starts_without_le_or_event_masks() {
    let mut h = H::csr();
    h.quiet();
    let events = h.events();
    let [HostEvent::Ready(info)] = events.as_slice() else { panic!("{events:?}") };
    assert!(!info.le);
    assert_eq!((info.version.hci_version, info.version.lmp_version, info.version.company_id), (1, 1, 10));
    assert_eq!(info.features, Some([0xFF, 0xFF, 0x0F, 0, 0, 0, 0, 0]));
    assert_eq!((info.acl_length, info.acl_packets, info.buffer.sco_length), (192, 8, 64));
    assert_eq!((info.le_buffer.acl_length, info.shared_buffers), (0, false));
    assert!(info.public_address_set);
    assert_eq!(h.host.public_address(), Some(Address(OWN)));
    assert_eq!((h.host.state(), h.host.acl_credits()), (State::Ready, 8));
    assert_eq!(h.host.counters().commands_sent, 5);

    // LE procedures are refused before anything is sent.
    let random = Address([1, 2, 3, 4, 5, 0xC6]);
    assert_eq!(h.host.set_random_address(h.now, random), Err(Error::InvalidState));
    assert_eq!(h.host.start_scan(h.now, ScanConfig::new(1000, None, [0; 16])), Err(Error::InvalidState));
    let peer = bt_host::Peer { kind: AddressKind::Public, address: Address(KEYBOARD) };
    assert_eq!(h.host.connect(h.now, bt_host::ConnectConfig::new(peer)), Err(Error::InvalidState));
    // An LE-only discovery has nothing to run.
    let le_only = DiscoveryConfig { inquiry_length: 0, ..DiscoveryConfig::new() };
    assert_eq!(h.host.start_discovery(h.now, le_only), Err(Error::InvalidParameter));
    h.quiet();
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn a_4_x_controller_that_does_not_know_le_read_buffer_size_runs_br_edr_only() {
    let mut h = H::new();
    h.answer(0x0C03, &[0]);
    h.answer(0x1001, &[0, 0x06, 0, 0, 0x06, 0x0A, 0, 0, 0]);
    h.answer(0x1009, &[0, 0, 0, 0, 0, 0, 0]);
    h.answer(0x1005, &[0, 0xFD, 0x03, 0x40, 0x08, 0x00, 0x01, 0x00]);
    assert_eq!(h.cmd(), [0x02, 0x20, 0]);
    // Unknown HCI Command.
    h.ev(&cc(0x2002, &[0x01]));
    // RSSI with inquiry results, but no LE.
    h.answer(0x1003, &[0, 0xFF, 0xFF, 0x8F, 0x40, 0x00, 0x00, 0x00, 0x00]);
    h.quiet();
    let events = h.events();
    let [HostEvent::Ready(info)] = events.as_slice() else { panic!("{events:?}") };
    assert!(!info.le && !info.public_address_set);
    assert_eq!((info.acl_length, info.acl_packets), (1021, 8));
    assert_eq!(h.host.public_address(), None);

    // 1.2 and later with RSSI results: inquiry mode 1, and a name request that never ends is
    // cancelled.
    let config = DiscoveryConfig { inquiry_length: 2, names: true, ..DiscoveryConfig::new() };
    h.host.start_discovery(h.now, config).unwrap();
    assert_eq!(h.cmd(), [0x45, 0x0C, 1, 0x01]);
    h.ev(&cc(0x0C45, &[0]));
    assert_eq!(h.cmd(), [0x01, 0x04, 5, 0x33, 0x8B, 0x9E, 0x02, 0x00]);
    h.ev(&cs(0, 0x0401));
    // Inquiry Result with RSSI: a phone.
    let mut rssi = vec![0x22, 15, 1];
    rssi.extend(PHONE);
    rssi.extend([2, 0, 0x0C, 0x02, 0x5A, 0x34, 0x12, 0xC4]);
    h.ev(&rssi);
    h.ev(&[0x01, 1, 0x00]);
    // Repetition mode R2 and the clock offset marked valid.
    let mut request = vec![0x19, 0x04, 10];
    request.extend(PHONE);
    request.extend([2, 0, 0x34, 0x92]);
    assert_eq!(h.cmd(), request);
    h.ev(&cs(0, 0x0419));
    assert_eq!(h.host.next_deadline(), Some(h.now + 6000));
    h.advance(6000);
    let mut cancel = vec![0x1A, 0x04, 6];
    cancel.extend(PHONE);
    assert_eq!(h.cmd(), cancel);
    let mut ret = vec![0];
    ret.extend(PHONE);
    h.ev(&cc(0x041A, &ret));
    let devices = h.devices();
    assert_eq!(devices.len(), 1);
    assert_eq!((devices[0].name.as_deref(), devices[0].rssi, devices[0].class_of_device), (None, Some(-60), Some(0x5A020C)));
    // The cancelled request's answer comes late and is only counted.
    let unexpected = h.host.counters().unexpected_events;
    h.ev(&name(0x02, PHONE, ""));
    assert_eq!(h.host.counters().unexpected_events, unexpected + 1);
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn a_1_1_inquiry_with_names_lists_input_devices_first() {
    let mut h = H::csr();
    h.events();
    let config = DiscoveryConfig { names: true, ..DiscoveryConfig::new() };
    h.host.start_discovery(h.now, config).unwrap();
    assert_eq!(h.host.state(), State::Busy);
    // No Set_Event_Mask, no Write_Inquiry_Mode (1.2), no LE scan: straight to a 5.12 s inquiry.
    assert_eq!(h.cmd(), [0x01, 0x04, 5, 0x33, 0x8B, 0x9E, 0x04, 0x00]);
    h.ev(&cs(0, 0x0401));
    h.ev(&result(PHONE, 0x5A020C, 0x1111));
    h.ev(&result(KEYBOARD, 0x002540, 0x2222));
    h.ev(&result(MOUSE, 0x002580, 0x3333));
    // Seen again: one entry each.
    h.ev(&result(KEYBOARD, 0x002540, 0x2222));
    h.quiet();
    h.ev(&[0x01, 1, 0x00]);

    // The keyboard first: an input device.
    let mut request = vec![0x19, 0x04, 10];
    request.extend(KEYBOARD);
    request.extend([1, 0, 0x22, 0xA2]);
    assert_eq!(h.cmd(), request);
    h.ev(&cs(0, 0x0419));
    // An answer for another device is not this request's.
    h.ev(&name(0, PHONE, "Not asked"));
    h.quiet();
    h.ev(&name(0, KEYBOARD, "Keys One"));
    // Then the mouse; its page fails (Page Timeout).
    assert_eq!(h.cmd()[3..9], MOUSE);
    h.ev(&cs(0, 0x0419));
    h.ev(&name(0x04, MOUSE, ""));
    // Then the phone, which refuses at once.
    assert_eq!(h.cmd()[3..9], PHONE);
    h.ev(&cs(0x0C, 0x0419));
    let devices = h.devices();
    assert_eq!(devices.len(), 3);
    let names: Vec<_> = devices.iter().map(|d| (d.address.0, d.name.as_deref())).collect();
    assert_eq!(names, [(PHONE, None), (KEYBOARD, Some("Keys One")), (MOUSE, None)]);
    assert!(devices.iter().all(|d| d.transport == Transport::Classic && d.connectable && d.rssi.is_none()));
    assert!(devices[1].is_input() && devices[2].is_input() && !devices[0].is_input());
    assert_eq!((devices[1].page_scan_repetition, devices[1].clock_offset), (1, 0x2222));
    assert_eq!(h.host.counters().unexpected_events, 1);
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn without_names_the_inquiry_ends_the_discovery() {
    let mut h = H::csr();
    h.events();
    h.host.start_discovery(h.now, DiscoveryConfig { inquiry_length: 1, ..DiscoveryConfig::new() }).unwrap();
    h.cmd();
    h.ev(&cs(0, 0x0401));
    h.ev(&result(KEYBOARD, 0x002540, 0));
    // No Inquiry Complete: cancelled after 1.28 s and 2 s more.
    h.advance(1280 + 2000);
    assert_eq!(h.cmd(), [0x02, 0x04, 0]);
    h.ev(&cc(0x0402, &[0]));
    h.quiet();
    let devices = h.devices();
    assert_eq!((devices.len(), devices[0].name.as_deref()), (1, None));
}

#[test]
fn a_1_1_name_request_that_never_ends_ends_the_names() {
    let mut h = H::csr();
    h.events();
    h.host.start_discovery(h.now, DiscoveryConfig { names: true, ..DiscoveryConfig::new() }).unwrap();
    h.cmd();
    h.ev(&cs(0, 0x0401));
    h.ev(&result(KEYBOARD, 0x002540, 0));
    h.ev(&result(MOUSE, 0x002580, 0));
    h.ev(&[0x01, 1, 0x00]);
    assert_eq!(h.cmd()[3..9], KEYBOARD);
    h.ev(&cs(0, 0x0419));
    h.advance(5999);
    h.quiet();
    // 1.1 has no Remote_Name_Request_Cancel: the discovery ends with what it has.
    h.advance(1);
    h.quiet();
    assert_eq!(h.devices().len(), 2);
    assert_eq!(h.host.state(), State::Ready);
    // The answer arriving later is only counted.
    h.ev(&name(0, KEYBOARD, "Late"));
    assert_eq!(h.host.counters().unexpected_events, 1);
}

#[test]
fn bad_start_up_answers_break_the_host() {
    // Features of the wrong length.
    let mut h = H::new();
    h.answer(0x0C03, &[0]);
    h.answer(0x1001, &CSR_VERSION);
    h.answer(0x1009, &[0, 1, 2, 3, 4, 5, 6]);
    h.answer(0x1005, &CSR_BUFFERS);
    h.answer(0x1003, &[0, 0xFF]);
    assert_eq!(h.events(), [HostEvent::Failed(Failure { step: Step::ReadLocalFeatures, kind: FailureKind::Malformed })]);
    assert_eq!(h.host.state(), State::Broken);

    // No ACL buffers.
    let mut h = H::new();
    h.answer(0x0C03, &[0]);
    h.answer(0x1001, &CSR_VERSION);
    h.answer(0x1009, &[0, 1, 2, 3, 4, 5, 6]);
    h.answer(0x1005, &[0, 0, 0, 0x40, 0, 0, 8, 0]);
    h.answer(0x1003, &CSR_FEATURES);
    assert_eq!(h.events(), [HostEvent::Failed(Failure { step: Step::ReadLocalFeatures, kind: FailureKind::Malformed })]);

    // An LE controller refusing LE_Read_Buffer_Size for another reason is still broken.
    let mut h = H::new();
    h.answer(0x0C03, &[0]);
    h.answer(0x1001, &[0, 0x09, 0, 0, 0x09, 0x0A, 0, 0, 0]);
    h.answer(0x1009, &[0, 1, 2, 3, 4, 5, 6]);
    h.answer(0x1005, &CSR_BUFFERS);
    h.answer(0x2002, &[0x0C]);
    assert_eq!(h.events(), [HostEvent::Failed(Failure { step: Step::LeReadBufferSize, kind: FailureKind::Status(0x0C) })]);
    assert_eq!(h.host.state(), State::Broken);
}
