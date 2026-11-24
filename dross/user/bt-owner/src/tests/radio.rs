//! The long-lived owner (`radio`) against qca-bt's fake WCN3990 and the scripted room: power cycles
//! with the whole start-up and shutdown each time, repeated on and off, power off during a start-up
//! and during a scan, the refusals, the session's end, a controller that does not start, and
//! nothing private in any line. Clients go through the protocol's codec and the server's dispatch.
use super::*;
use crate::radio::{CLOSE_MS, Files, Platform, Radio, Service, Verdict};
use oscar_bluetooth_control::{DiscoveryPage, Readiness, Status};
use qca_bt::vendor::{POWER_OFF_PULSE, POWER_ON_PULSE, QCA_PRE_SHUTDOWN_CMD};

/// The owner's platform here: the fake UART until the owner takes it (or refuses it, `refuse`),
/// lines kept, the fake clock moved while idle.
struct Bench {
    port: Option<FakePort>,
    refuse: bool,
    acquired: u32,
    lines: Vec<String>,
    starts: u32,
    failures: u32,
    periods: u32,
    offs: u32,
}

impl Platform<FakePort> for Bench {
    fn acquire(&mut self) -> Option<FakePort> {
        if self.refuse {
            self.lines.push("refused".to_string());
            return None;
        }
        self.acquired += 1;
        self.port.take()
    }
    fn now_us(&mut self, port: Option<&mut FakePort>) -> u64 {
        port.or(self.port.as_mut()).expect("a port somewhere").now_us()
    }
    fn line(&mut self, text: &str) {
        self.lines.push(text.to_string());
    }
    fn starting(&mut self, _: &mut FakePort) {
        self.starts += 1;
    }
    fn failed(&mut self, _: &mut FakePort) {
        self.failures += 1;
    }
    fn on_period(&mut self, _: &mut FakePort, _: bool) -> bool {
        self.periods += 1;
        true
    }
    fn off(&mut self, port: &mut FakePort) {
        // The power-off byte has reached the controller.
        assert!(!port.chip.powered());
        self.offs += 1;
    }
    fn idle(&mut self, port: Option<&mut FakePort>, busy: bool) {
        let port = port.or(self.port.as_mut()).expect("a port somewhere");
        let now = port.now_us();
        let step = if busy { 1000 } else { 10_000 };
        let next = port.next_event().map_or(now + step, |t| t.min(now + step));
        port.advance_to_us(next.max(now + 1));
    }
}

/// A session of the owner and its clients, one request at a time.
struct Owner {
    service: Service<FakePort, Entropy>,
    bench: Bench,
    id: u64,
    done: bool,
}

fn room_knobs() -> Knobs {
    Knobs { hci: Some(room), ..Knobs::default() }
}

fn owner_with(knobs: Knobs, end_ms: u64, discovery: Option<DiscoveryConfig>) -> Owner {
    let patch: &'static [u8] = fake::patch_file(300, 3, 0x000a, 0x0201, 0x0002).leak();
    let nvm: &'static [u8] = fake::nvm_set().leak();
    let mut radio = Radio::new(Files { patch, nvm }, entropy as Entropy);
    if let Some(config) = discovery {
        radio = radio.with_discovery(config);
    }
    let bench = Bench {
        port: Some(FakePort::new(knobs)),
        refuse: false,
        acquired: 0,
        lines: Vec::new(),
        starts: 0,
        failures: 0,
        periods: 0,
        offs: 0,
    };
    Owner { service: Service::new(radio, end_ms * 1000), bench, id: 0, done: false }
}

fn owner(end_ms: u64) -> Owner {
    owner_with(room_knobs(), end_ms, None)
}

impl Owner {
    fn step(&mut self) {
        if !self.done {
            self.done = self.service.step(&mut self.bench);
        }
    }
    fn port(&mut self) -> &mut FakePort {
        self.service.radio().port().expect("the owner holds the port")
    }
    fn status(&mut self) -> Status {
        match self.call(Request::Status) {
            Ok(Reply::Status(s)) => s,
            other => panic!("{other:?}"),
        }
    }
    fn set_power(&mut self, on: bool) {
        assert!(matches!(self.call(Request::SetPower(on)), Ok(Reply::Status(_))));
    }
    /// Status until power is `want`; the time it took (ms).
    fn until(&mut self, want: Power, ms: u64) -> u64 {
        let since = self.now_ms();
        while self.status().power != want {
            assert!(self.now_ms() - since <= ms, "power not {want:?} in {ms} ms: {:#?}", self.bench.lines);
            self.pause(20);
        }
        self.now_ms() - since
    }
    fn discover(&mut self) -> DiscoveryPage {
        match self.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })) {
            Ok(Reply::Discover(page)) => page,
            other => panic!("{other:?}"),
        }
    }
    fn now_us(&mut self) -> u64 {
        let port = self.service.radio().port();
        self.bench.now_us(port)
    }
    /// Steps to the session's end; the verdict with the fake's UART counters (none counted), if
    /// the owner took the UART.
    fn finish(&mut self) -> (Verdict, Vec<String>) {
        while !self.done {
            self.step();
        }
        let counters = (self.bench.acquired > 0).then_some(0);
        (self.service.radio().verdict(counters, counters), self.bench.lines.clone())
    }
}

impl counts::Session for Owner {
    fn call(&mut self, request: Request) -> BtResult<Reply> {
        self.id += 1;
        let bytes = encode_request(&RequestPacket { request_id: self.id, request }).unwrap();
        let now = self.now_us() * 1000;
        let reply = server::answer(self.service.controller(), &bytes, 0, now).unwrap();
        let reply = decode_reply(&reply, 0).unwrap();
        assert_eq!((reply.request_id, reply.ordinal), (self.id, request.ordinal()));
        self.step();
        reply.result
    }
    fn now_ms(&mut self) -> u64 {
        self.now_us() / 1000
    }
    fn pause(&mut self, ms: u64) {
        let until = self.now_us() + ms * 1000;
        while !self.done && self.now_us() < until {
            self.step();
        }
    }
}

use counts::Session as _;

fn pulses(port: &FakePort) -> Vec<(u8, u32)> {
    port.chip
        .log
        .iter()
        .filter_map(|r| match r {
            Record::Pulse { byte, baud, .. } => Some((*byte, *baud)),
            _ => None,
        })
        .collect()
}
const OFF: (u8, u32) = (POWER_OFF_PULSE, 2400);
const ON: (u8, u32) = (POWER_ON_PULSE, 115_200);

/// Opcodes the controller heard, without the start-up's vendor commands (version, segments, baud).
fn heard(port: &FakePort) -> Vec<u16> {
    port.chip.commands().map(|(o, _, _)| o).filter(|&o| o != 0xFC00 && o != 0xFC48).collect()
}

fn count(lines: &[String], prefix: &str) -> usize {
    lines.iter().filter(|l| l.starts_with(prefix)).count()
}

#[test]
fn each_power_on_starts_the_controller_and_each_power_off_shuts_it_down() {
    let mut o = owner(25_000);
    // A new owner serves with Bluetooth off and touches nothing before the first power-on.
    o.pause(500);
    assert_eq!(o.status().power, Power::Off);
    assert_eq!((o.bench.acquired, o.bench.port.as_ref().map(|p| p.sent.len())), (0, Some(0)));
    let first = counts::run(&mut o).unwrap();
    assert_eq!(o.bench.acquired, 1);
    // Between two clients the controller is powered down and the UART quiet.
    let sent = o.port().sent.len();
    o.pause(3000);
    assert!(!o.port().chip.powered());
    assert_eq!(o.port().sent.len(), sent);
    assert_eq!(o.status().power, Power::Off);
    let second = counts::run(&mut o).unwrap();
    let (verdict, lines) = o.finish();

    for c in [&first, &second] {
        assert_eq!((c.backend, c.power_before), (BackendKind::QualcommWcn3990, Power::Off));
        assert_eq!((c.operations, c.transports), (operation::DISCOVER | operation::POWER, 1));
        assert_eq!((c.le, c.classic, c.no_rssi), (3, 0, 1));
        assert_eq!(c.refused, Some((Error::Denied, Error::Denied)));
        assert!(c.lines().iter().all(|l| l.len() <= 64), "{:#?}", c.lines());
        assert_private(&c.lines());
    }
    assert_eq!(verdict, Verdict { failed: None, on: 2, off: 2, scans: 2, overrun: Some(0), framing: Some(0) });
    assert_eq!(verdict.line(), "session PASS on=2 off=2 scans=2 framing=0");
    // The UART was taken once and held across both power cycles.
    assert_eq!((o.bench.acquired, o.bench.starts, o.bench.periods, o.bench.offs, o.bench.failures), (1, 2, 4, 2, 0));
    assert_eq!(count(&lines, "power on: HCI ready "), 2);
    assert_eq!(count(&lines, "power off: pre-shutdown answered, power-off byte sent"), 2);
    assert_eq!(count(&lines, "scan "), 2);
    assert!(lines[0].starts_with("version product "), "{lines:#?}");
    assert_eq!(lines.last().map(String::as_str), Some("session over: Bluetooth off"));
    assert_private(&lines);

    let port = o.port();
    // Each power-on: the power-off and power-on bytes before the download; each power-off: the
    // power-off byte after the pre-shutdown command.
    assert_eq!(pulses(port), [OFF, ON, OFF, OFF, ON, OFF]);
    assert!(!port.chip.powered());
    // After each of qca-bt's resets: bt-host's start-up, the random address, one passive scan,
    // the power-off's reset and start-up, the pre-shutdown command.
    let mut cycle = vec![op::RESET];
    cycle.extend(START_UP);
    cycle.extend([0x2005, 0x0C01, 0x200B, 0x200C, 0x200C]);
    cycle.extend(START_UP);
    cycle.push(QCA_PRE_SHUTDOWN_CMD);
    assert_eq!(heard(port), [cycle.clone(), cycle].concat());
    assert!(port.chip.commands().all(|(o, p, _)| o != op::LE_SET_SCAN_PARAMETERS || p[0] == 0));
    assert!(!port.chip.log.iter().any(|r| matches!(r, Record::Acl(_))));
}

#[test]
fn repeated_power_on_and_off() {
    let mut o = owner(60_000);
    o.pause(50);
    for _ in 0..5 {
        o.set_power(true);
        assert!(o.until(Power::On, counts::POWER_MS) < counts::POWER_MS);
        o.set_power(false);
        assert!(o.until(Power::Off, counts::POWER_MS) < 200);
        assert!(!o.port().chip.powered());
    }
    let (verdict, lines) = o.finish();
    assert_eq!(verdict.line(), "session PASS on=5 off=5 scans=0 framing=0");
    assert_eq!(o.service.radio().stats.ready, 5);
    assert_eq!(count(&lines, "power on: HCI ready "), 5);
    assert_eq!(count(&lines, "power off: pre-shutdown answered, power-off byte sent"), 5);
    // The controller's version and buffers once, at the first power-on.
    assert_eq!(count(&lines, "version product "), 1);
    assert_eq!(count(&lines, "HCI 9 rev"), 1);
    let port = o.port();
    assert_eq!(pulses(port).iter().filter(|&&p| p == ON).count(), 5);
    assert_eq!(heard(port).iter().filter(|&&o| o == QCA_PRE_SHUTDOWN_CMD).count(), 5);
    assert!(!heard(port).contains(&op::LE_SET_SCAN_ENABLE));
    assert_private(&lines);
}

#[test]
fn power_off_during_a_start_up_or_a_scan_still_powers_the_controller_down() {
    let mut o = owner(30_000);
    o.pause(50);
    // Off while the start-up runs: the power-off byte only, no host command.
    o.set_power(true);
    // After the power-on byte, in its 100 ms settle.
    o.pause(60);
    assert!(o.port().chip.powered());
    assert_eq!(o.status().power, Power::Unknown);
    o.set_power(false);
    assert!(o.until(Power::Off, counts::POWER_MS) < 100);
    assert!(!o.port().chip.powered());
    assert!(!o.port().chip.commands().any(|(o, _, _)| o == op::READ_LOCAL_VERSION_INFORMATION));
    assert_eq!(pulses(o.port()), [OFF, ON, OFF]);

    // Off while a scan runs: the host refuses its reset, so the pre-shutdown command and the
    // power-off byte end the scan. The device list goes with it.
    o.set_power(true);
    o.until(Power::On, counts::POWER_MS);
    assert_eq!(o.discover().state, DiscoveryState::Running);
    o.pause(1000);
    assert_eq!(o.status().discovery, DiscoveryState::Running);
    o.set_power(false);
    assert!(o.until(Power::Off, counts::POWER_MS) < 100);
    let status = o.status();
    assert_eq!(status.discovery, DiscoveryState::Idle);
    assert!(matches!(o.call(Request::Discover(DiscoverRequest { generation: status.generation, cursor: 0 })),
        Ok(Reply::Discover(page)) if page.entries.is_empty()));
    assert!(heard(o.port()).ends_with(&[0x200B, 0x200C, QCA_PRE_SHUTDOWN_CMD]), "{:x?}", heard(o.port()));
    assert!(!o.port().chip.powered());

    let (verdict, lines) = o.finish();
    assert_eq!(verdict.line(), "session PASS on=2 off=2 scans=0 framing=0");
    assert_eq!(count(&lines, "power on cancelled"), 1);
    assert_eq!(count(&lines, "power off: pre-shutdown skipped, power-off byte sent"), 1);
    assert_eq!(count(&lines, "power off: pre-shutdown answered, power-off byte sent"), 1);
}

#[test]
fn pairing_and_connections_are_refused_with_bluetooth_on_or_off() {
    let mut o = owner(20_000);
    o.pause(50);
    // Discovery needs the radio on.
    assert_eq!(o.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })), Err(Error::BadState));
    for on in [false, true] {
        if on {
            o.set_power(true);
            o.until(Power::On, counts::POWER_MS);
        }
        let device = counts::MADE_UP;
        for request in [Request::Pair(device), Request::Confirm(true), Request::Connect(device), Request::Disconnect(device)] {
            assert_eq!(o.call(request), Err(Error::Denied), "{request:?}");
        }
        assert_eq!(o.call(Request::Forget(device)), Err(Error::Unsupported));
        assert!(matches!(o.call(Request::ListDevices), Ok(Reply::Devices(d)) if d.is_empty()));
        assert!(matches!(o.call(Request::Pairing), Ok(Reply::Pairing(p)) if p == Pairing::IDLE));
    }
    assert_eq!(o.service.radio().stats.denied, 8);
    let (verdict, _) = o.finish();
    assert_eq!(verdict.line(), "session PASS on=1 off=1 scans=0 framing=0");
    let heard = heard(o.port());
    assert!(!heard.iter().any(|o| [op::LE_CREATE_CONNECTION, 0x0405, 0x0406, 0x200A].contains(o)), "{heard:x?}");
    assert!(!o.port().chip.log.iter().any(|r| matches!(r, Record::Acl(_))));
}

#[test]
fn an_active_scan_is_refused_at_the_link_and_bluetooth_goes_off() {
    // An active scan sends scan requests: refused under every configuration, and the run ends with
    // Bluetooth off.
    let active = DiscoveryConfig { active: true, ..passive() };
    let mut o = owner_with(room_knobs(), 20_000, Some(active));
    o.pause(50);
    o.set_power(true);
    o.until(Power::On, counts::POWER_MS);
    let _ = o.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 }));
    o.until(Power::Off, counts::POWER_MS);
    assert!(!o.port().chip.powered());
    let (verdict, lines) = o.finish();
    assert_eq!((verdict.failed, verdict.on, verdict.off), (Some("receive-only rule"), 1, 1));
    let refused = std::format!("refused 1 packets that are not receive-only, first opcode {:04x}", op::LE_SET_SCAN_PARAMETERS);
    assert!(lines.contains(&refused), "{lines:#?}");
    let port = o.port();
    assert!(port.chip.commands().all(|(o, p, _)| o != op::LE_SET_SCAN_PARAMETERS || p[0] == 0));
    assert_eq!(pulses(port).last(), Some(&OFF));
}

#[test]
fn the_user_s_discovery_offers_the_classic_headset_and_nothing_transmits_before_it() {
    // With the phone owner's discovery (a passive LE scan and an inquiry), a client's Discover is
    // answered with the room's classic headset and completes; nothing was transmitted before it.
    let mut o = owner_with(room_knobs(), 20_000, Some(user_discovery()));
    o.pause(50);
    o.set_power(true);
    o.until(Power::On, counts::POWER_MS);
    // Up, and nothing has gone out yet: no inquiry, no scan.
    assert!(!heard(o.port()).iter().any(|op| [op::INQUIRY, op::WRITE_INQUIRY_MODE, op::LE_SET_SCAN_ENABLE].contains(op)));
    // The LE scan and the inquiry run their lengths out, and the same generation is read again:
    // asking with generation 0 would start another discovery, as the protocol says it should.
    let started = o.discover();
    assert_eq!(started.state, DiscoveryState::Running);
    o.pause(12_000);
    let page = match o.call(Request::Discover(DiscoverRequest { generation: started.generation, cursor: 0 })) {
        Ok(Reply::Discover(page)) => page,
        other => panic!("{other:?}"),
    };
    assert_eq!(page.state, DiscoveryState::Complete, "{page:?}");
    let classic = page.entries.iter().filter(|d| d.id.transport == Transport::Classic).count();
    assert_eq!(classic, 1, "the room's headset: {page:?}");
    // The inquiry ran, and no scan request did.
    let port = o.port();
    assert!(heard(port).contains(&op::INQUIRY));
    assert!(port.chip.commands().all(|(o, p, _)| o != op::LE_SET_SCAN_PARAMETERS || p[0] == 0));
}

#[test]
fn the_session_end_powers_bluetooth_off_and_refuses_power_on() {
    let mut o = owner(5_000);
    o.pause(50);
    o.set_power(true);
    o.until(Power::On, counts::POWER_MS);
    // A client leaves Bluetooth on and scanning when the session ends.
    assert_eq!(o.discover().state, DiscoveryState::Running);
    let (verdict, lines) = o.finish();
    assert!(o.now_us() < (5_000 + CLOSE_MS) * 1000);
    // The scan was cut short by the power-off: no scan completed.
    assert_eq!(verdict.line(), "session PASS on=1 off=1 scans=0 framing=0");
    assert!(lines.ends_with(&["session over: Bluetooth off".to_string(),
        "power off: pre-shutdown answered, power-off byte sent".to_string()]), "{lines:#?}");
    assert_eq!(o.status().power, Power::Off);
    assert_eq!(o.call(Request::SetPower(true)), Err(Error::Unavailable));
    let port = o.port();
    assert!(!port.chip.powered());
    assert_eq!(pulses(port).last(), Some(&OFF));
    assert_eq!(heard(port).last(), Some(&QCA_PRE_SHUTDOWN_CMD));
}

#[test]
fn an_owner_asked_to_stop_powers_bluetooth_off_before_its_session_end() {
    // init asks btd to stop long before its session would end: Bluetooth goes off at once.
    let mut o = owner(600_000);
    o.pause(50);
    o.set_power(true);
    o.until(Power::On, counts::POWER_MS);
    let asked = o.now_us();
    o.service.end();
    let (verdict, lines) = o.finish();
    assert!(o.now_us() < asked + CLOSE_MS * 1000);
    assert_eq!(verdict.line(), "session PASS on=1 off=1 scans=0 framing=0");
    assert!(lines.ends_with(&["session over: Bluetooth off".to_string(),
        "power off: pre-shutdown answered, power-off byte sent".to_string()]), "{lines:#?}");
    let port = o.port();
    assert!(!port.chip.powered());
    assert_eq!(pulses(port).last(), Some(&OFF));
}

#[test]
fn a_controller_that_does_not_start_is_powered_off_and_tried_again() {
    let mut o = owner_with(Knobs { boots: false, ..room_knobs() }, 20_000, None);
    o.pause(50);
    for _ in 0..2 {
        o.set_power(true);
        // The version query's 3 s bound, then the power-off byte alone: Bluetooth is off.
        let ms = o.until(Power::Off, 4000);
        assert!((3000..3200).contains(&ms), "{ms}");
        assert_eq!(o.status().power, Power::Off);
    }
    let (verdict, lines) = o.finish();
    assert_eq!(verdict.line(), "session FAIL at version on=2 off=2 scans=0");
    assert_eq!(o.bench.failures, 2);
    assert_eq!(count(&lines, "start-up failed at version: Timeout(Version)"), 2);
    assert_eq!(count(&lines, "power off: pre-shutdown skipped, power-off byte sent"), 2);
    // Per start-up the power-off byte before the power-on byte and the shutdown's after it. (The
    // silent chip also takes the version query's 0xFC as a pulse.)
    let port = o.port();
    let pulses = pulses(port);
    assert_eq!(pulses.iter().filter(|&&p| p == OFF).count(), 4);
    assert_eq!((pulses.first(), pulses.last()), (Some(&OFF), Some(&OFF)));
    assert!(!heard(port).contains(&QCA_PRE_SHUTDOWN_CMD));
}

#[test]
fn a_session_without_bluetooth_touches_nothing_and_a_refused_acquisition_is_unavailable() {
    // Nobody turns Bluetooth on: the owner serves to the end and never takes the UART.
    let mut o = owner(3_000);
    assert!(matches!(o.call(Request::Describe), Ok(Reply::Describe(d)) if d.readiness == Readiness::Ready));
    let (verdict, lines) = o.finish();
    assert_eq!(verdict.line(), "session PASS on=0 off=0 scans=0 framing=0");
    assert_eq!(lines, ["session over: Bluetooth off"]);
    assert_eq!((o.bench.acquired, o.bench.port.as_ref().map(|p| p.sent.len())), (0, Some(0)));

    // The power profile or the UART cannot be had: Bluetooth stays off and the service says so.
    let mut o = owner(3_000);
    o.bench.refuse = true;
    o.set_power(true);
    o.pause(50);
    assert_eq!(o.status().power, Power::Off);
    let d = match o.call(Request::Describe) {
        Ok(Reply::Describe(d)) => d,
        other => panic!("{other:?}"),
    };
    assert_eq!((d.readiness, d.operations), (Readiness::Unavailable, 0));
    assert_eq!(o.call(Request::SetPower(true)), Err(Error::Unavailable));
    let (verdict, lines) = o.finish();
    assert_eq!(verdict.line(), "session FAIL at power on=0 off=0 scans=0");
    assert_eq!(lines, ["refused", "session over: Bluetooth off"]);
}

#[test]
fn the_verdict_fits_a_console_row_and_names_the_failure() {
    let pass = Verdict { failed: None, on: 999, off: 999, scans: 999, overrun: Some(0), framing: Some(9999) };
    let fail = Verdict { failed: Some("receive-only rule"), ..pass };
    for v in [pass, fail] {
        assert!("btd: ".len() + v.line().len() <= 64, "{}", v.line());
    }
    assert!(pass.passed() && !fail.passed());
    assert_eq!(Verdict { overrun: Some(1), ..pass }.line(), "session FAIL at overrun on=999 off=999 scans=999");
    assert_eq!(Verdict { framing: None, ..pass }.failure(), Some("uart counters"));
    assert_eq!(Verdict { off: 998, ..pass }.failure(), Some("power off"));
}
