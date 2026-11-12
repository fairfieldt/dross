//! Plan section 8 scenarios: the client against the scripted fake modem. Coordinates are synthetic.
mod common;
use common::*;
use qcom_loc::ids::{self, lock, msg, nmea_mask, session_status, status, sv_status, sv_system, tlv};
use qcom_loc::nmea::{self, Sentence};
use qcom_loc::session::{Cause, Step};
use wcn3990::qmi::Message;

const SETUP: [u16; 6] = [
    msg::GET_SERVICE_REVISION,
    msg::GET_ENGINE_LOCK,
    msg::GET_NMEA_TYPES,
    msg::SET_NMEA_TYPES,
    msg::REG_EVENTS,
    msg::START,
];

fn running(modem: FakeModem) -> Bench {
    let mut b = Bench::new(modem);
    b.begin();
    assert_eq!(b.client.step(), Step::Running, "{:#?}", b.log.lines);
    b
}

#[test]
fn flow_requests_in_plan_order_with_periodic_start() {
    let mut b = running(FakeModem::default());
    assert_eq!(b.modem.ids(), SETUP);
    assert!(b.log.has("Revision(7)"));
    assert!(b.log.has("Lock(1)"));
    assert_eq!(b.modem.nmea, nmea_mask::GGA | nmea_mask::SESSION);
    let start = Message::parse(&b.modem.requests[5].1).unwrap();
    assert_eq!(start.required(tlv::START_SESSION).unwrap(), [1]);
    assert_eq!(start.required(tlv::START_RECURRENCE).unwrap(), ids::recurrence::PERIODIC.to_le_bytes());
    assert_eq!(start.required(tlv::START_ACCURACY).unwrap(), ids::accuracy::HIGH.to_le_bytes());
    assert_eq!(start.required(tlv::START_INTERMEDIATE).unwrap(), ids::intermediate::ON.to_le_bytes());
    assert_eq!(start.required(tlv::START_INTERVAL).unwrap(), 1000u32.to_le_bytes());
    let reg = Message::parse(&b.modem.requests[4].1).unwrap();
    assert_eq!(reg.required(tlv::EVENT_MASK).unwrap(), 0x1F7u64.to_le_bytes());

    b.stop();
    assert_eq!(b.modem.ids().last(), Some(&msg::STOP));
    assert!(b.modem.del_client);
    assert_eq!(b.client.step(), Step::Closed);
    assert!(!b.modem.started);
    // Fix-session finished and engine off arrive after the Stop response; they are dropped, not errors.
    assert_eq!(b.client.counters().after_close, 2);
}

#[test]
fn nmea_types_already_set_are_left_alone() {
    let mut m = FakeModem::default();
    m.nmea = nmea_mask::SESSION | nmea_mask::VTG;
    let b = running(m);
    assert!(!b.modem.ids().contains(&msg::SET_NMEA_TYPES));
}

#[test]
fn engine_locked_is_cleared() {
    let mut m = FakeModem::default();
    m.lock = lock::ALL;
    let b = running(m);
    assert!(b.log.has("Lock(4)"));
    let set = b.modem.requests.iter().find(|r| r.0 == msg::SET_ENGINE_LOCK).unwrap();
    assert_eq!(Message::parse(&set.1).unwrap().required(tlv::LOCK_TYPE).unwrap(), lock::NONE.to_le_bytes());
    assert_eq!(b.modem.lock, lock::NONE);
}

#[test]
fn engine_lock_refused_twice_fails_after_one_retry() {
    let mut m = FakeModem::default();
    m.lock = lock::MI;
    m.set_lock_failures = 2;
    let mut b = Bench::new(m);
    b.begin();
    assert_eq!(b.client.step(), Step::Failed);
    let sets = b.modem.ids().iter().filter(|&&i| i == msg::SET_ENGINE_LOCK).count();
    assert_eq!(sets, 2);
    assert!(b.log.has("Retrying { step: SetLock, cause: Status(1) }"));
    assert!(b.log.has("Failed { step: SetLock, cause: Status(1) }"));
    assert!(b.modem.del_client);
    assert!(!b.modem.ids().contains(&msg::START));
}

#[test]
fn engine_lock_refused_once_recovers() {
    let mut m = FakeModem::default();
    m.lock = lock::ALL;
    m.set_lock_failures = 1;
    running(m);
}

#[test]
fn engine_locked_session_status_seven_stops_the_session() {
    let mut b = running(FakeModem::default());
    let p = b.modem.position(session_status::ENGINE_LOCKED, None);
    b.push(p);
    assert!(b.log.has("Failed { step: Running, cause: EngineLocked }"));
    assert_eq!(b.modem.ids().last(), Some(&msg::STOP));
    assert_eq!(b.client.step(), Step::Closed);
    assert!(b.modem.del_client);
}

#[test]
fn phone_offline_answer_fails_the_lock_step() {
    let mut m = FakeModem::default();
    m.offline = true;
    let mut b = Bench::new(m);
    b.begin();
    assert!(b.log.has("Retrying { step: GetLock, cause: Status(5) }"));
    assert!(b.log.has("Failed { step: GetLock, cause: Status(5) }"));
    assert_eq!(b.client.step(), Step::Failed);
    assert_eq!(status::PHONE_OFFLINE, 5);
}

#[test]
fn phone_offline_session_status_stops_the_session() {
    let mut b = running(FakeModem::default());
    let p = b.modem.position(session_status::PHONE_OFFLINE, None);
    b.push(p);
    assert!(b.log.has("Failed { step: Running, cause: PhoneOffline }"));
    assert_eq!(b.client.step(), Step::Closed);
}

#[test]
fn no_satellites_only_pqwp1() {
    let mut b = running(FakeModem::default());
    for _ in 0..5 {
        let s = b.modem.nmea(&with_checksum("PQWP1,0,0,0"));
        b.push(s);
        let sv = b.modem.satellites(&[]);
        b.push(sv);
        b.tick(1000);
    }
    assert_eq!(b.log.nmea.len(), 5);
    for line in &b.log.nmea {
        assert_eq!(nmea::parse(line).unwrap(), Sentence::Proprietary("PQWP1"));
    }
    assert!(b.log.satellites.iter().all(|s| s.is_empty()));
    assert!(b.log.positions.is_empty());
    assert_eq!(b.client.step(), Step::Running);
}

#[test]
fn searching_then_tracking_then_fix() {
    let mut b = running(FakeModem::default());
    assert!(b.log.lines.iter().any(|l| l.contains("Engine(1)")));
    assert!(b.log.lines.iter().any(|l| l.contains("FixSession { state: 1")));

    let searching =
        [sat(sv_system::GPS, 3, sv_status::SEARCH, 0.0), sat(sv_system::GLONASS, 70, sv_status::SEARCH, 0.0)];
    let sv = b.modem.satellites(&searching);
    b.push(sv);
    let p = b.modem.position(session_status::IN_PROGRESS, None);
    b.push(p);
    let tracking = [
        sat(sv_system::GPS, 3, sv_status::TRACK, 31.5),
        sat(sv_system::GPS, 7, sv_status::TRACK, 28.0),
        sat(sv_system::BDS, 205, sv_status::TRACK, 26.0),
        sat(sv_system::QZSS, 193, sv_status::TRACK, 24.0),
    ];
    let sv = b.modem.satellites(&tracking);
    b.push(sv);
    let p = b.modem.position(session_status::SUCCESS, Some((47.6, 8.5, 12.5)));
    b.push(p);
    let gga = b.modem.nmea(&with_checksum("GPGGA,120000.00,4736.0000,N,00830.0000,E,1,04,1.2,400.0,M,48.0,M,,"));
    b.push(gga);

    assert_eq!(b.log.satellites.len(), 2);
    assert!(b.log.satellites[0].iter().all(|s| s.status == sv_status::SEARCH && s.snr_dbhz == 0.0));
    assert!(b.log.satellites[1].iter().all(|s| s.status == sv_status::TRACK && s.snr_dbhz > 20.0));
    assert_eq!(b.log.satellites[1][2].system, 6);
    assert_eq!(b.log.positions[0].status, session_status::IN_PROGRESS);
    assert_eq!(b.log.positions[0].latitude, None);
    let fix = &b.log.positions[1];
    assert_eq!(
        (fix.status, fix.latitude, fix.longitude, fix.horizontal_uncertainty_m),
        (0, Some(47.6), Some(8.5), Some(12.5))
    );
    assert_eq!(fix.satellites_used.as_deref(), Some(&[1, 2, 3, 4][..]));
    match nmea::parse(&b.log.nmea[0]).unwrap() {
        Sentence::Gga(nmea::Talker::Gp, g) => {
            assert!((g.latitude.unwrap() - 47.6).abs() < 1e-9 && (g.longitude.unwrap() - 8.5).abs() < 1e-9);
            assert_eq!(g.satellites, Some(4));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn confirm_rx_is_counted_but_left_to_the_router() {
    let mut m = FakeModem::default();
    m.confirm_rx = true;
    let mut b = running(m);
    let sv = b.modem.satellites(&[sat(sv_system::GPS, 1, sv_status::TRACK, 30.0)]);
    b.push(sv);
    let n = b.modem.nmea(&with_checksum("PQWP1,0"));
    b.push(n);
    b.stop();
    assert!(b.modem.data_sent > 10);
    // Every packet up to DEL_CLIENT is seen; the two the modem sends after it reach a closed port.
    assert_eq!(b.client.counters().after_close, 2);
    assert_eq!(b.client.counters().confirm_rx_seen, b.modem.data_sent - 2);
    assert_eq!(b.modem.resumes, 0, "the session sent RESUME_TX");
    assert!(b.modem.ids().len() > SETUP.len(), "flow went on without the session acknowledging");
}

#[test]
fn router_reports_the_server_gone() {
    let mut m = FakeModem::default();
    m.silent = vec![msg::GET_NMEA_TYPES];
    let mut b = Bench::new(m);
    b.begin();
    assert!(b.client.busy());
    let out = b.client.note_server_gone(b.now).unwrap();
    assert!(out.transmit.is_empty());
    assert_eq!(out.reports, [qcom_loc::session::Report::Restarted]);
    assert_eq!(b.client.step(), Step::Restarted);
    assert!(!b.client.busy());
    assert!(b.client.note_server_gone(b.now).is_err());
}

#[test]
fn modem_restart_mid_session_del_server() {
    let mut b = running(FakeModem::default());
    let d = b.modem.del_server();
    b.push(d);
    assert!(b.log.has("Restarted"));
    assert_eq!(b.client.step(), Step::Restarted);
    let late = b.modem.position(session_status::SUCCESS, Some((47.6, 8.5, 10.0)));
    assert!(b.client.receive(&late, b.now).is_err());
    assert!(b.client.stop(b.now).is_err());
}

#[test]
fn modem_restart_during_setup_bye() {
    let mut m = FakeModem::default();
    m.silent = vec![msg::GET_NMEA_TYPES];
    let mut b = Bench::new(m);
    b.begin();
    assert!(b.client.busy());
    let bye = b.modem.bye();
    b.push(bye);
    assert_eq!(b.client.step(), Step::Restarted);
    assert!(!b.client.busy());
    b.tick(60_000);
    assert!(!b.log.lines.iter().any(|l| l.contains("Timeout")));
}

#[test]
fn unrelated_del_server_is_ignored() {
    let mut b = running(FakeModem::default());
    let mut body = Vec::new();
    for w in [5u32, 69, 1, 0, 0x30] {
        body.extend_from_slice(&w.to_le_bytes());
    }
    b.push(control(5, &body));
    assert_eq!(b.client.step(), Step::Running);
}

fn orbit_data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[test]
fn orbit_injection_with_a_rejected_part() {
    let mut m = FakeModem::default();
    m.reject_part = Some(2);
    let mut b = running(m);
    let req = b.modem.orbit_request(1000);
    b.push(req);
    assert!(b.log.lines.iter().any(|l| l.contains("max_part_size: 1000") && l.contains("example.org")));
    let out = b.client.inject_orbit(orbit_data(2500), Some(1000), Some(100_000), b.now).unwrap();
    b.absorb(out);
    assert_eq!(b.modem.parts, [(msg::INJECT_PREDICTED_ORBITS, 1, 1000), (msg::INJECT_PREDICTED_ORBITS, 2, 1000)]);
    assert!(b.log.has("OrbitRejected { id: 53, part: 2, cause: Status(1) }"));
    assert!(!b.client.busy());
    assert_eq!(b.client.step(), Step::Running);
}

#[test]
fn orbit_injection_all_parts_one_at_a_time() {
    let mut b = running(FakeModem::default());
    let out = b.client.inject_orbit(orbit_data(2500), None, None, b.now).unwrap();
    assert_eq!(out.transmit.len(), 1, "one part in flight");
    assert!(b.client.inject_time(1, 1, b.now).is_err(), "single flight");
    b.absorb(out);
    let p = msg::INJECT_PREDICTED_ORBITS;
    assert_eq!(b.modem.parts, [(p, 1, 1024), (p, 2, 1024), (p, 3, 452)]);
    assert!(b.log.has("OrbitDone { id: 53, parts: 3 }"));
    let first = Message::parse(&b.modem.requests[SETUP.len()].1).unwrap();
    assert_eq!(first.required(tlv::ORBIT_TOTAL_SIZE).unwrap(), 2500u32.to_le_bytes());
    assert_eq!(first.required(tlv::ORBIT_TOTAL_PARTS).unwrap(), 3u16.to_le_bytes());
    assert_eq!(first.required(tlv::ORBIT_FORMAT).unwrap(), 0u32.to_le_bytes());
}

#[test]
fn orbit_injection_falls_back_to_xtra_data() {
    let mut m = FakeModem::default();
    m.orbit_unsupported = true;
    let mut b = running(m);
    let out = b.client.inject_orbit(orbit_data(1500), Some(4096), None, b.now).unwrap();
    b.absorb(out);
    let (o, x) = (msg::INJECT_PREDICTED_ORBITS, msg::INJECT_XTRA_DATA);
    assert_eq!(b.modem.parts, [(o, 1, 1024), (x, 1, 1024), (x, 2, 476)]);
    assert!(b.log.has("OrbitFallback"));
    assert!(b.log.has("OrbitDone { id: 167, parts: 2 }"));
    let last = Message::parse(&b.modem.requests.last().unwrap().1).unwrap();
    assert_eq!(last.field(tlv::ORBIT_FORMAT).unwrap(), None);
}

#[test]
fn orbit_larger_than_the_modem_allows_is_refused() {
    let mut b = running(FakeModem::default());
    assert!(b.client.inject_orbit(orbit_data(5000), None, Some(4000), b.now).is_err());
    assert!(!b.client.busy());
}

#[test]
fn time_and_position_injection_are_two_stage() {
    let mut b = running(FakeModem::default());
    let out = b.client.inject_time(1_700_000_000_000, 180_000, b.now).unwrap();
    b.absorb(out);
    assert!(b.log.has("Injected { id: 56, result: Ok(()) }"));
    let p = qcom_loc::messages::InjectPosition {
        latitude: 47.6,
        longitude: 8.5,
        horizontal_uncertainty_m: 5000.0,
        confidence: 68,
        utc_ms: 1_700_000_000_000,
        source: ids::position_source::OTHER,
    };
    let out = b.client.inject_position(p, b.now).unwrap();
    b.absorb(out);
    assert!(b.log.has("Injected { id: 57, result: Ok(()) }"));
}

#[test]
fn assistance_is_never_sent_unless_asked() {
    let mut b = running(FakeModem::default());
    let req = b.modem.orbit_request(1024);
    b.push(req);
    let t = b.modem.indication(msg::TIME_REQUEST, &[]);
    b.push(t);
    let mut pr = Vec::new();
    for (tag, v) in [(1u8, 47.6f64.to_le_bytes().to_vec()), (2, 8.5f64.to_le_bytes().to_vec())] {
        pr.push((tag, v));
    }
    pr.push((3, 1000f32.to_le_bytes().to_vec()));
    pr.push((4, 1u64.to_le_bytes().to_vec()));
    let p = b.modem.indication(msg::POSITION_REQUEST, &pr);
    b.push(p);
    assert_eq!(b.modem.ids(), SETUP);
    assert!(b.log.lines.iter().any(|l| l.contains("TimeRequest")));
    assert!(b.log.lines.iter().any(|l| l.contains("PositionRequest")));
}

fn malformed(b: &mut Bench, qmi: &[u8]) {
    let wrapped = b.modem.wrap(qmi);
    b.push(wrapped);
}

#[test]
fn truncated_tlv_is_reported_not_fatal() {
    let mut b = running(FakeModem::default());
    // Position report whose second TLV claims 8 bytes but carries 2.
    let mut q = vec![4, 0, 0, 0x24, 0, 0, 0];
    q.extend_from_slice(&[0x01, 4, 0, 0, 0, 0, 0, 0x10, 8, 0, 1, 2]);
    let len = (q.len() - 7) as u16;
    q[5..7].copy_from_slice(&len.to_le_bytes());
    malformed(&mut b, &q);
    // A header that claims more body than it has.
    malformed(&mut b, &[4, 0, 0, 0x25, 0, 40, 0, 1, 1, 0, 0]);
    // A satellite list whose count says 3 but holds one record.
    let mut list = vec![3u8];
    list.extend_from_slice(&sat(1, 1, 3, 30.0).encode());
    let sv = b.modem.indication(msg::SV_INFO, &[(tlv::SV_ALTITUDE_ASSUMED, vec![0]), (tlv::SV_LIST, list)]);
    b.push(sv);
    assert_eq!(b.log.undecoded.len(), 3);
    assert_eq!((b.log.undecoded[0].id, b.log.undecoded[0].length), (Some(0x24), 19));
    assert_eq!(b.log.undecoded[1].id, Some(0x25));
    assert_eq!(b.log.undecoded[2].id, Some(0x25));
    assert_eq!(b.client.counters().undecoded, 3);
    let p = b.modem.position(session_status::SUCCESS, Some((47.6, 8.5, 9.0)));
    b.push(p);
    assert_eq!(b.log.positions.len(), 1);
    assert_eq!(b.client.step(), Step::Running);
}

#[test]
fn duplicated_tlv_is_reported_not_fatal() {
    let mut b = running(FakeModem::default());
    let mut q = vec![4, 0, 0, 0x2B, 0, 0, 0];
    q.extend_from_slice(&[0x01, 4, 0, 1, 0, 0, 0, 0x01, 4, 0, 2, 0, 0, 0]);
    let len = (q.len() - 7) as u16;
    q[5..7].copy_from_slice(&len.to_le_bytes());
    malformed(&mut b, &q);
    assert_eq!(b.log.undecoded.len(), 1);
    let u = b.log.undecoded[0];
    assert_eq!((u.id, u.length, u.error), (Some(0x2B), 21, qcom_loc::Error::Wire(wcn3990::Error::Duplicate)));
    assert_eq!(b.client.step(), Step::Running);
}

#[test]
fn unknown_tlvs_from_newer_firmware_are_skipped() {
    let mut m = FakeModem::default();
    m.extra_tlvs = true;
    m.lock = lock::ALL;
    let mut b = running(m);
    let p = b.modem.position(session_status::SUCCESS, Some((47.6, 8.5, 9.0)));
    b.push(p);
    let sv = b.modem.satellites(&[sat(sv_system::GALILEO, 301, sv_status::TRACK, 33.0)]);
    b.push(sv);
    assert_eq!(b.log.positions[0].latitude, Some(47.6));
    assert_eq!(b.log.satellites[0][0].id, 301);
    assert!(b.log.skipped >= 4);
    assert!(b.log.undecoded.is_empty());
    // A message ID this crate does not know is passed on with its ID, not rejected.
    let u = b.modem.indication(0x00FE, &[(0x01, vec![1, 2, 3])]);
    b.push(u);
    // Every TLV of an unknown message counts as skipped: 0x01 and the two the newer firmware added.
    assert_eq!(b.log.unknown, [(0x00FE, 3)]);
}

#[test]
fn answer_wait_is_ten_seconds_then_one_retry() {
    let mut m = FakeModem::default();
    m.no_answer = vec![msg::GET_ENGINE_LOCK];
    let mut b = Bench::new(m);
    b.begin();
    assert_eq!(b.client.step(), Step::GetLock);
    b.tick(9_999);
    assert!(b.client.busy());
    b.tick(1);
    assert!(b.log.has("Retrying { step: GetLock, cause: Timeout }"));
    b.tick(10_000);
    assert!(b.log.has("Failed { step: GetLock, cause: Timeout }"));
    assert_eq!(b.client.step(), Step::Failed);
}

#[test]
fn late_answer_after_timeout_is_stale() {
    let mut m = FakeModem::default();
    m.no_answer = vec![msg::GET_SERVICE_REVISION];
    let mut b = Bench::new(m);
    b.begin();
    b.tick(10_000);
    assert!(b.log.has("Skipped { step: Revision, cause: Timeout }"));
    assert_eq!(b.client.step(), Step::Running);
    let late = b.modem.indication(msg::GET_SERVICE_REVISION, &[(1, vec![0; 4]), (2, vec![7, 0, 0, 0])]);
    b.push(late);
    assert_eq!(b.client.counters().stale, 1);
    assert_eq!(b.client.step(), Step::Running);
}

#[test]
fn start_failure_is_retried_once() {
    let mut m = FakeModem::default();
    m.start_failures = 1;
    let b = running(m);
    assert!(b.log.has("Retrying { step: Start, cause: Remote { result: 1, error: 58 } }"));
    let mut m = FakeModem::default();
    m.start_failures = 2;
    let mut b = Bench::new(m);
    b.begin();
    assert!(b.log.has("Failed { step: Start, cause: Remote { result: 1, error: 58 } }"));
    assert!(b.modem.del_client);
}

#[test]
fn packets_from_elsewhere_are_refused() {
    let mut b = running(FakeModem::default());
    let stranger = wcn3990::qrtr::Packet {
        kind: 1,
        source: wcn3990::qrtr::Address { node: 0, port: 0x99 },
        destination: LOCAL,
        confirm_rx: false,
        body: &[4, 0, 0, 0x2B, 0, 7, 0, 1, 4, 0, 1, 0, 0, 0],
    }
    .encode()
    .unwrap();
    assert_eq!(b.client.receive(&stranger, b.now).unwrap_err(), qcom_loc::Error::Correlation);
}

#[test]
fn client_refuses_other_services() {
    let mut s = SERVER;
    s.service = 0x45;
    assert!(qcom_loc::session::Client::new(LOCAL, s, Default::default()).is_err());
    let mut s = SERVER;
    s.instance = 1;
    assert!(qcom_loc::session::Client::new(LOCAL, s, Default::default()).is_err());
    let _ = Cause::Timeout;
}
