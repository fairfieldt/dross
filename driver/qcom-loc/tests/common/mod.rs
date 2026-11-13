//! A scripted LOC modem for host tests. Coordinates are synthetic.
#![allow(dead_code)]
use qcom_loc::ids::{self, engine_state, fix_session, msg, status, tlv};
use qcom_loc::messages::Satellite;
use qcom_loc::session::{Client, Config, Report, Step};
use wcn3990::qmi::{Builder, Kind, Message};
use wcn3990::qrtr::{Address, BROADCAST_NODE, CONTROL_PORT, Packet, Server};

pub const MODEM: Address = Address { node: 0, port: 0x2a };
pub const LOCAL: Address = Address { node: 1, port: 0x4001 };
pub const SERVER: Server = Server { service: 16, instance: 2 | (1 << 8), address: MODEM };

pub struct FakeModem {
    pub lock: u32,
    pub nmea: u32,
    pub offline: bool,
    pub set_lock_failures: u32,
    pub start_failures: u32,
    pub orbit_unsupported: bool,
    pub reject_part: Option<u16>,
    pub confirm_rx: bool,
    /// Add unknown TLVs (as newer firmware would) to every response and indication.
    pub extra_tlvs: bool,
    /// Requests left unanswered (no response, no indication).
    pub silent: Vec<u16>,
    /// Requests answered by response only, never by indication.
    pub no_answer: Vec<u16>,
    pub requests: Vec<(u16, Vec<u8>)>,
    pub parts: Vec<(u16, u16, usize)>,
    pub data_sent: u32,
    pub resumes: u32,
    pub del_client: bool,
    pub started: bool,
}
impl Default for FakeModem {
    fn default() -> Self {
        Self {
            lock: ids::lock::NONE,
            nmea: ids::nmea_mask::GGA,
            offline: false,
            set_lock_failures: 0,
            start_failures: 0,
            orbit_unsupported: false,
            reject_part: None,
            confirm_rx: false,
            extra_tlvs: false,
            silent: Vec::new(),
            no_answer: Vec::new(),
            requests: Vec::new(),
            parts: Vec::new(),
            data_sent: 0,
            resumes: 0,
            del_client: false,
            started: false,
        }
    }
}

fn u32_of(b: &[u8]) -> u32 {
    u32::from_le_bytes(b.try_into().unwrap())
}

impl FakeModem {
    pub fn ids(&self) -> Vec<u16> {
        self.requests.iter().map(|r| r.0).collect()
    }
    pub fn wrap(&mut self, qmi: &[u8]) -> Vec<u8> {
        self.data_sent += 1;
        Packet { kind: 1, source: MODEM, destination: LOCAL, confirm_rx: self.confirm_rx, body: qmi }.encode().unwrap()
    }
    pub fn message(&mut self, kind: Kind, transaction: u16, id: u16, fields: &[(u8, Vec<u8>)]) -> Vec<u8> {
        let mut b = Builder::new(kind, transaction, id);
        for (tag, value) in fields {
            b.field(*tag, value).unwrap();
        }
        if self.extra_tlvs {
            b.field(0x7f, &[1, 2, 3, 4, 5]).unwrap();
            b.field(0x3e, &[]).unwrap();
        }
        let qmi = b.finish();
        self.wrap(&qmi)
    }
    pub fn indication(&mut self, id: u16, fields: &[(u8, Vec<u8>)]) -> Vec<u8> {
        self.message(Kind::Indication, 0, id, fields)
    }
    fn response(&mut self, transaction: u16, id: u16, result: u16, error: u16) -> Vec<u8> {
        let mut r = result.to_le_bytes().to_vec();
        r.extend_from_slice(&error.to_le_bytes());
        self.message(Kind::Response, transaction, id, &[(tlv::RESULT, r)])
    }
    fn answer(&mut self, id: u16, status: u32, mut extra: Vec<(u8, Vec<u8>)>) -> Vec<u8> {
        extra.insert(0, (tlv::STATUS, status.to_le_bytes().to_vec()));
        self.indication(id, &extra)
    }

    pub fn engine(&mut self, state: u32) -> Vec<u8> {
        self.indication(msg::ENGINE_STATE, &[(tlv::ENGINE_STATE, state.to_le_bytes().to_vec())])
    }
    pub fn fix_session(&mut self, state: u32) -> Vec<u8> {
        self.indication(
            msg::FIX_SESSION_STATE,
            &[(tlv::FIX_STATE, state.to_le_bytes().to_vec()), (tlv::FIX_SESSION, vec![1])],
        )
    }
    pub fn satellites(&mut self, sats: &[Satellite]) -> Vec<u8> {
        let mut list = vec![sats.len() as u8];
        for s in sats {
            list.extend_from_slice(&s.encode());
        }
        self.indication(msg::SV_INFO, &[(tlv::SV_ALTITUDE_ASSUMED, vec![0]), (tlv::SV_LIST, list)])
    }
    pub fn nmea(&mut self, sentence: &str) -> Vec<u8> {
        self.indication(msg::NMEA, &[(tlv::NMEA_STRING, sentence.as_bytes().to_vec())])
    }
    pub fn position(&mut self, session_status: u32, fix: Option<(f64, f64, f32)>) -> Vec<u8> {
        let mut f = vec![(tlv::POS_STATUS, session_status.to_le_bytes().to_vec()), (tlv::POS_SESSION, vec![1])];
        if let Some((lat, lon, unc)) = fix {
            f.push((tlv::POS_LATITUDE, lat.to_le_bytes().to_vec()));
            f.push((tlv::POS_LONGITUDE, lon.to_le_bytes().to_vec()));
            f.push((tlv::POS_HOR_UNC, unc.to_le_bytes().to_vec()));
            f.push((tlv::POS_TECHNOLOGY, 1u32.to_le_bytes().to_vec()));
            f.push((tlv::POS_UTC, 1_700_000_000_000u64.to_le_bytes().to_vec()));
            f.push((tlv::POS_SATS_USED, vec![4, 1, 0, 2, 0, 3, 0, 4, 0]));
        }
        self.indication(msg::POSITION_REPORT, &f)
    }
    pub fn orbit_request(&mut self, max_part: u32) -> Vec<u8> {
        let mut sizes = 100_000u32.to_le_bytes().to_vec();
        sizes.extend_from_slice(&max_part.to_le_bytes());
        let mut servers = vec![1u8, 11];
        servers.extend_from_slice(b"example.org");
        self.indication(msg::ORBIT_REQUEST, &[(tlv::ORBIT_SIZES, sizes), (tlv::ORBIT_SERVERS, servers)])
    }
    pub fn del_server(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for w in [5, SERVER.service, SERVER.instance, MODEM.node, MODEM.port] {
            body.extend_from_slice(&u32::to_le_bytes(w));
        }
        control(5, &body)
    }
    pub fn bye(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for w in [3u32, 0, 0, 0, 0] {
            body.extend_from_slice(&w.to_le_bytes());
        }
        control(3, &body)
    }

    /// The modem's reply to one packet from the client.
    pub fn handle(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let p = Packet::parse(bytes).unwrap();
        // The client never asks for confirmation, so the fake owes it no RESUME_TX in return.
        assert!(!p.confirm_rx, "client set confirm_rx");
        match p.kind {
            // RESUME_TX is the router's to send; the session must never send one.
            7 => {
                self.resumes += 1;
                return Vec::new();
            }
            6 => {
                assert_eq!(p.destination, Address { node: BROADCAST_NODE, port: CONTROL_PORT });
                self.del_client = true;
                return Vec::new();
            }
            1 => {}
            k => panic!("unexpected QRTR kind {k}"),
        }
        assert_eq!((p.source, p.destination), (LOCAL, MODEM));
        let m = Message::parse(p.body).unwrap();
        assert_eq!(m.kind, Kind::Request);
        self.requests.push((m.id, p.body.to_vec()));
        if self.silent.contains(&m.id) {
            return Vec::new();
        }
        let t = m.transaction;
        let mut out = Vec::new();
        let ok = |s: &mut Self, out: &mut Vec<Vec<u8>>| out.push(s.response(t, m.id, 0, 0));
        let st = |s: &Self, wanted: u32| if s.offline { status::PHONE_OFFLINE } else { wanted };
        match m.id {
            msg::GET_SERVICE_REVISION => {
                ok(self, &mut out);
                out.push(self.answer(m.id, 0, vec![(tlv::REVISION, 7u32.to_le_bytes().to_vec())]));
            }
            msg::GET_ENGINE_LOCK => {
                ok(self, &mut out);
                let (s, lock) = (st(self, 0), self.lock);
                out.push(self.answer(m.id, s, vec![(tlv::GET_VALUE, lock.to_le_bytes().to_vec())]));
            }
            msg::SET_ENGINE_LOCK => {
                ok(self, &mut out);
                let s = if self.set_lock_failures > 0 {
                    self.set_lock_failures -= 1;
                    status::GENERAL_FAILURE
                } else {
                    st(self, 0)
                };
                if s == 0 {
                    self.lock = u32_of(m.required(tlv::LOCK_TYPE).unwrap());
                }
                out.push(self.answer(m.id, s, vec![]));
            }
            msg::GET_NMEA_TYPES => {
                ok(self, &mut out);
                let n = self.nmea;
                out.push(self.answer(m.id, 0, vec![(tlv::GET_VALUE, n.to_le_bytes().to_vec())]));
            }
            msg::SET_NMEA_TYPES => {
                ok(self, &mut out);
                self.nmea = u32_of(m.required(tlv::NMEA_TYPES).unwrap());
                out.push(self.answer(m.id, 0, vec![]));
            }
            msg::REG_EVENTS => ok(self, &mut out),
            msg::START => {
                if self.start_failures > 0 {
                    self.start_failures -= 1;
                    out.push(self.response(t, m.id, 1, 0x3a));
                } else {
                    ok(self, &mut out);
                    self.started = true;
                    out.push(self.engine(engine_state::ON));
                    out.push(self.fix_session(fix_session::STARTED));
                }
            }
            msg::STOP => {
                ok(self, &mut out);
                self.started = false;
                out.push(self.fix_session(fix_session::FINISHED));
                out.push(self.engine(engine_state::OFF));
            }
            msg::INJECT_UTC_TIME | msg::INJECT_POSITION => {
                ok(self, &mut out);
                out.push(self.answer(m.id, 0, vec![]));
            }
            msg::INJECT_PREDICTED_ORBITS | msg::INJECT_XTRA_DATA => {
                ok(self, &mut out);
                let part = u16::from_le_bytes(m.required(tlv::ORBIT_PART_NUMBER).unwrap().try_into().unwrap());
                let data = m.required(tlv::ORBIT_PART_DATA).unwrap();
                let len = u16::from_le_bytes([data[0], data[1]]) as usize;
                assert_eq!(len + 2, data.len());
                self.parts.push((m.id, part, len));
                let s = if m.id == msg::INJECT_PREDICTED_ORBITS && self.orbit_unsupported {
                    status::UNSUPPORTED
                } else if self.reject_part == Some(part) {
                    status::GENERAL_FAILURE
                } else {
                    0
                };
                out.push(self.answer(m.id, s, vec![(tlv::ORBIT_IND_PART, part.to_le_bytes().to_vec())]));
            }
            id => panic!("fake modem: unexpected request {id:#x}"),
        }
        if self.no_answer.contains(&m.id) {
            out.truncate(1);
        }
        out
    }
}

pub fn control(kind: u32, body: &[u8]) -> Vec<u8> {
    Packet {
        kind,
        source: Address { node: MODEM.node, port: CONTROL_PORT },
        destination: Address { node: LOCAL.node, port: CONTROL_PORT },
        confirm_rx: false,
        body,
    }
    .encode()
    .unwrap()
}

/// Owned record of everything the client reported.
#[derive(Default, Debug)]
pub struct Log {
    pub entered: Vec<Step>,
    pub lines: Vec<String>,
    pub positions: Vec<qcom_loc::messages::PositionReport>,
    pub satellites: Vec<Vec<Satellite>>,
    pub nmea: Vec<String>,
    pub undecoded: Vec<qcom_loc::messages::Undecoded>,
    pub unknown: Vec<(u16, u8)>,
    pub skipped: u32,
}
impl Log {
    pub fn record(&mut self, r: &Report<'_>) {
        use qcom_loc::messages::Event;
        match r {
            Report::Entered(s) => self.entered.push(*s),
            Report::Event(d) => {
                self.skipped += u32::from(d.skipped);
                match &d.event {
                    Event::Position(p) => self.positions.push(p.clone()),
                    Event::Satellites(s) => self.satellites.push(s.satellites.clone()),
                    Event::Nmea(s) => self.nmea.push(s.to_string()),
                    Event::Unknown => self.unknown.push((d.id, d.skipped)),
                    _ => {}
                }
            }
            Report::Undecoded(u) => self.undecoded.push(*u),
            _ => {}
        }
        self.lines.push(format!("{r:?}"));
    }
    pub fn has(&self, text: &str) -> bool {
        self.lines.iter().any(|l| l == text)
    }
}

pub struct Bench {
    pub client: Client,
    pub modem: FakeModem,
    pub log: Log,
    pub now: u64,
}
impl Bench {
    pub fn new(modem: FakeModem) -> Self {
        Self { client: Client::new(LOCAL, SERVER, Config::default()).unwrap(), modem, log: Log::default(), now: 1000 }
    }
    /// Deliver client packets to the modem and its replies back, until both are quiet.
    pub fn pump(&mut self, mut to_modem: Vec<Vec<u8>>) {
        for _ in 0..10_000 {
            let Some(p) = (!to_modem.is_empty()).then(|| to_modem.remove(0)) else { return };
            for reply in self.modem.handle(&p) {
                to_modem.extend(self.deliver(&reply));
            }
        }
        panic!("pump did not settle");
    }
    /// Hand one packet to the client; return what it transmits.
    pub fn deliver(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let out = self.client.receive(bytes, self.now).unwrap();
        for r in &out.reports {
            self.log.record(r);
        }
        out.transmit
    }
    /// A modem-initiated packet, with the client's replies carried back to the modem.
    pub fn push(&mut self, bytes: Vec<u8>) {
        let t = self.deliver(&bytes);
        self.pump(t);
    }
    pub fn absorb(&mut self, out: qcom_loc::session::Output<'_>) {
        for r in &out.reports {
            self.log.record(r);
        }
        self.pump(out.transmit);
    }
    pub fn begin(&mut self) {
        let out = self.client.begin(self.now).unwrap();
        self.absorb(out);
    }
    pub fn tick(&mut self, ms: u64) {
        self.now += ms;
        let out = self.client.tick(self.now).unwrap();
        self.absorb(out);
    }
    pub fn stop(&mut self) {
        let out = self.client.stop(self.now).unwrap();
        self.absorb(out);
    }
}

pub fn sat(system: u32, id: u16, status: u32, snr: f32) -> Satellite {
    Satellite {
        valid: ids::sv_valid::SYSTEM
            | ids::sv_valid::ID
            | ids::sv_valid::STATUS
            | ids::sv_valid::ELEVATION
            | ids::sv_valid::AZIMUTH
            | ids::sv_valid::SNR,
        system,
        id,
        health: 1,
        status,
        info: 0,
        elevation_deg: 45.0,
        azimuth_deg: 90.0,
        snr_dbhz: snr,
    }
}

pub fn with_checksum(payload: &str) -> String {
    let sum = payload.bytes().fold(0u8, |a, b| a ^ b);
    format!("${payload}*{sum:02X}")
}
