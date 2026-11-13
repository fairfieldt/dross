//! The owner against qca-bt's fake WCN3990 (start-up, in-band sleep, shutdown) with a scripted
//! controller behind it for the standard HCI commands and a room of three advertisers.
extern crate std;

use super::*;
use alloc::{string::ToString, vec};
use bt_host::hci::op;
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
