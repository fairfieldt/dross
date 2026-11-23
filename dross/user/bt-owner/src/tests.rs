//! The owner against qca-bt's fake WCN3990 (start-up, in-band sleep, shutdown) with a scripted
//! controller behind it for the standard HCI commands and a room of three advertisers.
extern crate std;

mod headset;
mod radio;

use super::*;
use alloc::{string::ToString, vec};
use bt_host::hci::op;
use oscar_bluetooth_control::{
    counts,
    server,
    wire::{RequestPacket, decode_reply, encode_request},
};
use qca_bt::{
    fake::{self, FakePort, Knobs, Record},
    startup::{Config, Shutdown, ShutdownReport, Startup, Step},
};

/// Addresses (HCI order), the name one of them advertises, and the phone's own address.
const A: [u8; 6] = [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6];
const B: [u8; 6] = [0x9A, 0x8B, 0x7C, 0x6D, 0x5E, 0x4F];
const C: [u8; 6] = [0x13, 0x57, 0x9B, 0xDF, 0x02, 0x46];
const OWN: [u8; 6] = [0x61, 0x62, 0x63, 0x64, 0x65, 0x66];
const NAME: &[u8] = b"SecretName";
/// The classic device the room holds: a wearable headset (Class of Device 0x240404: audio service,
/// Audio/Video major class, wearable headset minor).
const HEADSET: [u8; 6] = [0x4D, 0x3C, 0x2B, 0x1A, 0x09, 0xF8];
const HEADSET_CLASS: [u8; 3] = [0x04, 0x04, 0x24];

/// Command Status for a command answered later (E §7.7.15).
fn status(opcode: u16) -> (u8, Vec<u8>) {
    let [lo, hi] = opcode.to_le_bytes();
    (0x0F, vec![0, 1, lo, hi])
}

/// One Inquiry_Result_with_RSSI (E §7.7.33) for the room's headset: address, repetition mode, a
/// reserved byte, the class, the clock offset, and the signal.
fn inquiry_result_with_rssi() -> (u8, Vec<u8>) {
    let mut p = vec![1u8]; // Num_Responses
    p.extend_from_slice(&HEADSET);
    p.push(0x01); // Page_Scan_Repetition_Mode R1
    p.push(0x00); // reserved
    p.extend_from_slice(&HEADSET_CLASS);
    p.extend_from_slice(&[0x00, 0x00]); // Clock_Offset
    p.push(-55i8 as u8);
    (0x22, p)
}

fn complete(opcode: u16, ret: &[u8]) -> (u8, Vec<u8>) {
    let [lo, hi] = opcode.to_le_bytes();
    let mut p = vec![1, lo, hi];
    p.extend_from_slice(ret);
    (0x0E, p)
}

/// One LE Advertising Report event: (event type, address type, address, data, RSSI) each.
fn reports(list: &[(u8, u8, [u8; 6], &[u8], i8)]) -> (u8, Vec<u8>) {
    let mut p = vec![0x02, list.len() as u8];
    for (kind, address_type, address, data, rssi) in list {
        p.extend_from_slice(&[*kind, *address_type]);
        p.extend_from_slice(address);
        p.push(data.len() as u8);
        p.extend_from_slice(data);
        p.push(*rssi as u8);
    }
    (0x3E, p)
}

fn answer(opcode: u16, params: &[u8], room: bool) -> Vec<(u8, Vec<u8>)> {
    match opcode {
        op::READ_LOCAL_VERSION_INFORMATION => vec![complete(opcode, &[0, 9, 0, 0, 9, 0x1D, 0, 0xBE, 0x02])],
        op::READ_BD_ADDR => {
            let mut ret = vec![0];
            ret.extend_from_slice(&OWN);
            vec![complete(opcode, &ret)]
        }
        op::READ_BUFFER_SIZE => vec![complete(opcode, &[0, 0xFD, 0x03, 0x40, 0x08, 0, 0x01, 0])],
        op::LE_READ_BUFFER_SIZE => vec![complete(opcode, &[0, 0xFB, 0, 0x10])],
        // A discovery through the owner asks for classic devices too: the inquiry is answered with
        // the room's headset, then completes.
        op::WRITE_INQUIRY_MODE => vec![complete(opcode, &[0])],
        op::INQUIRY if room => vec![status(opcode), inquiry_result_with_rssi(), (0x01, Vec::new())],
        op::INQUIRY => vec![status(opcode), (0x01, Vec::new())],
        op::LE_SET_SCAN_ENABLE if params.first() == Some(&1) && room => {
            let mut name = vec![NAME.len() as u8 + 1, 0x09];
            name.extend_from_slice(NAME);
            vec![
                complete(opcode, &[0]),
                reports(&[(0, 1, A, &name, -40), (3, 0, B, &[], -70)]),
                reports(&[(0, 1, A, &name, -47)]),
                // 127: RSSI not available.
                reports(&[(2, 1, C, &[2, 0x01, 0x06], 127)]),
            ]
        }
        _ => Vec::new(),
    }
}

fn room(opcode: u16, params: &[u8]) -> Vec<(u8, Vec<u8>)> {
    answer(opcode, params, true)
}

fn empty_room(opcode: u16, params: &[u8]) -> Vec<(u8, Vec<u8>)> {
    answer(opcode, params, false)
}

#[derive(Default)]
struct TestEnv {
    lines: Vec<String>,
}

impl Env<FakePort> for TestEnv {
    fn idle(&mut self, port: &mut FakePort) {
        let now = port.now_us();
        let next = port.next_event().map_or(now + 1000, |t| t.min(now + 1000));
        port.advance_to_us(next.max(now + 1));
    }
    fn line(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }
}

/// qca-bt start-up against the fake, as btcheck runs it, returning the link and the time of the
/// first UART byte.
fn started(script: fn(u16, &[u8]) -> Vec<(u8, Vec<u8>)>) -> (Link<FakePort>, u64) {
    let patch = fake::patch_file(300, 3, 0x000a, 0x0201, 0x0002);
    let mut nvm = fake::nvm_set();
    let mut s = Startup::new(FakePort::new(Knobs { hci: Some(script), ..Knobs::default() }), Config::default());
    fake::run(&mut s, &patch, &mut nvm).unwrap();
    let mut link = s.into_link();
    let begin = link.port().sent.first().map_or(0, |&(at, _, _)| at);
    (link, begin)
}

fn shutdown(link: Link<FakePort>) -> (ShutdownReport, FakePort) {
    let mut sd = Shutdown::new(link, true, 1_000);
    let report = loop {
        match sd.step().unwrap() {
            Step::Busy => {}
            Step::Wait(t) => fake::wait_until(sd.port(), t),
            Step::Done => break sd.report().unwrap(),
            Step::NeedFiles(_) => unreachable!(),
        }
    };
    (report, sd.into_port())
}

/// Every way an address is commonly written, both byte orders, and the name.
fn private_strings() -> Vec<String> {
    let mut out = vec![std::str::from_utf8(NAME).unwrap().to_string()];
    for address in [A, B, C, OWN] {
        let mut reversed = address;
        reversed.reverse();
        for bytes in [address, reversed] {
            for upper in [false, true] {
                let hex: Vec<String> = bytes
                    .iter()
                    .map(|b| if upper { std::format!("{b:02X}") } else { std::format!("{b:02x}") })
                    .collect();
                out.push(hex.concat());
                out.push(hex.join(":"));
                out.push(hex.join("-"));
                out.push(hex.join(" "));
            }
            out.push(std::format!("{bytes:?}"));
        }
    }
    out
}

fn assert_private(lines: &[String]) {
    let text = lines.join("\n");
    for s in private_strings() {
        assert!(!text.contains(&s), "output holds {s:?}:\n{text}");
    }
}

#[test]
fn start_up_passive_scan_counts_power_off_and_shutdown() {
    let (mut link, begin) = started(room);
    let mut env = TestEnv::default();
    let mut draws = 0;
    let out = run(
        &mut link,
        |b: &mut [u8]| {
            draws += 1;
            b.fill(0x5A);
            true
        },
        &mut env,
        begin,
    );
    assert_eq!(out.failed, None, "{:#?}", env.lines);
    assert!(out.ready && out.powered_off);
    assert_eq!(draws, 1);
    let s = out.summary.unwrap();
    assert_eq!((s.reports, s.devices, s.classic, s.no_rssi, s.capped), (4, 3, 0, 1, false));
    // Per report: -40, -70, -47; C's has none. The median, -47, is in the bin from -50 to -46.
    assert_eq!((s.rssi.count(), s.rssi.min, s.rssi.median(), s.rssi.max), (3, Some(-70), Some(-50), Some(-40)));
    assert!((5000..5100).contains(&s.elapsed_ms), "{}", s.elapsed_ms);
    assert_eq!((out.link.refused, out.link.queue_full, out.link.error.as_deref()), (0, 0, None));
    assert!(out.link.random_address_sent && !out.link.random_failed);

    let lines: Vec<&str> = env.lines.iter().map(String::as_str).collect();
    assert_eq!(lines[0], "HCI 9 rev 0000, LMP 9 sub 02be, manufacturer 001d");
    assert_eq!(lines[1], "LE ACL 251 bytes x 16");
    assert!(lines[2].starts_with("HCI ready ") && lines[2].ends_with(" ms after the first UART byte"));
    assert_eq!(
        lines[3],
        std::format!(
            "scan {} ms, passive: 4 advertising reports, 3 devices, RSSI per report min/median/max -70/-50/-40 dBm (median to 5 dB), 1 without RSSI",
            s.elapsed_ms
        )
    );
    assert_eq!(lines[4], "power off: controller reset, idle");
    assert_eq!(lines.len(), 5);
    assert_private(&env.lines);

    let (report, port) = shutdown(link);
    assert_eq!(report, ShutdownReport { pre_shutdown_answered: true, pulse_sent: true });
    assert!(!port.chip.powered());
    assert_eq!(port.chip.log.last(), Some(&Record::Pulse { byte: 0xC0, baud: 2400, flow: false }));
    // What the controller heard after qca-bt's own reset: bt-host's start-up, the random
    // address, one passive scan, the power-off's reset and start-up, the pre-shutdown command.
    let commands: Vec<(u16, Vec<u8>)> = port.chip.commands().map(|(o, p, _)| (o, p.to_vec())).collect();
    let from = commands.iter().position(|(o, _)| *o == op::RESET).unwrap() + 1;
    let start_up = [0x0C03, 0x1001, 0x1009, 0x1005, 0x2002, 0x0C01, 0x2001];
    let mut want: Vec<u16> = start_up.to_vec();
    want.extend([0x2005, 0x0C01, 0x200B, 0x200C, 0x200C]);
    want.extend(start_up);
    want.push(0xFC08);
    let heard: Vec<u16> = commands[from..].iter().map(|(o, _)| *o).collect();
    assert_eq!(heard, want);
    let scan = commands.iter().find(|(o, _)| *o == op::LE_SET_SCAN_PARAMETERS).unwrap();
    assert_eq!(scan.1[0], 0, "LE_Scan_Type passive");
    assert!(!port.chip.log.iter().any(|r| matches!(r, Record::Acl(_) | Record::DroppedAsleep(_))));
}

#[test]
fn no_report_fails_the_run_but_still_powers_off() {
    let (mut link, begin) = started(empty_room);
    let mut env = TestEnv::default();
    let out = run(
        &mut link,
        |b: &mut [u8]| {
            b.fill(0x33);
            true
        },
        &mut env,
        begin,
    );
    assert_eq!(out.failed, Some("no advertising report"));
    assert!(out.powered_off);
    let s = out.summary.unwrap();
    assert_eq!((s.reports, s.devices, s.rssi, s.no_rssi), (0, 0, RssiHistogram::default(), 0));
    assert!(env.lines[3].ends_with("passive: 0 advertising reports, 0 devices"), "{}", env.lines[3]);
    let (report, _) = shutdown(link);
    assert!(report.pulse_sent);
}

#[test]
fn no_entropy_no_scan() {
    let (mut link, begin) = started(room);
    let mut env = TestEnv::default();
    let out = run(&mut link, |_: &mut [u8]| false, &mut env, begin);
    assert_eq!(out.failed, Some("random address"));
    assert!(out.link.random_failed && !out.link.random_address_sent);
    assert_eq!(out.summary, None);
    assert_eq!(env.lines.last().map(String::as_str), Some("no kernel entropy for the random address"));
    let (_, port) = shutdown(link);
    assert!(!port.chip.commands().any(|(o, _, _)| o == op::LE_SET_SCAN_ENABLE));
}

#[test]
fn only_receive_only_commands_reach_the_controller() {
    let (mut link, _) = started(room);
    let mut phone = PhoneLink::new(&mut link, |_: &mut [u8]| true);
    let command = |opcode: u16, params: &[u8]| {
        let mut p = opcode.to_le_bytes().to_vec();
        p.push(params.len() as u8);
        p.extend_from_slice(params);
        p
    };
    let scan = |kind: u8| command(op::LE_SET_SCAN_PARAMETERS, &[kind, 0x60, 0, 0x30, 0, 1, 0]);
    // Active scanning, an inquiry, a connection, advertising, ACL data, a bad length.
    assert!(!phone.send(HciType::Command, &scan(1)));
    assert!(!phone.send(HciType::Command, &command(op::INQUIRY, &[0x33, 0x8B, 0x9E, 4, 0])));
    assert!(!phone.send(HciType::Command, &command(op::LE_CREATE_CONNECTION, &[0; 25])));
    assert!(!phone.send(HciType::Command, &command(0x200A, &[1])));
    assert!(!phone.send(HciType::Acl, &[1, 0, 1, 0, 0]));
    assert!(!phone.send(HciType::Command, &[0x0C, 0x20, 2, 1]));
    assert_eq!((phone.counts.refused, phone.counts.first_refused), (6, Some(op::LE_SET_SCAN_PARAMETERS)));
    assert!(phone.send(HciType::Command, &scan(0)));
    let t = phone.port().now_us() / 1000;
    fake::pump(&mut link, t + 300);
    let heard: Vec<(u16, Vec<u8>)> = link.port().chip.commands().map(|(o, p, _)| (o, p.to_vec())).collect();
    assert_eq!(heard.last().map(|(o, p)| (*o, p[0])), Some((op::LE_SET_SCAN_PARAMETERS, 0)));
    assert!(!heard.iter().any(|(o, p)| [op::INQUIRY, op::LE_CREATE_CONNECTION, 0x200A].contains(o)
        || (*o == op::LE_SET_SCAN_PARAMETERS && p[0] != 0)));
    assert!(!link.port().chip.log.iter().any(|r| matches!(r, Record::Acl(_))));
}

#[test]
fn a_latched_link_error_surfaces_through_failed() {
    let (mut link, _) = started(room);
    let mut phone = PhoneLink::new(&mut link, |_: &mut [u8]| true);
    assert!(!phone.failed());
    // Queue full is not an error of the link: the host's timeout handles it.
    phone.counts.queue_full += 1;
    assert!(!phone.failed());
    phone.latch(LinkError::Frame(qca_bt::h4::FrameError::Length));
    phone.latch(LinkError::Frame(qca_bt::h4::FrameError::TooLong));
    assert!(phone.failed());
    assert_eq!(phone.counts.error.as_deref(), Some("Frame(Length)"));
    // Neither direction is used again.
    assert!(!phone.send(HciType::Command, &[0x03, 0x0C, 0]));
    assert_eq!(phone.recv(), None);

    // bluetooth-control then treats the host as broken: unavailable, one failure notice.
    let mut backend = HostBackend::new(phone, BackendKind::QualcommWcn3990, None).with_discovery(passive());
    let now = backend.link().now_ns();
    backend.poll(now);
    assert_eq!(backend.description().readiness, oscar_bluetooth_control::Readiness::Unavailable);
    assert_eq!(backend.power(), Power::Unknown);
    assert!(matches!(backend.notices().as_slice(), [Notice::Failed(_)]));
    backend.poll(now + 10_000 * MS);
    assert!(backend.notices().is_empty());
}

// Serve: the owner of stage 5 with a client of `bluetooth/control` driving it.

fn entropy(b: &mut [u8]) -> bool {
    b.fill(0x5A);
    true
}
type Entropy = fn(&mut [u8]) -> bool;

/// The owner's side of a served run: as TestEnv, with the number of connected clients.
#[derive(Default)]
struct ServeEnv {
    lines: Vec<String>,
    clients: usize,
}
impl Env<FakePort> for ServeEnv {
    fn idle(&mut self, port: &mut FakePort) {
        TestEnv::default().idle(port)
    }
    fn line(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }
    fn serve<B: Backend>(&mut self, _: &mut Controller<B>) -> usize {
        self.clients
    }
}

/// A client of the served owner. Each request goes through the protocol's codec and the server's
/// dispatch (`server::answer`, what `Server::poll` sends back on the broker's channel); between
/// requests the owner runs its loop, so the client's pauses are the owner's time.
struct Wire<'s, 'a> {
    serve: &'s mut Serve<'a, FakePort, Entropy>,
    env: ServeEnv,
    id: u64,
    done: Option<Outcome>,
}
impl<'s, 'a> Wire<'s, 'a> {
    fn new(serve: &'s mut Serve<'a, FakePort, Entropy>) -> Self {
        Self { serve, env: ServeEnv { lines: Vec::new(), clients: 1 }, id: 0, done: None }
    }
    fn step(&mut self) {
        if self.done.is_none() {
            self.done = self.serve.step(&mut self.env);
        }
    }
    /// The client leaves; the owner runs until it is done.
    fn finish(mut self) -> (Outcome, Vec<String>) {
        self.env.clients = 0;
        while self.done.is_none() {
            self.step();
            if self.done.is_none() {
                self.env.idle(self.serve.port());
            }
        }
        (self.done.unwrap(), self.env.lines)
    }
}
impl counts::Session for Wire<'_, '_> {
    fn call(&mut self, request: Request) -> BtResult<Reply> {
        self.id += 1;
        let bytes = encode_request(&RequestPacket { request_id: self.id, request }).unwrap();
        let now = self.serve.port().now_us() * 1000;
        let reply = server::answer(self.serve.controller(), &bytes, 0, now).unwrap();
        let reply = decode_reply(&reply, 0).unwrap();
        assert_eq!((reply.request_id, reply.ordinal), (self.id, request.ordinal()));
        self.step();
        reply.result
    }
    fn now_ms(&mut self) -> u64 {
        self.serve.port().now_us() / 1000
    }
    fn pause(&mut self, ms: u64) {
        let until = self.serve.port().now_us() + ms * 1000;
        while self.serve.port().now_us() < until {
            self.step();
            self.env.idle(self.serve.port());
        }
    }
}

const START_UP: [u16; 7] = [0x0C03, 0x1001, 0x1009, 0x1005, 0x2002, 0x0C01, 0x2001];

/// Opcodes the controller heard after qca-bt's own HCI_Reset.
fn heard_after_startup(port: &FakePort) -> Vec<u16> {
    let commands: Vec<u16> = port.chip.commands().map(|(o, _, _)| o).collect();
    let from = commands.iter().position(|&o| o == op::RESET).unwrap() + 1;
    commands[from..].to_vec()
}

#[test]
fn a_client_drives_the_served_owner_receive_only_and_counts_only() {
    let (mut link, begin) = started(room);
    let mut serve = Serve::new(&mut link, entropy as Entropy, begin);
    let mut wire = Wire::new(&mut serve);
    let counts = counts::run(&mut wire).unwrap();
    assert_eq!(wire.done, None, "the owner waits for the client to leave");
    let (out, lines) = wire.finish();

    // The client's view: the phone's backend, discovery and power only, radio off at first.
    assert_eq!(counts.backend, BackendKind::QualcommWcn3990);
    assert_eq!((counts.operations, counts.transports), (operation::DISCOVER | operation::POWER, 1));
    assert_eq!(counts.power_before, Power::Off);
    assert_eq!((counts.le, counts.classic, counts.no_rssi), (3, 0, 1));
    assert_eq!(counts.refused, Some((Error::Denied, Error::Denied)));
    assert!((5000..5600).contains(&counts.scan_ms), "{}", counts.scan_ms);

    // The owner's view.
    assert_eq!(out.failed, None, "{lines:#?}");
    assert!(out.ready && out.powered_off);
    assert_eq!(out.denied, 2);
    let s = out.summary.unwrap();
    assert_eq!((s.reports, s.devices, s.classic, s.no_rssi), (4, 3, 0, 1));
    assert_eq!((out.link.refused, out.link.error.as_deref()), (0, None));
    assert!(out.link.random_address_sent);
    assert_eq!(lines[0], "HCI 9 rev 0000, LMP 9 sub 02be, manufacturer 001d");
    assert!(lines[3].starts_with("scan ") && lines[3].contains("passive: 4 advertising reports, 3 devices"));
    assert_eq!(&lines[4..], ["power off: controller reset, idle", "denied 2 pair and connect requests"]);

    // Nothing private in anything printed, on either side; every client line fits a console row.
    let client = counts.lines();
    assert!(client.iter().all(|l| l.len() <= 64), "{client:#?}");
    assert_private(&lines);
    assert_private(&client);

    // On the air: start-up with the radio off (no random address), the client's power on with
    // a random address, one passive scan, its power off, then the pre-shutdown command.
    let (report, port) = shutdown(link);
    assert!(report.pre_shutdown_answered && report.pulse_sent);
    let mut want: Vec<u16> = START_UP.to_vec();
    want.extend(START_UP);
    want.extend([0x2005, 0x0C01, 0x200B, 0x200C, 0x200C]);
    want.extend(START_UP);
    want.push(0xFC08);
    assert_eq!(heard_after_startup(&port), want);
    let scan = port.chip.commands().find(|(o, _, _)| *o == op::LE_SET_SCAN_PARAMETERS).unwrap();
    assert_eq!(scan.1[0], 0, "LE_Scan_Type passive");
    assert!(!port.chip.log.iter().any(|r| matches!(r, Record::Acl(_))));
}

#[test]
fn pairing_and_connections_are_refused_before_the_host() {
    let (mut link, begin) = started(room);
    let mut serve = Serve::new(&mut link, entropy as Entropy, begin);
    let mut wire = Wire::new(&mut serve);
    use counts::Session;
    wire.pause(100);
    assert!(matches!(wire.call(Request::SetPower(true)), Ok(Reply::Status(_))));
    wire.pause(100);
    let device = counts::MADE_UP;
    for request in [Request::Pair(device), Request::Confirm(true), Request::Connect(device), Request::Disconnect(device)] {
        assert_eq!(wire.call(request), Err(Error::Denied), "{request:?}");
    }
    assert!(matches!(wire.call(Request::SetPower(false)), Ok(Reply::Status(_))));
    wire.pause(100);
    let (out, lines) = wire.finish();
    // No discovery ran, so the session is not complete: the owner ends it at its bound.
    assert_eq!(out.failed, Some("client"), "{lines:#?}");
    assert_eq!(out.denied, 4);
    assert_eq!(out.link.refused, 0);
    let (_, port) = shutdown(link);
    let heard = heard_after_startup(&port);
    assert!(!heard.iter().any(|o| [op::LE_CREATE_CONNECTION, 0x0405, 0x0406].contains(o)), "{heard:x?}");
    assert!(!port.chip.log.iter().any(|r| matches!(r, Record::Acl(_))));
}

#[test]
fn active_scanning_is_refused_at_the_link() {
    // An active scan sends scan requests; nothing this owner runs may ask for one, whoever asks.
    let active = DiscoveryConfig { active: true, ..passive() };
    let (mut link, begin) = started(room);
    let backend = Phone::with_discovery(PhoneLink::new(&mut link, entropy as Entropy), active);
    let mut serve = Serve::with_backend(backend, begin);
    let mut wire = Wire::new(&mut serve);
    use counts::Session;
    wire.pause(100);
    assert!(matches!(wire.call(Request::SetPower(true)), Ok(Reply::Status(_))));
    wire.pause(100);
    let _ = wire.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }));
    wire.pause(100);
    let out = wire.done.take().expect("the refused command ends the run");
    assert_eq!(out.failed, Some("receive-only rule"));
    assert_eq!((out.link.refused, out.link.first_refused), (1, Some(op::LE_SET_SCAN_PARAMETERS)));
    let (report, port) = shutdown(link);
    assert!(report.pulse_sent);
    assert!(port.chip.commands().all(|(o, p, _)| o != op::LE_SET_SCAN_PARAMETERS || p[0] == 0));
}

#[test]
fn a_client_that_leaves_the_radio_on_is_powered_off_by_the_owner() {
    let (mut link, begin) = started(room);
    let mut serve = Serve::new(&mut link, entropy as Entropy, begin);
    let mut wire = Wire::new(&mut serve);
    use counts::Session;
    wire.pause(100);
    assert!(matches!(wire.call(Request::SetPower(true)), Ok(Reply::Status(_))));
    wire.pause(100);
    assert!(matches!(wire.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })), Ok(Reply::Discover(_))));
    let (out, lines) = wire.finish();
    assert_eq!(out.failed, Some("client"), "{lines:#?}");
    assert!(out.powered_off && out.summary.is_some());
    assert!(lines.iter().any(|l| l.ends_with("radio not powered off")), "{lines:#?}");
    assert_eq!(lines.last().map(String::as_str), Some("power off: controller reset, idle"));
    let (report, port) = shutdown(link);
    assert!(report.pre_shutdown_answered && report.pulse_sent);
    // The owner's power-off (a reset and start-up) after the scan, then the pre-shutdown command.
    let heard = heard_after_startup(&port);
    assert!(heard.ends_with(&[0x200C, 0x0C03, 0x1001, 0x1009, 0x1005, 0x2002, 0x0C01, 0x2001, 0xFC08]), "{heard:x?}");
    assert!(port.now_us() - begin < (SESSION_MS + POWER_OFF_MS) * 1000 + 500_000);
}

#[test]
fn acceptance_lines_fit_a_console_row_and_name_the_failure() {
    let (mut link, begin) = started(room);
    let out = run(&mut link, entropy, &mut TestEnv::default(), begin);
    let accept = Accept { failed: None, ready_ms: out.ready_ms, summary: out.summary, overrun: Some(0), framing: Some(4) };
    let lines = accept.lines();
    let ready = out.ready_ms.unwrap();
    assert_eq!(
        lines,
        [
            std::format!("BT-ACCEPT PASS ready={ready}ms reports=4 devices=3"),
            "BT-ACCEPT rssi=-70/-50/-40 overrun=0 framing=4".to_string()
        ]
    );
    // The longest a phone run gives, with btcheck's prefix.
    let summary = Summary { reports: 9999, devices: 256, ..out.summary.unwrap() };
    let mut rssi = summary.rssi;
    (rssi.min, rssi.max) = (Some(-127), Some(-100));
    let wide = Accept { ready_ms: Some(99_999), summary: Some(Summary { rssi, ..summary }), framing: Some(65_535), ..accept };
    assert!(wide.lines().iter().all(|l| l.len() + "btcheck: ".len() <= 64), "{:?}", wide.lines());
    assert!(accept.passed() && wide.passed());
    assert!(!Accept { overrun: Some(1), ..accept }.passed());
    assert_eq!(Accept { overrun: Some(1), ..accept }.lines(), ["BT-ACCEPT FAIL at overrun"]);
    assert_eq!(Accept { failed: Some("patch"), ..accept }.lines(), ["BT-ACCEPT FAIL at patch"]);
    assert_eq!(Accept { ready_ms: None, ..accept }.lines(), ["BT-ACCEPT FAIL at ready"]);
    assert_eq!(Accept { summary: None, ..accept }.lines(), ["BT-ACCEPT FAIL at scan"]);
    assert_eq!(Accept { framing: None, ..accept }.lines(), ["BT-ACCEPT FAIL at uart counters"]);
}
