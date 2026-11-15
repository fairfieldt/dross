//! The host against scripted HCI byte traces. Section references: "E" Vol 4 Part E (HCI), "A"
//! Vol 3 Part A (L2CAP), "F" Vol 3 Part F (ATT), Bluetooth Core Specification 5.x.

use bt_host::Error;
use bt_host::addr::{Address, AddressKind, Peer};
use bt_host::att::{AttributeData, ErrorResponse, Uuid};
use bt_host::hci::PacketType;
use bt_host::host::{
    Config, ConnectConfig, Connection, ControllerInfo, Failure, FailureKind, Host, HostEvent, Rssi, ScanConfig,
    ScanSummary, State, Step, Transmit,
};

const T0: u64 = 10_000;
const HANDLE: u16 = 0x0040;
/// The known peer, random static, written C1:22:33:44:55:66.
const PEER_WIRE: [u8; 6] = [0x66, 0x55, 0x44, 0x33, 0x22, 0xC1];
const PEER: Peer = Peer { kind: AddressKind::Random, address: Address(PEER_WIRE) };
const OWN: Address = Address([0x11, 0x22, 0x33, 0x44, 0x55, 0xD6]);
/// The controller's public address, as READ_BD_ADDR answers it in these tests.
const PUBLIC: Address = Address([1, 2, 3, 4, 5, 6]);
const KEY: [u8; 16] = [7; 16];

fn cc_n(n: u8, op: u16, ret: &[u8]) -> Vec<u8> {
    let mut v = vec![0x0E, (3 + ret.len()) as u8, n];
    v.extend(op.to_le_bytes());
    v.extend(ret);
    v
}

/// Command Complete (E §7.7.14), one more command allowed.
fn cc(op: u16, ret: &[u8]) -> Vec<u8> {
    cc_n(1, op, ret)
}

/// Command Status (E §7.7.15).
fn cs(status: u8, op: u16) -> Vec<u8> {
    let o = op.to_le_bytes();
    vec![0x0F, 4, status, 1, o[0], o[1]]
}

/// Disconnection Complete (E §7.7.5).
fn dc(status: u8, handle: u16, reason: u8) -> Vec<u8> {
    let h = handle.to_le_bytes();
    vec![0x05, 4, status, h[0], h[1], reason]
}

/// Number Of Completed Packets (E §7.7.19).
fn nocp(pairs: &[(u16, u16)]) -> Vec<u8> {
    let mut v = vec![0x13, (1 + 4 * pairs.len()) as u8, pairs.len() as u8];
    for (h, n) in pairs {
        v.extend(h.to_le_bytes());
        v.extend(n.to_le_bytes());
    }
    v
}

/// LE Advertising Report (E §7.7.65.2): (address type, address, data, RSSI) per report.
fn adv(reports: &[(u8, [u8; 6], &[u8], i8)]) -> Vec<u8> {
    let mut p = vec![0x02, reports.len() as u8];
    for (t, a, d, rssi) in reports {
        p.extend([0x00, *t]);
        p.extend(a);
        p.push(d.len() as u8);
        p.extend(*d);
        p.push(*rssi as u8);
    }
    let mut e = vec![0x3E, p.len() as u8];
    e.extend(p);
    e
}

/// LE Connection Complete (E §7.7.65.1).
fn le_cc(status: u8, role: u8, peer_type: u8, addr: [u8; 6]) -> Vec<u8> {
    let mut v = vec![0x3E, 19, 0x01, status, 0x40, 0x00, role, peer_type];
    v.extend(addr);
    v.extend([0x18, 0x00, 0x00, 0x00, 0xC8, 0x00, 0x00]);
    v
}

/// One ACL packet (E §5.4.2) with a raw boundary flag.
fn acl(handle: u16, boundary: u16, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend((handle | (boundary << 12)).to_le_bytes());
    v.extend((data.len() as u16).to_le_bytes());
    v.extend(data);
    v
}

/// L2CAP basic frame (A §3.1).
fn frame(cid: u16, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend((payload.len() as u16).to_le_bytes());
    v.extend(cid.to_le_bytes());
    v.extend(payload);
    v
}

/// The ACL packet the host sends for one ATT PDU in one fragment.
fn att_out(pdu: &[u8]) -> Vec<u8> {
    acl(HANDLE, 0b00, &frame(4, pdu))
}

struct H {
    host: Host,
    now: u64,
}

impl H {
    fn new() -> Self {
        H { host: Host::new(Config::default()).unwrap(), now: T0 }
    }

    fn tx(&mut self) -> Option<Transmit> {
        self.host.poll_transmit()
    }

    fn cmd(&mut self) -> Vec<u8> {
        let t = self.tx().expect("a command to send");
        assert_eq!(t.kind, PacketType::Command);
        t.bytes
    }

    fn acl(&mut self) -> Vec<u8> {
        let t = self.tx().expect("an ACL packet to send");
        assert_eq!(t.kind, PacketType::Acl);
        t.bytes
    }

    fn quiet(&mut self) {
        assert_eq!(self.tx(), None);
    }

    fn ev(&mut self, e: &[u8]) {
        self.host.handle_event(self.now, e).unwrap();
    }

    /// The controller delivers one ATT PDU from the peer (boundary 0b10, as LE controllers send).
    fn att_in(&mut self, pdu: &[u8]) {
        self.host.handle_acl(&acl(HANDLE, 0b10, &frame(4, pdu))).unwrap();
    }

    fn events(&mut self) -> Vec<HostEvent> {
        std::iter::from_fn(|| self.host.poll_event()).collect()
    }

    fn at(&mut self, t: u64) {
        self.now = t;
        self.host.tick(t);
    }

    /// Expects `command`, answers with Command Complete carrying `ret`.
    fn step(&mut self, command: &[u8], ret: &[u8]) {
        assert_eq!(self.cmd(), command);
        let op = u16::from_le_bytes([command[0], command[1]]);
        self.ev(&cc(op, ret));
    }
}

const VERSION_RET: [u8; 9] = [0x00, 0x0A, 0x34, 0x12, 0x0A, 0x1D, 0x00, 0x78, 0x56];
const BUFFER_RET: [u8; 8] = [0x00, 0xFD, 0x03, 0x40, 0x08, 0x00, 0x01, 0x00];

/// Start-up up to LE_Read_Buffer_Size, which returns `le`.
fn init_to_le_buffer(h: &mut H, le: &[u8]) {
    h.host.start(h.now).unwrap();
    h.step(&[0x03, 0x0C, 0x00], &[0x00]);
    h.step(&[0x01, 0x10, 0x00], &VERSION_RET);
    h.step(&[0x09, 0x10, 0x00], &[0x00, 1, 2, 3, 4, 5, 6]);
    h.step(&[0x05, 0x10, 0x00], &BUFFER_RET);
    h.step(&[0x02, 0x20, 0x00], le);
}

fn init_with(h: &mut H, le: &[u8]) -> ControllerInfo {
    init_to_le_buffer(h, le);
    h.step(&[0x01, 0x0C, 0x08, 0x10, 0x80, 0, 0, 0, 0, 0, 0x20], &[0x00]);
    h.step(&[0x01, 0x20, 0x08, 0x03, 0, 0, 0, 0, 0, 0, 0], &[0x00]);
    h.quiet();
    let ev = h.events();
    let [HostEvent::Ready(info)] = ev.as_slice() else { panic!("{ev:?}") };
    *info
}

/// LE buffers: 251 bytes, 4 packets.
fn init(h: &mut H) -> ControllerInfo {
    init_with(h, &[0x00, 0xFB, 0x00, 0x04])
}

fn set_address(h: &mut H) {
    h.host.set_random_address(h.now, OWN).unwrap();
    // E §7.8.4
    h.step(&[0x05, 0x20, 0x06, 0x11, 0x22, 0x33, 0x44, 0x55, 0xD6], &[0x00]);
    assert_eq!(h.events(), [HostEvent::RandomAddressSet]);
}

/// E §7.8.12 with the default parameters, peer random C1:22:33:44:55:66, own address public: the
/// controller's, which a paired device knows this host by across start-ups.
const CREATE_CONNECTION: [u8; 28] = [
    0x0D, 0x20, 0x19, 0x60, 0x00, 0x60, 0x00, 0x00, 0x01, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1, 0x00, 0x18, 0x00, 0x28,
    0x00, 0x00, 0x00, 0xC8, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// Up to Command Status for LE_Create_Connection.
fn connecting(h: &mut H) {
    h.host.connect(h.now, ConnectConfig::new(PEER)).unwrap();
    assert_eq!(h.cmd(), CREATE_CONNECTION);
    h.ev(&cs(0x00, 0x200D));
    h.quiet();
}

fn connected_with(h: &mut H, le: &[u8]) {
    init_with(h, le);
    set_address(h);
    connecting(h);
    h.ev(&le_cc(0x00, 0x00, 0x01, PEER_WIRE));
    assert_eq!(
        h.events(),
        [HostEvent::Connected(Connection { handle: HANDLE, peer: PEER, interval: 0x18, latency: 0, supervision_timeout: 0xC8 })]
    );
    assert_eq!(h.host.state(), State::Connected);
    assert_eq!(h.host.att_mtu(), Some(23));
}

fn connected(h: &mut H) {
    connected_with(h, &[0x00, 0xFB, 0x00, 0x04]);
}

fn failed(step: Step, kind: FailureKind) -> HostEvent {
    HostEvent::Failed(Failure { step, kind })
}

// ---- Start-up ----

// E §7.3.2, §7.4.1, §7.4.6, §7.4.5, §7.8.2, §7.3.1, §7.8.1 in that order; E §4.4: one command
// outstanding at a time from reset.
#[test]
fn init_sequence() {
    let mut h = H::new();
    assert_eq!(h.host.state(), State::Off);
    h.host.start(T0).unwrap();
    assert_eq!(h.host.state(), State::Starting);
    assert_eq!(h.cmd(), [0x03, 0x0C, 0x00]);
    // Nothing more until Reset completes.
    h.quiet();
    h.ev(&cc(0x0C03, &[0x00]));
    let info = init(&mut H::new());
    assert_eq!(info.version.hci_version, 0x0A);
    assert_eq!(info.version.company_id, 0x001D);
    assert_eq!(info.version.lmp_subversion, 0x5678);
    assert_eq!(info.buffer.acl_length, 1021);
    assert_eq!((info.acl_length, info.acl_packets, info.shared_buffers), (251, 4, false));
    assert!(info.public_address_set);

    let mut h = H::new();
    init(&mut h);
    assert_eq!(h.host.state(), State::Ready);
    assert_eq!(h.host.acl_credits(), 4);
    assert_eq!(h.host.counters().commands_sent, 7);
    assert_eq!(h.host.next_deadline(), None);
}

// E §7.8.2: LE_ACL_Data_Packet_Length 0 means LE uses the Read_Buffer_Size buffers.
#[test]
fn init_shared_buffers() {
    let mut h = H::new();
    let info = init_with(&mut h, &[0x00, 0x00, 0x00, 0x00]);
    assert_eq!((info.acl_length, info.acl_packets, info.shared_buffers), (1021, 8, true));
    assert_eq!(h.host.acl_credits(), 8);
}

// E §7.7.14: a non-zero Status in Return_Parameters fails the step.
#[test]
fn init_reset_error_status() {
    let mut h = H::new();
    h.host.start(T0).unwrap();
    h.step(&[0x03, 0x0C, 0x00], &[0x03]);
    assert_eq!(h.events(), [failed(Step::Reset, FailureKind::Status(0x03))]);
    assert_eq!(h.host.state(), State::Broken);
    h.quiet();
    // A broken host can start again.
    init(&mut h);
}

#[test]
fn init_command_timeout() {
    let mut h = H::new();
    h.host.start(T0).unwrap();
    h.cmd();
    assert_eq!(h.host.next_deadline(), Some(T0 + 1000));
    h.at(T0 + 999);
    assert_eq!(h.events(), []);
    h.at(T0 + 1000);
    assert_eq!(h.events(), [failed(Step::Reset, FailureKind::Timeout)]);
    assert_eq!(h.host.state(), State::Broken);
    assert_eq!(h.host.next_deadline(), None);
    // A late answer is only counted.
    h.ev(&cc(0x0C03, &[0x00]));
    assert_eq!(h.host.counters().unexpected_events, 1);
    assert_eq!(h.events(), []);
}

// E §7.4.1: the return parameters are 9 octets with Status; a short one is malformed.
#[test]
fn init_malformed_return() {
    let mut h = H::new();
    h.host.start(T0).unwrap();
    h.step(&[0x03, 0x0C, 0x00], &[0x00]);
    h.step(&[0x01, 0x10, 0x00], &VERSION_RET[..8]);
    assert_eq!(h.events(), [failed(Step::ReadLocalVersion, FailureKind::Malformed)]);
    assert_eq!(h.host.state(), State::Broken);
}

// E §7.8.2: LE_ACL_Data_Packet_Length is at least 0x001B when non-zero.
#[test]
fn init_le_buffer_too_small() {
    let mut h = H::new();
    init_to_le_buffer(&mut h, &[0x00, 0x1A, 0x00, 0x04]);
    assert_eq!(h.events(), [failed(Step::LeReadBufferSize, FailureKind::Malformed)]);
}

// E §4.4 and §7.7.14: Num_HCI_Command_Packets 0 stops commands until an event raises it; a
// Command Complete with opcode 0x0000 only carries the count.
#[test]
fn command_flow_control() {
    let mut h = H::new();
    h.host.start(T0).unwrap();
    assert_eq!(h.cmd(), [0x03, 0x0C, 0x00]);
    h.ev(&cc_n(0, 0x0C03, &[0x00]));
    assert_eq!(h.host.command_credits(), 0);
    h.quiet();
    h.ev(&cc_n(1, 0x0000, &[]));
    assert_eq!(h.cmd(), [0x01, 0x10, 0x00]);
    // The waiting time counts towards the next command's timeout.
    h.ev(&cc_n(0, 0x1001, &VERSION_RET));
    h.quiet();
    h.at(T0 + 1000);
    assert_eq!(h.events(), [failed(Step::ReadBdAddr, FailureKind::Timeout)]);
}

#[test]
fn unexpected_and_malformed_events_counted() {
    let mut h = H::new();
    init(&mut h);
    h.ev(&cc(0x2005, &[0x00]));
    h.ev(&dc(0x00, HANDLE, 0x13));
    h.ev(&nocp(&[(HANDLE, 1)]));
    h.ev(&[0x08, 0x04, 0x00, 0x40, 0x00, 0x01]);
    assert_eq!(h.host.counters().unexpected_events, 4);
    assert_eq!(h.host.handle_event(T0, &[0x0E, 0x05, 0x01]), Err(Error::Malformed));
    assert_eq!(h.host.handle_packet(T0, PacketType::Command, &[0x03, 0x0C, 0x00]), Err(Error::Malformed));
    assert_eq!(h.host.counters().malformed_events, 1);
    assert_eq!(h.events(), []);
    assert_eq!(h.host.state(), State::Ready);
}

// E §7.7.16: Hardware Error leaves the controller in an unknown state; the host needs a reset.
#[test]
fn hardware_error() {
    let mut h = H::new();
    init(&mut h);
    h.host.start_scan(h.now, ScanConfig::new(5000, None, KEY)).unwrap();
    h.step(&[0x0B, 0x20, 0x07, 0x00, 0x60, 0x00, 0x30, 0x00, 0x00, 0x00], &[0x00]);
    h.step(&[0x0C, 0x20, 0x02, 0x01, 0x00], &[0x00]);
    h.ev(&[0x10, 0x01, 0x01]);
    assert_eq!(h.events(), [failed(Step::Scanning, FailureKind::HardwareError(0x01))]);
    assert_eq!(h.host.state(), State::Broken);
    assert_eq!(h.host.start_scan(h.now, ScanConfig::new(5000, None, KEY)), Err(Error::InvalidState));
    init(&mut h);
}

// E §5.4.4: vendor event 0xFF passes through unchanged.
#[test]
fn vendor_event_passthrough() {
    let mut h = H::new();
    h.ev(&[0xFF, 0x04, 0x00, 0x02, 0xAB, 0xCD]);
    assert_eq!(h.events(), [HostEvent::Vendor(vec![0x00, 0x02, 0xAB, 0xCD])]);
}

// ---- Passive scan ----

const A: [u8; 6] = [0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xE6];
const B: [u8; 6] = [0xB1, 0xB2, 0xB3, 0xB4, 0xB5, 0xF6];
const C: [u8; 6] = [0xC9, 0xCA, 0xCB, 0xCC, 0xCD, 0xCE];

fn scanning(h: &mut H, peer: Option<Peer>) {
    h.host.start_scan(h.now, ScanConfig::new(5000, peer, KEY)).unwrap();
    // E §7.8.10 passive, own address public (no random address set), accept all.
    h.step(&[0x0B, 0x20, 0x07, 0x00, 0x60, 0x00, 0x30, 0x00, 0x00, 0x00], &[0x00]);
    // E §7.8.11 enable, duplicates not filtered.
    h.step(&[0x0C, 0x20, 0x02, 0x01, 0x00], &[0x00]);
    h.quiet();
    assert_eq!(h.host.state(), State::Busy);
    assert_eq!(h.host.next_deadline(), Some(h.now + 5000));
}

fn finish_scan(h: &mut H) -> ScanSummary {
    h.at(h.now + 5000);
    h.step(&[0x0C, 0x20, 0x02, 0x00, 0x00], &[0x00]);
    let ev = h.events();
    let [HostEvent::ScanComplete(s)] = ev.as_slice() else { panic!("{ev:?}") };
    assert_eq!(h.host.state(), State::Ready);
    *s
}

/// Debug output of `x` holds none of these addresses (Debug prints bytes in decimal).
fn holds_no_address<T: std::fmt::Debug>(x: &T, addresses: &[[u8; 6]]) {
    let s = format!("{x:?}");
    for a in addresses {
        for b in a {
            assert!(!s.contains(&b.to_string()), "{b} in {s}");
        }
    }
}

// E §7.7.65.2: several reports per event, duplicates (filter off), RSSI 127 not available, a
// truncated event rejected whole, the same bytes under another address type counted apart.
#[test]
fn scan_mixed_reports() {
    let mut h = H::new();
    init(&mut h);
    scanning(&mut h, Some(PEER));
    let t = h.now;
    h.ev(&adv(&[(0x01, A, b"\x02\x01\x06", -50), (0x01, B, b"", -70)]));
    h.ev(&adv(&[(0x01, A, b"\x02\x01\x06", -52), (0x01, PEER_WIRE, b"\x05\x09peer", -40)]));
    let mut truncated = adv(&[(0x01, C, b"\x02\x01\x06", -60), (0x01, B, b"", -61)]);
    truncated.pop();
    truncated[1] -= 1;
    assert_eq!(h.host.handle_event(h.now, &truncated), Err(Error::Malformed));
    h.ev(&adv(&[(0x01, C, b"", 127)]));
    h.ev(&adv(&[(0x00, A, b"", -60)]));
    let s = finish_scan(&mut h);
    assert_eq!(
        s,
        ScanSummary {
            reports: 6,
            distinct: 5,
            distinct_capped: false,
            rssi: Some(Rssi { min: -70, median: -52, max: -40 }),
            rssi_unavailable: 1,
            rejected_events: 1,
            peer_seen: true,
            peer_reports: 1,
            peer_rssi_max: Some(-40),
            elapsed_ms: 5000,
        }
    );
    assert_eq!(h.now - t, 5000);
    holds_no_address(&s, &[A, B, C]);
    assert_eq!(h.host.counters().malformed_events, 1);
}

// Section 5 of the plan: the peer matches on address type and address only.
#[test]
fn scan_peer_absent_or_other_type() {
    let mut h = H::new();
    init(&mut h);
    scanning(&mut h, Some(PEER));
    h.ev(&adv(&[(0x00, PEER_WIRE, b"", -40), (0x01, A, b"", -45)]));
    let s = finish_scan(&mut h);
    assert!(!s.peer_seen);
    assert_eq!((s.reports, s.distinct, s.peer_reports, s.peer_rssi_max), (2, 2, 0, None));
    assert_eq!(s.rssi, Some(Rssi { min: -45, median: -45, max: -40 }));

    scanning(&mut h, None);
    let s = finish_scan(&mut h);
    assert_eq!((s.reports, s.distinct, s.rssi, s.peer_seen), (0, 0, None, false));
}

// The median of an even count is the lower middle value.
#[test]
fn scan_median_even() {
    let mut h = H::new();
    init(&mut h);
    scanning(&mut h, None);
    h.ev(&adv(&[(0x01, A, b"", -80), (0x01, B, b"", -30), (0x01, C, b"", -60), (0x01, A, b"", -50)]));
    let s = finish_scan(&mut h);
    assert_eq!(s.rssi, Some(Rssi { min: -80, median: -60, max: -30 }));
    assert_eq!((s.reports, s.distinct), (4, 3));
}

// Many advertisers: each counted once, however often it repeats.
#[test]
fn scan_distinct_many() {
    let mut h = H::new();
    init(&mut h);
    scanning(&mut h, None);
    for round in 0..3 {
        for i in 0..100u8 {
            h.ev(&adv(&[(0x01, [i, round, 0, 0, 0, 0xC0], b"", -60)]));
        }
    }
    let s = finish_scan(&mut h);
    assert_eq!((s.reports, s.distinct, s.distinct_capped), (300, 300, false));
    let mut h = H::new();
    init(&mut h);
    scanning(&mut h, None);
    for _ in 0..3 {
        for i in 0..100u8 {
            h.ev(&adv(&[(0x01, [i, 0, 0, 0, 0, 0xC0], b"", -60)]));
        }
    }
    let s = finish_scan(&mut h);
    assert_eq!((s.reports, s.distinct), (300, 100));
}

#[test]
fn scan_reports_outside_scan_ignored() {
    let mut h = H::new();
    init(&mut h);
    h.ev(&adv(&[(0x01, A, b"", -50)]));
    assert_eq!(h.host.counters().unexpected_events, 1);
    scanning(&mut h, None);
    let s = finish_scan(&mut h);
    assert_eq!(s.reports, 0);
    h.ev(&adv(&[(0x01, A, b"", -50)]));
    assert_eq!(h.host.counters().unexpected_events, 2);
}

#[test]
fn scan_arguments() {
    let mut h = H::new();
    assert_eq!(h.host.start_scan(T0, ScanConfig::new(5000, None, KEY)), Err(Error::InvalidState));
    init(&mut h);
    assert_eq!(h.host.start_scan(T0, ScanConfig::new(0, None, KEY)), Err(Error::InvalidParameter));
    assert_eq!(h.host.start_scan(T0, ScanConfig::new(30_001, None, KEY)), Err(Error::InvalidParameter));
    let mut c = ScanConfig::new(5000, None, KEY);
    c.window = c.interval + 1;
    assert_eq!(h.host.start_scan(T0, c), Err(Error::InvalidParameter));
    h.host.start_scan(T0, ScanConfig::new(5000, None, KEY)).unwrap();
    assert_eq!(h.host.start_scan(T0, ScanConfig::new(5000, None, KEY)), Err(Error::Busy));
    assert_eq!(h.host.start(T0), Err(Error::Busy));
}

// After a random address is set, the scan names it as own address (E §7.8.10 Own_Address_Type).
#[test]
fn scan_own_address_random_after_set() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    h.host.start_scan(h.now, ScanConfig::new(5000, None, KEY)).unwrap();
    assert_eq!(h.cmd(), [0x0B, 0x20, 0x07, 0x00, 0x60, 0x00, 0x30, 0x00, 0x01, 0x00]);
}

// E §7.7.15: a command the controller refuses with Command Status.
#[test]
fn scan_parameters_refused_by_status() {
    let mut h = H::new();
    init(&mut h);
    h.host.start_scan(h.now, ScanConfig::new(5000, None, KEY)).unwrap();
    h.cmd();
    h.ev(&cs(0x01, 0x200B));
    assert_eq!(h.events(), [failed(Step::ScanParameters, FailureKind::Status(0x01))]);
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn scan_enable_error() {
    let mut h = H::new();
    init(&mut h);
    h.host.start_scan(h.now, ScanConfig::new(5000, None, KEY)).unwrap();
    h.step(&[0x0B, 0x20, 0x07, 0x00, 0x60, 0x00, 0x30, 0x00, 0x00, 0x00], &[0x00]);
    h.step(&[0x0C, 0x20, 0x02, 0x01, 0x00], &[0x0C]);
    assert_eq!(h.events(), [failed(Step::ScanEnable, FailureKind::Status(0x0C))]);
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn scan_disable_timeout() {
    let mut h = H::new();
    init(&mut h);
    scanning(&mut h, None);
    h.at(h.now + 5000);
    assert_eq!(h.cmd(), [0x0C, 0x20, 0x02, 0x00, 0x00]);
    h.at(h.now + 1000);
    assert_eq!(h.events(), [failed(Step::ScanDisable, FailureKind::Timeout)]);
    assert_eq!(h.host.state(), State::Broken);
}

// ---- Connection ----

#[test]
fn connect_success() {
    let mut h = H::new();
    connected(&mut h);
    assert_eq!(h.host.next_deadline(), None);
}

#[test]
fn connect_needs_an_own_address() {
    // A controller with no public address (BD_ADDR all zero) connects only from a random one.
    let mut h = H::new();
    h.host.start(h.now).unwrap();
    h.step(&[0x03, 0x0C, 0x00], &[0x00]);
    h.step(&[0x01, 0x10, 0x00], &VERSION_RET);
    h.step(&[0x09, 0x10, 0x00], &[0x00, 0, 0, 0, 0, 0, 0]);
    h.step(&[0x05, 0x10, 0x00], &BUFFER_RET);
    h.step(&[0x02, 0x20, 0x00], &[0x00, 0xFB, 0x00, 0x04]);
    h.step(&[0x01, 0x0C, 0x08, 0x10, 0x80, 0, 0, 0, 0, 0, 0x20], &[0x00]);
    h.step(&[0x01, 0x20, 0x08, 0x03, 0, 0, 0, 0, 0, 0, 0], &[0x00]);
    h.quiet();
    h.events();
    assert_eq!(h.host.connect(T0, ConnectConfig::new(PEER)), Err(Error::InvalidState));
    assert_eq!(h.host.set_random_address(T0, Address([1, 2, 3, 4, 5, 0x06])), Err(Error::InvalidParameter));
}

#[test]
fn set_random_address_error() {
    let mut h = H::new();
    init(&mut h);
    h.host.set_random_address(h.now, OWN).unwrap();
    h.step(&[0x05, 0x20, 0x06, 0x11, 0x22, 0x33, 0x44, 0x55, 0xD6], &[0x0C]);
    assert_eq!(h.events(), [failed(Step::SetRandomAddress, FailureKind::Status(0x0C))]);
}

// E §7.7.65.1: a non-zero Status (here 0x3E, Connection Failed to be Established).
#[test]
fn connect_failure_status() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    connecting(&mut h);
    h.ev(&le_cc(0x3E, 0x00, 0x01, PEER_WIRE));
    assert_eq!(h.events(), [failed(Step::ConnectionComplete, FailureKind::Status(0x3E))]);
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn connect_command_refused() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    h.host.connect(h.now, ConnectConfig::new(PEER)).unwrap();
    h.cmd();
    h.ev(&cs(0x0C, 0x200D));
    assert_eq!(h.events(), [failed(Step::CreateConnection, FailureKind::Status(0x0C))]);
    assert_eq!(h.host.state(), State::Ready);
}

// E §7.8.13: on timeout the host cancels; the controller answers Command Complete and then LE
// Connection Complete with Unknown Connection Identifier (0x02).
#[test]
fn connect_timeout_cancels() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    connecting(&mut h);
    assert_eq!(h.host.next_deadline(), Some(T0 + 5000));
    h.at(T0 + 4999);
    h.quiet();
    h.at(T0 + 5000);
    h.step(&[0x0E, 0x20, 0x00], &[0x00]);
    h.ev(&le_cc(0x02, 0x00, 0x01, PEER_WIRE));
    assert_eq!(h.events(), [failed(Step::ConnectionComplete, FailureKind::Timeout)]);
    assert_eq!(h.host.state(), State::Ready);
}

#[test]
fn connect_cancel_without_completion() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    connecting(&mut h);
    h.at(T0 + 5000);
    h.step(&[0x0E, 0x20, 0x00], &[0x00]);
    h.at(T0 + 6000);
    assert_eq!(h.events(), [failed(Step::ConnectionComplete, FailureKind::Timeout)]);
    assert_eq!(h.host.state(), State::Broken);
}

// The connection wins the race with the cancel: the cancel's Command Disallowed is ignored.
#[test]
fn connect_completes_during_cancel() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    connecting(&mut h);
    h.at(T0 + 5000);
    assert_eq!(h.cmd(), [0x0E, 0x20, 0x00]);
    h.ev(&le_cc(0x00, 0x00, 0x01, PEER_WIRE));
    h.ev(&cc(0x200E, &[0x0C]));
    let ev = h.events();
    assert!(matches!(ev.as_slice(), [HostEvent::Connected(_)]), "{ev:?}");
    assert_eq!(h.host.state(), State::Connected);
}

#[test]
fn connect_unexpected_peer_disconnected() {
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    connecting(&mut h);
    h.ev(&le_cc(0x00, 0x00, 0x00, PEER_WIRE));
    assert_eq!(h.events(), [failed(Step::ConnectionComplete, FailureKind::UnexpectedPeer)]);
    assert_eq!(h.cmd(), [0x06, 0x04, 0x03, 0x40, 0x00, 0x13]);
}

// ---- ATT ----

// F §3.4.2: request with our MTU (247), response with the server's (100); the smaller is used.
#[test]
fn mtu_exchange() {
    let mut h = H::new();
    connected(&mut h);
    h.host.exchange_mtu(h.now).unwrap();
    assert_eq!(h.acl(), [0x40, 0x00, 0x07, 0x00, 0x03, 0x00, 0x04, 0x00, 0x02, 0xF7, 0x00]);
    assert_eq!(h.host.next_deadline(), Some(T0 + 3000));
    h.att_in(&[0x03, 0x64, 0x00]);
    assert_eq!(h.events(), [HostEvent::MtuExchanged { mtu: 100 }]);
    assert_eq!(h.host.att_mtu(), Some(100));
    assert_eq!(h.host.exchange_mtu(h.now), Err(Error::InvalidState));
}

// F §3.4.2.2: a server Rx MTU below 23 still leaves the default.
#[test]
fn mtu_exchange_small_server() {
    let mut h = H::new();
    connected(&mut h);
    h.host.exchange_mtu(h.now).unwrap();
    h.acl();
    h.att_in(&[0x03, 0x10, 0x00]);
    assert_eq!(h.events(), [HostEvent::MtuExchanged { mtu: 23 }]);
}

// F §3.4.1.1: Request Not Supported for Exchange MTU keeps the default ATT_MTU.
#[test]
fn mtu_exchange_error() {
    let mut h = H::new();
    connected(&mut h);
    h.host.exchange_mtu(h.now).unwrap();
    h.acl();
    h.att_in(&[0x01, 0x02, 0x00, 0x00, 0x06]);
    assert_eq!(h.events(), [HostEvent::AttError(ErrorResponse { request: 0x02, handle: 0, code: 0x06 })]);
    assert_eq!(h.host.att_mtu(), Some(23));
}

// F §3.4.4.1 and §3.4.4.2 with a 16-bit and a 128-bit type.
#[test]
fn read_by_type() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read_by_type(h.now, 0x0001, 0xFFFF, Uuid::Uuid16(0x2A19)).unwrap();
    assert_eq!(h.acl(), att_out(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x19, 0x2A]));
    h.att_in(&[0x09, 0x04, 0x03, 0x00, 0x55, 0x66, 0x09, 0x00, 0x77, 0x88]);
    assert_eq!(
        h.events(),
        [HostEvent::ReadByType(vec![
            AttributeData { handle: 3, value: vec![0x55, 0x66] },
            AttributeData { handle: 9, value: vec![0x77, 0x88] },
        ])]
    );

    let uuid = 0x1234_5678_9ABC_DEF0_0FED_CBA9_8765_4321_u128;
    h.host.read_by_type(h.now, 0x0010, 0x0020, Uuid::Uuid128(uuid)).unwrap();
    let mut pdu = vec![0x08, 0x10, 0x00, 0x20, 0x00];
    pdu.extend(uuid.to_le_bytes());
    assert_eq!(h.acl(), att_out(&pdu));
    h.att_in(&[0x09, 0x03, 0x12, 0x00, 0x01]);
    assert_eq!(h.events(), [HostEvent::ReadByType(vec![AttributeData { handle: 0x12, value: vec![1] }])]);
    assert_eq!(h.host.read_by_type(h.now, 0, 1, Uuid::Uuid16(1)), Err(Error::InvalidParameter));
    assert_eq!(h.host.read_by_type(h.now, 5, 4, Uuid::Uuid16(1)), Err(Error::InvalidParameter));
}

// F §3.4.4.3 and §3.4.4.4.
#[test]
fn read() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read(h.now, 0x002A).unwrap();
    assert_eq!(h.acl(), att_out(&[0x0A, 0x2A, 0x00]));
    h.att_in(&[0x0B, b'r', b'u', b'n', b'4', b'2']);
    assert_eq!(h.events(), [HostEvent::ReadValue { handle: 0x2A, value: b"run42".to_vec() }]);
    assert_eq!(h.host.read(h.now, 0), Err(Error::InvalidParameter));
}

// E §5.4.2 and A §3.1: with 27-byte LE buffers a 245-byte Read Response arrives as a first
// fragment (boundary 0b10) and continuing fragments (0b01).
#[test]
fn read_reassembled_from_fragments() {
    let mut h = H::new();
    connected_with(&mut h, &[0x00, 0x1B, 0x00, 0x02]);
    h.host.exchange_mtu(h.now).unwrap();
    h.acl();
    h.att_in(&[0x03, 0xF7, 0x00]);
    h.events();
    h.host.read(h.now, 0x002A).unwrap();
    h.acl();
    let mut pdu = vec![0x0B];
    pdu.extend((0..245u32).map(|i| i as u8));
    let f = frame(4, &pdu);
    let pieces: Vec<&[u8]> = f.chunks(27).collect();
    assert_eq!(pieces.len(), 10);
    for (i, piece) in pieces.iter().enumerate() {
        assert_eq!(h.events(), []);
        h.host.handle_acl(&acl(HANDLE, if i == 0 { 0b10 } else { 0b01 }, piece)).unwrap();
    }
    assert_eq!(h.events(), [HostEvent::ReadValue { handle: 0x2A, value: pdu[1..].to_vec() }]);
    assert_eq!(h.host.counters().acl_received, 11);
}

// F §3.4.1.1: Read Not Permitted for a Read Request.
#[test]
fn att_error_response() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read(h.now, 0x002A).unwrap();
    h.acl();
    h.att_in(&[0x01, 0x0A, 0x2A, 0x00, 0x02]);
    assert_eq!(h.events(), [HostEvent::AttError(ErrorResponse { request: 0x0A, handle: 0x2A, code: 0x02 })]);
    // Idle again: another request is accepted.
    h.host.read_by_type(h.now, 1, 0xFFFF, Uuid::Uuid16(0x2A00)).unwrap();
    h.acl();
    // F §3.4.4.1: Attribute Not Found ends a Read By Type search.
    h.att_in(&[0x01, 0x08, 0x01, 0x00, 0x0A]);
    assert_eq!(h.events(), [HostEvent::AttError(ErrorResponse { request: 0x08, handle: 1, code: 0x0A })]);
}

#[test]
fn att_malformed_and_mismatched_responses() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read_by_type(h.now, 1, 0xFFFF, Uuid::Uuid16(0x2A00)).unwrap();
    h.acl();
    h.att_in(&[0x09, 0x04, 0x03, 0x00, 0x55]);
    assert_eq!(h.events(), [failed(Step::ReadByType, FailureKind::Malformed)]);
    h.host.read(h.now, 3).unwrap();
    h.acl();
    h.att_in(&[0x03, 0x64, 0x00]);
    assert_eq!(h.events(), [failed(Step::Read, FailureKind::Malformed)]);
    // An Error Response for another request ends the outstanding one too.
    h.host.read(h.now, 3).unwrap();
    h.acl();
    h.att_in(&[0x01, 0x08, 0x03, 0x00, 0x0A]);
    assert_eq!(h.events(), [failed(Step::Read, FailureKind::Malformed)]);
    // With nothing outstanding a response is only counted.
    h.att_in(&[0x0B, 0x01]);
    assert_eq!(h.events(), []);
    assert_eq!(h.host.counters().att_unexpected, 1);
    assert_eq!(h.host.state(), State::Connected);
}

// F §3.3.2: one request outstanding at a time.
#[test]
fn att_one_request_at_a_time() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read(h.now, 3).unwrap();
    assert_eq!(h.host.read(h.now, 4), Err(Error::Busy));
    assert_eq!(h.host.exchange_mtu(h.now), Err(Error::Busy));
}

#[test]
fn att_without_connection() {
    let mut h = H::new();
    init(&mut h);
    assert_eq!(h.host.read(h.now, 3), Err(Error::NotConnected));
    assert_eq!(h.host.exchange_mtu(h.now), Err(Error::NotConnected));
    assert_eq!(h.host.disconnect(h.now), Err(Error::NotConnected));
}

// F §3.3.3: after a transaction timeout no more ATT goes over the bearer; the host disconnects.
#[test]
fn att_timeout_disconnects() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read(h.now, 3).unwrap();
    h.acl();
    h.at(T0 + 3000);
    assert_eq!(h.events(), [failed(Step::Read, FailureKind::Timeout)]);
    assert_eq!(h.cmd(), [0x06, 0x04, 0x03, 0x40, 0x00, 0x13]);
    h.ev(&cs(0x00, 0x0406));
    h.ev(&dc(0x00, HANDLE, 0x16));
    assert_eq!(h.events(), [HostEvent::Disconnected { reason: 0x16 }]);
    assert_eq!(h.host.state(), State::Ready);
}

// E §4.1 and §7.7.19: ACL packets wait for buffers; Number Of Completed Packets returns them for
// our handle only, never above the total.
#[test]
fn acl_credits() {
    let mut h = H::new();
    connected_with(&mut h, &[0x00, 0x1B, 0x00, 0x02]);
    h.host.exchange_mtu(h.now).unwrap();
    h.acl();
    // The server indicates twice; each needs a confirmation (F §3.4.7.2).
    h.att_in(&[0x1D, 0x05, 0x00, 0x01]);
    h.att_in(&[0x1D, 0x05, 0x00, 0x02]);
    assert_eq!(h.acl(), att_out(&[0x1E]));
    assert_eq!(h.host.acl_credits(), 0);
    h.quiet();
    h.ev(&nocp(&[(0x0041, 1)]));
    h.quiet();
    h.ev(&nocp(&[(HANDLE, 1)]));
    assert_eq!(h.acl(), att_out(&[0x1E]));
    h.ev(&nocp(&[(HANDLE, 2)]));
    assert_eq!(h.host.acl_credits(), 2);
    h.ev(&nocp(&[(HANDLE, 1)]));
    assert_eq!(h.host.acl_credits(), 2);
    assert_eq!(h.host.counters().credit_overflow, 1);
    assert_eq!(h.host.counters().unexpected_events, 1);
}

// E §7.1.6 and §7.7.5: Disconnect, Command Status, Disconnection Complete; buffers come back.
#[test]
fn disconnect() {
    let mut h = H::new();
    connected_with(&mut h, &[0x00, 0x1B, 0x00, 0x02]);
    h.host.read(h.now, 3).unwrap();
    h.acl();
    h.att_in(&[0x0B, 0x01]);
    h.events();
    assert_eq!(h.host.acl_credits(), 1);
    h.host.disconnect(h.now).unwrap();
    assert_eq!(h.host.disconnect(h.now), Err(Error::Busy));
    assert_eq!(h.cmd(), [0x06, 0x04, 0x03, 0x40, 0x00, 0x13]);
    h.ev(&cs(0x00, 0x0406));
    assert_eq!(h.host.next_deadline(), Some(T0 + 3000));
    h.ev(&dc(0x00, HANDLE, 0x16));
    assert_eq!(h.events(), [HostEvent::Disconnected { reason: 0x16 }]);
    assert_eq!(h.host.acl_credits(), 2);
    assert_eq!(h.host.state(), State::Ready);
    assert_eq!(h.host.att_mtu(), None);
}

#[test]
fn disconnect_timeout() {
    let mut h = H::new();
    connected(&mut h);
    h.host.disconnect(h.now).unwrap();
    h.cmd();
    h.ev(&cs(0x00, 0x0406));
    h.at(T0 + 3000);
    assert_eq!(h.events(), [failed(Step::DisconnectionComplete, FailureKind::Timeout)]);
    assert_eq!(h.host.state(), State::Broken);
}

#[test]
fn disconnect_refused() {
    let mut h = H::new();
    connected(&mut h);
    h.host.disconnect(h.now).unwrap();
    h.cmd();
    h.ev(&cs(0x0C, 0x0406));
    assert_eq!(h.events(), [failed(Step::Disconnect, FailureKind::Status(0x0C))]);
    assert_eq!(h.host.state(), State::Connected);
}

// E §7.7.5: the peer or the link drops (0x08 Connection Timeout) during a read.
#[test]
fn remote_disconnect_during_read() {
    let mut h = H::new();
    connected(&mut h);
    h.host.read(h.now, 3).unwrap();
    h.acl();
    h.ev(&dc(0x00, HANDLE, 0x08));
    assert_eq!(
        h.events(),
        [failed(Step::Read, FailureKind::Disconnected(0x08)), HostEvent::Disconnected { reason: 0x08 }]
    );
    assert_eq!(h.host.state(), State::Ready);
    assert_eq!(h.host.acl_credits(), 4);
    // Disconnection for a handle that is not ours is only counted.
    h.ev(&dc(0x00, 0x41, 0x13));
    assert_eq!(h.events(), []);
}

// F §3.4.2 (the server may exchange MTU too), §3.4.7.2 (confirm indications), §3.4.1.1 (Request
// Not Supported for other requests); A §4.20 (parameter update rejected).
#[test]
fn server_requests_answered() {
    let mut h = H::new();
    connected(&mut h);
    h.att_in(&[0x02, 0x00, 0x02]);
    assert_eq!(h.acl(), att_out(&[0x03, 0xF7, 0x00]));
    assert_eq!(h.host.att_mtu(), Some(247));
    h.att_in(&[0x1D, 0x03, 0x00, 0xAA]);
    assert_eq!(h.acl(), att_out(&[0x1E]));
    h.att_in(&[0x04, 0x01, 0x00, 0xFF, 0xFF]);
    assert_eq!(h.acl(), att_out(&[0x01, 0x04, 0x00, 0x00, 0x06]));
    h.att_in(&[0x1B, 0x03, 0x00, 0xAA]);
    h.att_in(&[0x52, 0x03, 0x00, 0xAA]);
    h.quiet();
    let upd = [0x12, 0x09, 0x08, 0x00, 0x06, 0x00, 0x0C, 0x00, 0x00, 0x00, 0xC8, 0x00];
    h.host.handle_acl(&acl(HANDLE, 0b10, &frame(5, &upd))).unwrap();
    assert_eq!(h.acl(), acl(HANDLE, 0b00, &frame(5, &[0x13, 0x09, 0x02, 0x00, 0x01, 0x00])));
    // The indication and the notification reach the caller (F §3.4.7).
    let value = |handle| HostEvent::Notification { handle, value: vec![0xAA] };
    assert_eq!(h.events(), [value(3), value(3)]);
}

#[test]
fn acl_dropped() {
    let mut h = H::new();
    connected(&mut h);
    // Wrong handle, unknown channel, continuing fragment without a start, malformed header.
    h.host.handle_acl(&acl(0x41, 0b10, &frame(4, &[0x0B, 0x01]))).unwrap();
    h.host.handle_acl(&acl(HANDLE, 0b10, &frame(7, &[0x01]))).unwrap();
    assert_eq!(h.host.handle_acl(&acl(HANDLE, 0b01, &[0x01])), Err(Error::Malformed));
    assert_eq!(h.host.handle_acl(&[0x40, 0x00, 0x05]), Err(Error::Malformed));
    // A frame longer than the offered ATT_MTU.
    assert_eq!(h.host.handle_acl(&acl(HANDLE, 0b10, &[0xF8, 0x00, 0x04, 0x00])), Err(Error::Malformed));
    assert_eq!(h.host.counters().acl_dropped, 5);
    assert_eq!(h.events(), []);
}

// Done item 3 of the plan end to end: connect, MTU, read by type, read, disconnect.
#[test]
fn connect_and_read_end_to_end() {
    let mut h = H::new();
    connected(&mut h);
    h.host.exchange_mtu(h.now).unwrap();
    h.acl();
    h.att_in(&[0x03, 0x00, 0x02]);
    assert_eq!(h.events(), [HostEvent::MtuExchanged { mtu: 247 }]);
    h.host.read_by_type(h.now, 1, 0xFFFF, Uuid::Uuid16(0x2A19)).unwrap();
    h.acl();
    h.att_in(&[0x09, 0x03, 0x2A, 0x00, 0x07]);
    assert_eq!(h.events(), [HostEvent::ReadByType(vec![AttributeData { handle: 0x2A, value: vec![7] }])]);
    h.host.read(h.now, 0x2A).unwrap();
    h.acl();
    h.att_in(&[0x0B, 0x07]);
    assert_eq!(h.events(), [HostEvent::ReadValue { handle: 0x2A, value: vec![7] }]);
    h.host.disconnect(h.now).unwrap();
    h.cmd();
    h.ev(&cs(0x00, 0x0406));
    h.ev(&dc(0x00, HANDLE, 0x16));
    assert_eq!(h.events(), [HostEvent::Disconnected { reason: 0x16 }]);
    let c = h.host.counters();
    assert_eq!((c.malformed_events, c.unexpected_events, c.acl_dropped, c.att_unexpected), (0, 0, 0, 0));
}

#[test]
fn config_bounds() {
    let c = Config { command_timeout_ms: 0, ..Config::default() };
    assert!(Host::new(c).is_err());
    let c = Config { att_timeout_ms: 30_001, ..Config::default() };
    assert!(Host::new(c).is_err());
    let c = Config { att_mtu: 22, ..Config::default() };
    assert!(Host::new(c).is_err());
    let mut h = H::new();
    init(&mut h);
    set_address(&mut h);
    let c = ConnectConfig { timeout_ms: 0, ..ConnectConfig::new(PEER) };
    assert_eq!(h.host.connect(h.now, c), Err(Error::InvalidParameter));
}

// ---- Pairing (Vol 3 Part H), link encryption (E §7.8.24, §7.7.8), writes and notifications ----

mod pairing {
    use super::*;
    use bt_host::crypto::{c1, reversed, s1};

    const MRAND: [u8; 16] = [0x21; 16];
    const SRAND: [u8; 16] = [0x7E; 16];
    const REQUEST: [u8; 7] = [0x01, 0x00, 0x00, 0x05, 16, 0x00, 0x03];
    /// A keyboard: KeyboardOnly, bonding with MITM, 16-byte keys, distributes its LTK and identity.
    const RESPONSE: [u8; 7] = [0x02, 0x02, 0x00, 0x05, 16, 0x00, 0x03];

    fn smp_in(h: &mut H, pdu: &[u8]) {
        let now = h.now;
        h.host.handle_acl_at(now, &acl(HANDLE, 0b10, &frame(6, pdu))).unwrap();
    }
    fn smp_out(pdu: &[u8]) -> Vec<u8> {
        acl(HANDLE, 0b00, &frame(6, pdu))
    }
    fn tk(passkey: u32) -> [u8; 16] {
        let mut tk = [0u8; 16];
        tk[12..].copy_from_slice(&passkey.to_be_bytes());
        tk
    }
    /// The confirm value either side computes for `random` (H §2.2.3), in PDU byte order.
    fn confirm(passkey: u32, random: &[u8; 16]) -> [u8; 16] {
        // The initiator is this host at the controller's public address (READ_BD_ADDR above).
        reversed(c1(&tk(passkey), &reversed(*random), &reversed(RESPONSE), &reversed(REQUEST), 0, &reversed(PUBLIC.0), 1, &reversed(PEER_WIRE)))
    }
    fn pdu(code: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![code];
        v.extend_from_slice(body);
        v
    }

    /// Connected, pairing started, the Pairing Response answered: returns the confirm the host sent.
    fn to_confirm(h: &mut H, passkey: u32) -> Vec<u8> {
        connected(h);
        h.host.pair(h.now, MRAND, passkey).unwrap();
        assert_eq!(h.host.pair(h.now, MRAND, passkey), Err(Error::Busy));
        // Set_Event_Mask with Encryption Change and Key Refresh added, then the Pairing Request.
        let mask = h.cmd();
        assert_eq!(mask[..3], [0x01, 0x0C, 8]);
        assert_eq!(u64::from_le_bytes(mask[3..].try_into().unwrap()) & (1 << 7 | 1 << 47), 1 << 7 | 1 << 47);
        h.ev(&cc(0x0C01, &[0x00]));
        assert_eq!(h.acl(), smp_out(&REQUEST));
        smp_in(h, &RESPONSE);
        assert_eq!(h.events(), [HostEvent::Passkey(passkey % 1_000_000)]);
        h.acl()
    }

    #[test]
    fn a_keyboard_pairs_by_passkey_then_bonds_and_reports_keys() {
        let mut h = H::new();
        let sent = to_confirm(&mut h, 5_123_456);
        assert_eq!(sent, smp_out(&pdu(0x03, &confirm(123_456, &MRAND))));
        smp_in(&mut h, &pdu(0x03, &confirm(123_456, &SRAND)));
        assert_eq!(h.acl(), smp_out(&pdu(0x04, &MRAND)));
        smp_in(&mut h, &pdu(0x04, &SRAND));
        // The short term key goes to LE_Enable_Encryption with Rand and EDIV zero.
        let stk = reversed(s1(&tk(123_456), &reversed(SRAND), &reversed(MRAND)));
        let mut expected = vec![0x19, 0x20, 28, 0x40, 0x00];
        expected.extend([0; 10]);
        expected.extend(stk);
        assert_eq!(h.cmd(), expected);
        h.ev(&cs(0x00, 0x2019));
        assert!(!h.host.encrypted());
        h.ev(&[0x08, 4, 0x00, 0x40, 0x00, 0x01]);
        assert!(h.host.encrypted());
        assert_eq!(h.events(), [HostEvent::Encrypted { enabled: true }]);
        // The keyboard distributes its keys; the bond is complete with the last one.
        smp_in(&mut h, &pdu(0x06, &[0x5A; 16]));
        smp_in(&mut h, &pdu(0x07, &[0x34, 0x12, 1, 2, 3, 4, 5, 6, 7, 8]));
        smp_in(&mut h, &pdu(0x08, &[0x99; 16]));
        assert_eq!(h.events(), []);
        smp_in(&mut h, &pdu(0x09, &[0x01, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1]));
        let events = h.events();
        let [HostEvent::Paired(bond)] = events.as_slice() else { panic!("{events:?}") };
        assert!(bond.authenticated);
        assert_eq!((bond.ltk, bond.ediv, bond.rand, bond.irk), ([0x5A; 16], 0x1234, [1, 2, 3, 4, 5, 6, 7, 8], Some([0x99; 16])));
        assert_eq!(bond.identity, Some((AddressKind::Random, Address(PEER_WIRE))));
        h.quiet();

        // A later connection is encrypted with the bond.
        h.host.encrypt(h.now, bond).unwrap();
        h.cmd();
        h.ev(&cc(0x0C01, &[0x00]));
        let mut expected = vec![0x19, 0x20, 28, 0x40, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 0x34, 0x12];
        expected.extend([0x5A; 16]);
        assert_eq!(h.cmd(), expected);
        h.ev(&cs(0x00, 0x2019));
        h.ev(&[0x30, 3, 0x00, 0x40, 0x00]);
        assert_eq!(h.events(), [HostEvent::Encrypted { enabled: true }]);

        // Input reports: enable notifications on a characteristic, then receive one.
        h.host.write(h.now, 0x0010, &[0x01, 0x00]).unwrap();
        assert_eq!(h.acl(), att_out(&[0x12, 0x10, 0x00, 0x01, 0x00]));
        h.att_in(&[0x13]);
        assert_eq!(h.events(), [HostEvent::Written { handle: 0x0010 }]);
        h.att_in(&[0x1B, 0x0F, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(
            h.events(),
            [HostEvent::Notification { handle: 0x000F, value: vec![0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00] }]
        );
    }

    #[test]
    fn a_mistyped_passkey_or_a_lost_link_ends_without_a_bond() {
        let mut h = H::new();
        to_confirm(&mut h, 123_456);
        smp_in(&mut h, &pdu(0x03, &confirm(654_321, &SRAND)));
        h.acl();
        smp_in(&mut h, &pdu(0x04, &SRAND));
        assert_eq!(h.acl(), smp_out(&[0x05, 0x04]));
        assert_eq!(h.events(), [HostEvent::PairingFailed(0x04)]);
        assert!(!h.host.encrypted());
        // A new attempt may start, once the controller has returned the four ACL buffers (E §4.1.1).
        h.ev(&nocp(&[(HANDLE, 4)]));
        h.host.pair(h.now, MRAND, 1).unwrap();
        h.cmd();
        h.ev(&cc(0x0C01, &[0x00]));
        h.acl();
        h.ev(&dc(0x00, HANDLE, 0x13));
        assert_eq!(h.events(), [HostEvent::PairingFailed(0x08), HostEvent::Disconnected { reason: 0x13 }]);
    }

    #[test]
    fn pairing_times_out_and_a_peer_cannot_start_one() {
        let mut h = H::new();
        to_confirm(&mut h, 1);
        assert_eq!(h.host.next_deadline(), Some(h.now + 30_000));
        h.now += 30_000;
        h.host.tick(h.now);
        assert_eq!(h.events(), [HostEvent::PairingFailed(0x08)]);
        // A peer's own Pairing Request is refused; its Security Request is reported.
        smp_in(&mut h, &REQUEST);
        assert_eq!(h.acl(), smp_out(&[0x05, 0x07]));
        smp_in(&mut h, &[0x0B, 0x05]);
        assert_eq!(h.events(), [HostEvent::SecurityRequested]);
        // Not connected: nothing to pair or write.
        let mut idle = H::new();
        assert_eq!(idle.host.pair(0, MRAND, 1), Err(Error::NotConnected));
        assert_eq!(idle.host.write(0, 1, &[0]), Err(Error::NotConnected));
    }
}

mod accept_list {
    use super::*;
    use bt_host::hci::ConnectionParameters;

    const MOUSE: Peer = Peer { kind: AddressKind::Public, address: Address([0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6]) };
    const IRK: [u8; 16] = [0x99; 16];

    /// LE_Create_Connection to the Filter Accept List from the public address (E §7.8.12).
    fn create_any() -> Vec<u8> {
        vec![
            0x0D, 0x20, 0x19, 0x60, 0x00, 0x60, 0x00, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0x00, 0x18, 0x00, 0x28, 0x00, 0x00,
            0x00, 0xC8, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]
    }

    #[test]
    fn whichever_listed_device_comes_back_connects() {
        let mut h = H::new();
        init(&mut h);
        h.host.connect_any(h.now, &[(PEER, None), (MOUSE, Some(IRK))], ConnectionParameters::default(), 30_000).unwrap();
        // The resolving list holds the device with an IRK, the accept list both.
        h.step(&[0x2D, 0x20, 0x01, 0x00], &[0x00]);
        h.step(&[0x29, 0x20, 0x00], &[0x00]);
        let mut add = vec![0x27, 0x20, 0x27, 0x00, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6];
        add.extend([0x99; 16]);
        add.extend([0; 16]);
        h.step(&add, &[0x00]);
        h.step(&[0x2D, 0x20, 0x01, 0x01], &[0x00]);
        h.step(&[0x10, 0x20, 0x00], &[0x00]);
        h.step(&[0x11, 0x20, 0x07, 0x01, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1], &[0x00]);
        h.step(&[0x11, 0x20, 0x07, 0x00, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6], &[0x00]);
        assert_eq!(h.cmd(), create_any());
        h.ev(&cs(0x00, 0x200D));
        h.quiet();
        // The mouse, at a private address the controller resolved: its identity (type 0x02, public identity).
        h.ev(&le_cc(0x00, 0x00, 0x02, MOUSE.address.0));
        assert_eq!(
            h.events(),
            [HostEvent::Connected(Connection { handle: HANDLE, peer: MOUSE, interval: 0x18, latency: 0, supervision_timeout: 0xC8 })]
        );
        assert_eq!(h.host.state(), State::Connected);
    }

    #[test]
    fn cancelled_or_refused_it_ends_and_the_host_is_free() {
        let mut h = H::new();
        init(&mut h);
        h.host.connect_any(h.now, &[(PEER, None)], ConnectionParameters::default(), 30_000).unwrap();
        h.step(&[0x10, 0x20, 0x00], &[0x00]);
        h.step(&[0x11, 0x20, 0x07, 0x01, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1], &[0x00]);
        assert_eq!(h.cmd(), create_any());
        h.ev(&cs(0x00, 0x200D));
        // Asked to stop (a search wants the radio): cancel, then Unknown Connection Identifier.
        h.host.cancel_connect(h.now).unwrap();
        h.step(&[0x0E, 0x20, 0x00], &[0x00]);
        h.ev(&le_cc(0x02, 0x00, 0x00, [0; 6]));
        assert_eq!(h.events(), [failed(Step::ConnectionComplete, FailureKind::Timeout)]);
        assert_eq!(h.host.state(), State::Ready);
        assert_eq!(h.host.cancel_connect(h.now), Err(Error::InvalidState));

        // A controller that refuses the list: nothing more is sent, and the host is ready again.
        h.host.connect_any(h.now, &[(PEER, None)], ConnectionParameters::default(), 30_000).unwrap();
        h.step(&[0x10, 0x20, 0x00], &[0x01]);
        h.quiet();
        assert_eq!(h.events(), [failed(Step::AcceptList, FailureKind::Status(0x01))]);
        assert_eq!(h.host.state(), State::Ready);
        assert_eq!(h.host.connect_any(h.now, &[], ConnectionParameters::default(), 30_000), Err(Error::InvalidParameter));
    }
}
