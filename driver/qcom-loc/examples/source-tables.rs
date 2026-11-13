//! Prints our tables, our encoders' bytes for fixed samples, and our decoders' view of the vectors
//! in the file named by `LOC_VECTORS`, for `tools/check-source.py`. Coordinates are synthetic.
use qcom_loc::ids::{msg, nmea_mask};
use qcom_loc::messages::{self, Event, Value};
use qcom_loc::orbit::Parts;
use qcom_loc::source::*;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}
fn f32b(v: f32) -> String {
    format!("{:08x}", v.to_bits())
}
fn f64b(v: f64) -> String {
    format!("{:016x}", v.to_bits())
}
fn opt<T>(v: Option<T>, f: impl Fn(T) -> String) -> String {
    v.map(f).unwrap_or_else(|| "-".into())
}

fn main() {
    for (n, v) in QUALCOMM_MESSAGES {
        println!("QMSG {n} {v}");
    }
    for (s, f, v) in QUALCOMM_TLVS {
        println!("QTLV {s} {f} {v}");
    }
    for (s, tags) in QUALCOMM_SENT {
        let t: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
        println!("QSENT {s} {}", t.join(","));
    }
    for (n, v) in QUALCOMM_VALUES {
        println!("QVAL {n} {v}");
    }
    for (f, o, w) in SV_RECORD {
        println!("SVREC {f} {o} {w}");
    }
    for (k, n, v) in LIBQMI_MESSAGES {
        println!("LMSG {k}|{n}|{v}");
    }
    for (k, m, n, v) in LIBQMI_TLVS {
        println!("LTLV {k}|{m}|{n}|{v}");
    }
    for (n, v) in LIBQMI_VALUES {
        println!("LVAL {n} {v}");
    }
    for (q, l, v) in DISAGREEMENTS {
        println!("DIS {q} {l} {v}");
    }
    for m in LIBQMI_MISSING {
        println!("MISS {m}");
    }

    // Encoder vectors; the samples must match SAMPLES in check-source.py.
    let orbit: Vec<u8> = (0..2500u32).map(|i| (i * 7 % 256) as u8).collect();
    let parts = Parts::new(&orbit, Some(1024), None).unwrap();
    let part = parts.get(2).unwrap();
    let vectors: Vec<(&str, Vec<u8>)> = vec![
        ("reg_events", messages::register_events(1, qcom_loc::ids::event::SESSION).unwrap()),
        (
            "start",
            messages::start(
                2,
                messages::Start { session: 1, recurrence: 1, accuracy: 3, intermediate: 1, interval_ms: 1000 },
            )
            .unwrap(),
        ),
        ("stop", messages::stop(3, 1).unwrap()),
        ("set_lock", messages::set_engine_lock(4, 1).unwrap()),
        ("set_nmea", messages::set_nmea_types(5, nmea_mask::SESSION).unwrap()),
        ("utc", messages::inject_utc_time(6, 1_700_000_000_000, 180_000).unwrap()),
        (
            "inject_position",
            messages::inject_position(
                7,
                messages::InjectPosition {
                    latitude: 47.6,
                    longitude: 8.5,
                    horizontal_uncertainty_m: 5000.0,
                    confidence: 68,
                    utc_ms: 1_700_000_000_000,
                    source: 6,
                },
            )
            .unwrap(),
        ),
        ("orbit", messages::inject_orbit_part(8, msg::INJECT_PREDICTED_ORBITS, &part).unwrap()),
        ("xtra", messages::inject_orbit_part(9, msg::INJECT_XTRA_DATA, &part).unwrap()),
        ("delete", messages::delete_assistance_data(10, true).unwrap()),
        ("opmode", messages::set_operation_mode(11, 4).unwrap()),
        ("get_revision", messages::empty(12, msg::GET_SERVICE_REVISION).unwrap()),
        ("get_lock", messages::empty(13, msg::GET_ENGINE_LOCK).unwrap()),
        ("get_nmea", messages::empty(14, msg::GET_NMEA_TYPES).unwrap()),
        ("get_events", messages::empty(15, msg::GET_REGISTERED_EVENTS).unwrap()),
        ("get_opmode", messages::empty(16, msg::GET_OPERATION_MODE).unwrap()),
        ("get_source", messages::empty(17, msg::GET_PREDICTED_ORBITS_SOURCE).unwrap()),
        ("get_validity", messages::empty(18, msg::GET_PREDICTED_ORBITS_VALIDITY).unwrap()),
    ];
    for (name, bytes) in vectors {
        println!("VEC {name} {}", hex(&bytes));
    }

    // Decoder view of the indications check-source.py built from the IDL.
    let Ok(path) = std::env::var("LOC_VECTORS") else { return };
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let (name, h) = line.split_once(' ').unwrap();
        let bytes = unhex(h);
        let d = match messages::decode(&bytes) {
            Ok(d) => d,
            Err(u) => {
                println!("DEC {name} undecoded {:?}", u.error);
                continue;
            }
        };
        let body = match d.event {
            Event::Position(p) => format!(
                "status={} session={} lat={} lon={} unc={} speed={} alt_e={} alt_m={} vunc={} heading={} tech={} dop={} utc={} leap={} gps={}",
                p.status,
                p.session,
                opt(p.latitude, f64b),
                opt(p.longitude, f64b),
                opt(p.horizontal_uncertainty_m, f32b),
                opt(p.speed_mps, f32b),
                opt(p.altitude_ellipsoid_m, f32b),
                opt(p.altitude_msl_m, f32b),
                opt(p.vertical_uncertainty_m, f32b),
                opt(p.heading_deg, f32b),
                opt(p.technology, |v| v.to_string()),
                opt(p.dop, |d| d.iter().map(|v| f32b(*v)).collect::<Vec<_>>().join(",")),
                opt(p.utc_ms, |v| v.to_string()),
                opt(p.leap_seconds, |v| v.to_string()),
                opt(p.gps_time, |(w, t)| format!("{w},{t}")),
            ),
            Event::Satellites(s) => {
                let mut out = format!("assumed={} n={}", u8::from(s.altitude_assumed), s.satellites.len());
                for v in s.satellites {
                    out += &format!(
                        " sv={},{},{},{},{},{},{},{},{}",
                        v.valid,
                        v.system,
                        v.id,
                        v.health,
                        v.status,
                        v.info,
                        f32b(v.elevation_deg),
                        f32b(v.azimuth_deg),
                        f32b(v.snr_dbhz)
                    );
                }
                out
            }
            Event::Nmea(s) => format!("nmea={s}"),
            Event::TimeRequest(t) => {
                format!("delay={} servers={}", opt(t.delay_threshold_ms, |v| v.to_string()), t.servers.urls.join(","))
            }
            Event::OrbitRequest(r) => {
                format!("file={} part={} servers={}", r.max_file_size, r.max_part_size, r.servers.urls.join(","))
            }
            Event::PositionRequest(r) => format!(
                "lat={} lon={} unc={} utc={}",
                f64b(r.latitude),
                f64b(r.longitude),
                f32b(r.horizontal_uncertainty_m),
                r.utc_ms
            ),
            Event::Engine(s) => format!("engine={s}"),
            Event::FixSession { state, session } => {
                format!("state={state} session={}", opt(session, |v| v.to_string()))
            }
            Event::Answer { status, value } => {
                let v = match value {
                    Value::None => "-".into(),
                    Value::Revision(r) => format!("revision={r}"),
                    Value::Lock(v) | Value::NmeaTypes(v) | Value::OperationMode(v) => format!("value={v}"),
                    Value::Events(v) => format!("value={v}"),
                    Value::Part(p) => format!("part={p}"),
                    Value::Validity { start_utc_ms, hours } => format!("start={start_utc_ms} hours={hours}"),
                    Value::Source { max_file_size, max_part_size, servers } => {
                        format!("file={max_file_size} part={max_part_size} servers={}", servers.urls.join(","))
                    }
                };
                format!("status={} {v}", opt(status, |s| s.to_string()))
            }
            Event::Response { result, error } => format!("result={result} error={error}"),
            Event::Unknown => "unknown".into(),
        };
        println!("DEC {name} id={} skipped={} {body}", d.id, d.skipped);
    }
}
