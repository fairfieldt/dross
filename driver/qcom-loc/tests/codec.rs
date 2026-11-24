//! Codec, NMEA and orbit-part unit tests. Coordinates are synthetic.
use qcom_loc::Error;
use qcom_loc::ids::{msg, sv_status, sv_system};
use qcom_loc::messages::{self, Event, Satellite, Value};
use qcom_loc::nmea::{self, Sentence, Talker};
use qcom_loc::orbit::Parts;
use wcn3990::qmi::{Builder, Kind};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn start_request_bytes() {
    let b = messages::start(
        5,
        messages::Start { session: 1, recurrence: 1, accuracy: 3, intermediate: 1, interval_ms: 1000 },
    )
    .unwrap();
    let expected = ["00", "0500", "2200", "2000", "01010001", "10040001000000", "11040003000000", "12040001000000"];
    assert_eq!(hex(&b), expected.concat() + "130400e8030000");
}

#[test]
fn small_requests_bytes() {
    assert_eq!(hex(&messages::register_events(1, 0x1F7).unwrap()), "00010021000b00010800f701000000000000");
    assert_eq!(hex(&messages::stop(2, 1).unwrap()), "0002002300040001010001");
    assert_eq!(hex(&messages::empty(3, msg::GET_ENGINE_LOCK).unwrap()), "0003003b000000");
    assert_eq!(hex(&messages::set_engine_lock(4, 1).unwrap()), "0004003a00070001040001000000");
    assert_eq!(
        hex(&messages::inject_utc_time(6, 0x0102030405060708, 180_000).unwrap()),
        "00060038001200010800080706050403020102040020bf0200"
    );
    assert!(messages::empty(1, msg::START).is_err());
}

#[test]
fn inject_position_range_checked() {
    let ok = messages::InjectPosition {
        latitude: 47.6,
        longitude: 8.5,
        horizontal_uncertainty_m: 100.0,
        confidence: 68,
        utc_ms: 0,
        source: 6,
    };
    assert!(messages::inject_position(1, ok).is_ok());
    assert_eq!(messages::inject_position(1, messages::InjectPosition { latitude: 91.0, ..ok }), Err(Error::Range));
    assert_eq!(
        messages::inject_position(1, messages::InjectPosition { horizontal_uncertainty_m: f32::NAN, ..ok }),
        Err(Error::Range)
    );
}

#[test]
fn satellite_record_is_28_packed_bytes() {
    let s = Satellite {
        valid: 0xff,
        system: sv_system::BDS,
        id: 0x00ca,
        health: 1,
        status: sv_status::TRACK,
        info: 0x03,
        elevation_deg: 12.5,
        azimuth_deg: 270.0,
        snr_dbhz: 41.0,
    };
    let b = s.encode();
    assert_eq!(&b[..16], &[0xff, 0, 0, 0, 6, 0, 0, 0, 0xca, 0, 1, 3, 0, 0, 0, 3]);
    assert_eq!(Satellite::parse(&b).unwrap(), s);
    assert_eq!(Satellite::parse(&b[..20]), Err(Error::Length));
}

fn indication(id: u16, fields: &[(u8, &[u8])]) -> Vec<u8> {
    let mut b = Builder::new(Kind::Indication, 0, id);
    for (t, v) in fields {
        b.field(*t, v).unwrap();
    }
    b.finish()
}

#[test]
fn answers_decode_status_and_value() {
    let q = indication(msg::GET_ENGINE_LOCK, &[(1, &[0, 0, 0, 0]), (0x10, &[4, 0, 0, 0])]);
    let d = messages::decode(&q).unwrap();
    assert_eq!(d.event, Event::Answer { status: Some(0), value: Value::Lock(4) });
    let q = indication(msg::GET_REGISTERED_EVENTS, &[(1, &[0; 4]), (0x10, &0x1F7u64.to_le_bytes())]);
    assert_eq!(messages::decode(&q).unwrap().event, Event::Answer { status: Some(0), value: Value::Events(0x1F7) });
    let mut v = 1_700_000_000_000u64.to_le_bytes().to_vec();
    v.extend_from_slice(&168u16.to_le_bytes());
    let q = indication(msg::GET_PREDICTED_ORBITS_VALIDITY, &[(1, &[0; 4]), (0x10, &v)]);
    assert_eq!(
        messages::decode(&q).unwrap().event,
        Event::Answer { status: Some(0), value: Value::Validity { start_utc_ms: 1_700_000_000_000, hours: 168 } }
    );
}

#[test]
fn position_needs_both_coordinate_fields() {
    let coordinate = 0.0f64.to_le_bytes();
    for (latitude, longitude) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut fields: Vec<(u8, &[u8])> = vec![(1, &[0; 4]), (2, &[1])];
        if latitude {
            fields.push((0x10, &coordinate));
        }
        if longitude {
            fields.push((0x11, &coordinate));
        }
        let wire = indication(msg::POSITION_REPORT, &fields);
        let Event::Position(report) = messages::decode(&wire).unwrap().event else { panic!() };
        assert_eq!(report.has_coordinates(), latitude && longitude);
    }
}

#[test]
fn optional_tlv_of_wrong_size_is_skipped_mandatory_is_not() {
    let q = indication(msg::POSITION_REPORT, &[(1, &[0; 4]), (2, &[1]), (0x10, &[1, 2, 3])]);
    let d = messages::decode(&q).unwrap();
    assert_eq!(d.skipped, 1);
    let Event::Position(p) = d.event else { panic!() };
    assert_eq!(p.latitude, None);
    let q = indication(msg::POSITION_REPORT, &[(1, &[0; 3]), (2, &[1])]);
    let u = messages::decode(&q).unwrap_err();
    assert_eq!((u.id, u.length, u.error), (Some(0x24), q.len(), Error::Length));
    let q = indication(msg::ENGINE_STATE, &[]);
    assert_eq!(messages::decode(&q).unwrap_err().error, Error::Wire(wcn3990::Error::Missing));
    assert_eq!(messages::decode(&[4, 0]).unwrap_err().id, None);
}

#[test]
fn server_lists_are_bounded() {
    let mut sizes = 100u32.to_le_bytes().to_vec();
    sizes.extend_from_slice(&512u32.to_le_bytes());
    let q = indication(msg::ORBIT_REQUEST, &[(1, &sizes), (0x10, &[2, 1, b'a', 2, b'b', b'c'])]);
    let Event::OrbitRequest(r) = messages::decode(&q).unwrap().event else { panic!() };
    assert_eq!((r.max_file_size, r.max_part_size), (100, 512));
    assert_eq!(r.servers.urls, ["a", "bc"]);
    // Four servers is above the IDL's three; the list is dropped, the request still decodes.
    let q = indication(msg::ORBIT_REQUEST, &[(1, &sizes), (0x10, &[4, 0, 0, 0, 0])]);
    let d = messages::decode(&q).unwrap();
    assert_eq!(d.skipped, 1);
}

#[test]
fn nmea_checksum_and_talkers() {
    for t in ["GP", "GL", "GA", "GB", "GN", "PQ"] {
        let s = format!("{t}GSA,A,3,01,02,03,,,,,,,,,,1.8,1.0,1.5");
        let sum = s.bytes().fold(0, |a, b| a ^ b);
        let line = format!("${s}*{sum:02X}\r\n");
        let Sentence::Gsa(talker, g) = nmea::parse(&line).unwrap() else { panic!("{t}") };
        assert_eq!(format!("{talker:?}").to_uppercase(), t);
        assert_eq!((g.fix, g.used_count, &g.used[..3], g.hdop), (3, 3, &[1, 2, 3][..], Some(1.0)));
    }
    assert_eq!(nmea::parse("$GPGGA,,,,,,0,,,,,,,,*00"), Err(Error::Checksum));
    assert_eq!(nmea::parse("$GPGGA,,,,,,0,,,,,,,,"), Err(Error::Checksum));
    assert_eq!(nmea::parse("GPGGA*00"), Err(Error::Malformed));
    assert_eq!(nmea::parse("$GPGGA,,,,,,0,,,,,,,,*6G"), Err(Error::Checksum));
}

fn line(p: &str) -> String {
    format!("${p}*{:02X}", p.bytes().fold(0u8, |a, b| a ^ b))
}

#[test]
fn nmea_gga_rmc_gsv() {
    let g = line("GNGGA,235959.50,4736.0000,S,00830.0000,W,1,08,0.9,401.5,M,47.0,M,,");
    let Sentence::Gga(Talker::Gn, g) = nmea::parse(&g).unwrap() else { panic!() };
    assert_eq!(g.time.unwrap(), nmea::Time { hour: 23, minute: 59, second: 59, millisecond: 500 });
    assert!((g.latitude.unwrap() + 47.6).abs() < 1e-9);
    assert!((g.longitude.unwrap() + 8.5).abs() < 1e-9);
    assert_eq!((g.quality, g.satellites, g.altitude_m), (1, Some(8), Some(401.5)));

    let empty = line("GPGGA,,,,,,0,,,,,,,,");
    let Sentence::Gga(_, g) = nmea::parse(&empty).unwrap() else { panic!() };
    assert_eq!((g.time, g.latitude, g.quality), (None, None, 0));

    let r = line("GPRMC,120000.00,A,4736.0000,N,00830.0000,E,0.5,180.0,121126,,,A");
    let Sentence::Rmc(Talker::Gp, r) = nmea::parse(&r).unwrap() else { panic!() };
    assert!(r.valid);
    assert_eq!((r.date, r.speed_knots, r.course_deg), (Some((12, 11, 26)), Some(0.5), Some(180.0)));
    let v = line("GPRMC,,V,,,,,,,,,,N");
    let Sentence::Rmc(_, r) = nmea::parse(&v).unwrap() else { panic!() };
    assert!(!r.valid && r.latitude.is_none());

    let s = line("GLGSV,3,2,10,70,45,090,31,71,10,,,72,,,25,73,05,270,");
    let Sentence::Gsv(Talker::Gl, s) = nmea::parse(&s).unwrap() else { panic!() };
    assert_eq!((s.messages, s.index, s.in_view, s.count), (3, 2, 10, 4));
    assert_eq!(
        s.satellites[0],
        nmea::GsvSatellite { prn: 70, elevation_deg: Some(45), azimuth_deg: Some(90), snr_dbhz: Some(31) }
    );
    assert_eq!(s.satellites[1].azimuth_deg, None);
    assert_eq!(s.satellites[3].snr_dbhz, None);
    let s = line("GAGSV,1,1,01,301,60,120,40,7");
    let Sentence::Gsv(Talker::Ga, s) = nmea::parse(&s).unwrap() else { panic!() };
    assert_eq!((s.count, s.signal), (1, Some(7)));
    let s = line("GBGSV,1,1,00");
    let Sentence::Gsv(Talker::Gb, s) = nmea::parse(&s).unwrap() else { panic!() };
    assert_eq!(s.count, 0);
}

#[test]
fn nmea_rejects_bad_fields_without_panicking() {
    for p in [
        "GPGGA,99xx00,4736.0000,N,00830.0000,E,1,08,0.9,401.5,M,47.0,M,,",
        "GPGGA,120000,4736.0000,X,00830.0000,E,1,08,0.9,401.5,M,47.0,M,,",
        "GPGGA,120000,9136.0000,N,00830.0000,E,1,08,0.9,401.5,M,47.0,M,,",
        "GPGGA,120000,4760.0000,N,00830.0000,E,1,08,0.9,401.5,M,47.0,M,,",
        "GPGGA,250000,4736.0000,N,00830.0000,E,1,08,0.9,401.5,M,47.0,M,,",
        "GPGSV,1,2,04,01,02,003,04",
        "GPGSV,1,1,04,01,02,003",
        "GPGSV,1,1,04,01,02,003,04,05,06,007,08,09,10,011,12,13,14,015,16,17,18,019,20",
        "GPRMC,120000,Q,,,,,,,,,,",
        "GPGSA,A,3,xx,,,,,,,,,,,,1,1,1",
    ] {
        assert!(nmea::parse(&line(p)).is_err(), "{p}");
    }
    assert!(nmea::parse(&format!("${}*00", "A".repeat(300))).is_err());
    assert!(nmea::parse("$").is_err());
    assert!(nmea::parse("$*").is_err());
    assert!(nmea::parse("").is_err());
    assert_eq!(nmea::parse(&line("GPVTG,,T,,M,0.0,N,0.0,K,N")).unwrap(), Sentence::Other("GPVTG"));
    assert_eq!(nmea::parse(&line("PQWP1,0,0")).unwrap(), Sentence::Proprietary("PQWP1"));
    let both = format!("{}\r\n{}\r\n", line("PQWP1,0"), line("GPGGA,,,,,,0,,,,,,,,"));
    assert_eq!(nmea::lines(&both).count(), 2);
}

#[test]
fn orbit_parts_number_from_one_and_respect_part_size() {
    let data: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
    let p = Parts::new(&data, Some(1000), None).unwrap();
    assert_eq!((p.total(), p.part_size()), (3, 1000));
    assert!(p.get(0).is_none() && p.get(4).is_none());
    let mut joined = Vec::new();
    for n in 1..=3 {
        let part = p.get(n).unwrap();
        assert_eq!((part.number, part.total, part.total_size), (n, 3, 3000));
        joined.extend_from_slice(part.bytes);
    }
    assert_eq!(joined, data);
    assert_eq!(Parts::new(&data, None, None).unwrap().part_size(), 1024);
    assert_eq!(Parts::new(&data, Some(0), None).unwrap().part_size(), 1024);
    assert_eq!(Parts::new(&data, Some(65536), None).unwrap().part_size(), 1024);
    assert_eq!(Parts::new(&data, Some(1), None).unwrap().total(), 3000);
    assert!(Parts::new(&vec![0; 70_000], Some(1), None).is_err(), "more than u16 parts");
    assert!(Parts::new(&[], None, None).is_err());
    assert!(Parts::new(&data, None, Some(2999)).is_err());
    let one = Parts::new(&data[..1024], None, None).unwrap();
    assert_eq!(one.total(), 1);
    let q = messages::inject_orbit_part(9, msg::INJECT_XTRA_DATA, &one.get(1).unwrap()).unwrap();
    assert_eq!(q.len(), 7 + 7 + 5 + 5 + 3 + 2 + 1024);
}
