//! LOC request encoders and response/indication decoders on `wcn3990::qmi`.
//! Decoding keeps every TLV it knows, skips every TLV it does not (newer firmware adds them), and
//! reports the message ID and length of anything it cannot decode (plan risk R11).
use crate::ids::{limits, msg, orbit_format, tlv};
use crate::{Error, Result};
use alloc::{string::String, vec::Vec};
use wcn3990::qmi::{Builder, Kind, Message, Tlvs};

// ---------------------------------------------------------------- requests

fn request(transaction: u16, id: u16, fields: &[(u8, &[u8])]) -> Result<Vec<u8>> {
    let mut b = Builder::new(Kind::Request, transaction, id);
    for (tag, value) in fields {
        b.field(*tag, value)?;
    }
    Ok(b.finish())
}

/// A request with no TLVs: the Get messages.
pub fn empty(transaction: u16, id: u16) -> Result<Vec<u8>> {
    match id {
        msg::GET_SERVICE_REVISION
        | msg::GET_ENGINE_LOCK
        | msg::GET_NMEA_TYPES
        | msg::GET_REGISTERED_EVENTS
        | msg::GET_OPERATION_MODE
        | msg::GET_PREDICTED_ORBITS_SOURCE
        | msg::GET_PREDICTED_ORBITS_VALIDITY => request(transaction, id, &[]),
        _ => Err(Error::Unsupported),
    }
}

pub fn register_events(transaction: u16, mask: u64) -> Result<Vec<u8>> {
    request(transaction, msg::REG_EVENTS, &[(tlv::EVENT_MASK, &mask.to_le_bytes())])
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Start {
    pub session: u8,
    pub recurrence: u32,
    pub accuracy: u32,
    pub intermediate: u32,
    pub interval_ms: u32,
}
pub fn start(transaction: u16, s: Start) -> Result<Vec<u8>> {
    request(
        transaction,
        msg::START,
        &[
            (tlv::START_SESSION, &[s.session]),
            (tlv::START_RECURRENCE, &s.recurrence.to_le_bytes()),
            (tlv::START_ACCURACY, &s.accuracy.to_le_bytes()),
            (tlv::START_INTERMEDIATE, &s.intermediate.to_le_bytes()),
            (tlv::START_INTERVAL, &s.interval_ms.to_le_bytes()),
        ],
    )
}
pub fn stop(transaction: u16, session: u8) -> Result<Vec<u8>> {
    request(transaction, msg::STOP, &[(tlv::STOP_SESSION, &[session])])
}
pub fn set_engine_lock(transaction: u16, lock: u32) -> Result<Vec<u8>> {
    request(transaction, msg::SET_ENGINE_LOCK, &[(tlv::LOCK_TYPE, &lock.to_le_bytes())])
}
pub fn set_nmea_types(transaction: u16, mask: u32) -> Result<Vec<u8>> {
    request(transaction, msg::SET_NMEA_TYPES, &[(tlv::NMEA_TYPES, &mask.to_le_bytes())])
}
pub fn set_operation_mode(transaction: u16, mode: u32) -> Result<Vec<u8>> {
    request(transaction, msg::SET_OPERATION_MODE, &[(tlv::OPERATION_MODE, &mode.to_le_bytes())])
}
pub fn delete_assistance_data(transaction: u16, all: bool) -> Result<Vec<u8>> {
    request(transaction, msg::DELETE_ASSIST_DATA, &[(tlv::DELETE_ALL, &[u8::from(all)])])
}
pub fn inject_utc_time(transaction: u16, utc_ms: u64, uncertainty_ms: u32) -> Result<Vec<u8>> {
    request(
        transaction,
        msg::INJECT_UTC_TIME,
        &[(tlv::UTC_TIME, &utc_ms.to_le_bytes()), (tlv::UTC_UNC, &uncertainty_ms.to_le_bytes())],
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InjectPosition {
    pub latitude: f64,
    pub longitude: f64,
    pub horizontal_uncertainty_m: f32,
    pub confidence: u8,
    pub utc_ms: u64,
    pub source: u32,
}
pub fn inject_position(transaction: u16, p: InjectPosition) -> Result<Vec<u8>> {
    if !(-90.0..=90.0).contains(&p.latitude)
        || !(-180.0..=180.0).contains(&p.longitude)
        || !(p.horizontal_uncertainty_m > 0.0)
        || p.confidence > 100
    {
        return Err(Error::Range);
    }
    request(
        transaction,
        msg::INJECT_POSITION,
        &[
            (tlv::INJ_LATITUDE, &p.latitude.to_le_bytes()),
            (tlv::INJ_LONGITUDE, &p.longitude.to_le_bytes()),
            (tlv::INJ_HOR_UNC, &p.horizontal_uncertainty_m.to_le_bytes()),
            (tlv::INJ_HOR_CONFIDENCE, &[p.confidence]),
            (tlv::INJ_UTC, &p.utc_ms.to_le_bytes()),
            (tlv::INJ_SOURCE, &p.source.to_le_bytes()),
        ],
    )
}

/// One orbit-data part as Inject Predicted Orbits (0x0035, format XTRA) or Inject XTRA Data (0x00A7).
pub fn inject_orbit_part(transaction: u16, id: u16, part: &crate::orbit::Part<'_>) -> Result<Vec<u8>> {
    if part.bytes.is_empty() || part.bytes.len() > limits::ORBIT_PART || part.number == 0 || part.number > part.total {
        return Err(Error::Range);
    }
    let mut data = Vec::with_capacity(2 + part.bytes.len());
    data.extend_from_slice(&(part.bytes.len() as u16).to_le_bytes());
    data.extend_from_slice(part.bytes);
    let (size, total, number) = (part.total_size.to_le_bytes(), part.total.to_le_bytes(), part.number.to_le_bytes());
    let base: [(u8, &[u8]); 4] = [
        (tlv::ORBIT_TOTAL_SIZE, &size),
        (tlv::ORBIT_TOTAL_PARTS, &total),
        (tlv::ORBIT_PART_NUMBER, &number),
        (tlv::ORBIT_PART_DATA, &data),
    ];
    match id {
        msg::INJECT_PREDICTED_ORBITS => {
            let format = orbit_format::XTRA.to_le_bytes();
            let mut b = Builder::new(Kind::Request, transaction, id);
            for (tag, value) in base.iter().chain([(tlv::ORBIT_FORMAT, &format[..])].iter()) {
                b.field(*tag, value)?;
            }
            Ok(b.finish())
        }
        msg::INJECT_XTRA_DATA => request(transaction, id, &base),
        _ => Err(Error::Unsupported),
    }
}

// ---------------------------------------------------------------- decoding

fn u8_of(b: &[u8]) -> Result<u8> {
    if b.len() != 1 { Err(Error::Length) } else { Ok(b[0]) }
}
fn u16_of(b: &[u8]) -> Result<u16> {
    Ok(u16::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
fn u32_of(b: &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
fn u64_of(b: &[u8]) -> Result<u64> {
    Ok(u64::from_le_bytes(b.try_into().map_err(|_| Error::Length)?))
}
fn f32_of(b: &[u8]) -> Result<f32> {
    Ok(f32::from_bits(u32_of(b)?))
}
fn f64_of(b: &[u8]) -> Result<f64> {
    Ok(f64::from_bits(u64_of(b)?))
}

/// Field access that records which TLVs were consumed, so the rest can be counted as skipped.
struct Fields<'a> {
    message: Message<'a>,
    used: [u64; 4],
}
impl<'a> Fields<'a> {
    fn new(message: Message<'a>) -> Self {
        Self { message, used: [0; 4] }
    }
    fn raw(&mut self, tag: u8) -> Result<Option<&'a [u8]>> {
        let v = self.message.field(tag)?;
        if v.is_some() {
            self.used[tag as usize / 64] |= 1 << (tag % 64);
        }
        Ok(v)
    }
    fn required<T>(&mut self, tag: u8, f: fn(&[u8]) -> Result<T>) -> Result<T> {
        f(self.raw(tag)?.ok_or(Error::Wire(wcn3990::Error::Missing))?)
    }
    /// An optional TLV with an unexpected shape is dropped and counted as skipped, not fatal.
    fn optional<T>(&mut self, tag: u8, f: fn(&[u8]) -> Result<T>) -> Result<Option<T>> {
        match self.raw(tag)? {
            None => Ok(None),
            Some(v) => match f(v) {
                Ok(v) => Ok(Some(v)),
                Err(_) => {
                    self.used[tag as usize / 64] &= !(1 << (tag % 64));
                    Ok(None)
                }
            },
        }
    }
    fn skipped(&self) -> u8 {
        let mut n = 0u8;
        for t in Tlvs::new(self.message.body).flatten() {
            if self.used[t.0 as usize / 64] & (1 << (t.0 % 64)) == 0 {
                n = n.saturating_add(1);
            }
        }
        n
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PositionReport {
    pub status: u32,
    pub session: u8,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub horizontal_uncertainty_m: Option<f32>,
    pub speed_mps: Option<f32>,
    pub altitude_ellipsoid_m: Option<f32>,
    pub altitude_msl_m: Option<f32>,
    pub vertical_uncertainty_m: Option<f32>,
    pub heading_deg: Option<f32>,
    pub technology: Option<u32>,
    pub dop: Option<[f32; 3]>,
    pub utc_ms: Option<u64>,
    pub leap_seconds: Option<u8>,
    pub gps_time: Option<(u16, u32)>,
    pub satellites_used: Option<Vec<u16>>,
}

impl PositionReport {
    /// A complete location needs both optional coordinate fields.
    pub fn has_coordinates(&self) -> bool {
        self.latitude.is_some() && self.longitude.is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Satellite {
    pub valid: u32,
    pub system: u32,
    pub id: u16,
    pub health: u8,
    pub status: u32,
    pub info: u8,
    pub elevation_deg: f32,
    pub azimuth_deg: f32,
    pub snr_dbhz: f32,
}
impl Satellite {
    /// The 28-byte packed IDL record (`qmiLocSvInfoStructT_v02`).
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.len() != limits::SV_RECORD {
            return Err(Error::Length);
        }
        Ok(Self {
            valid: u32_of(&b[0..4])?,
            system: u32_of(&b[4..8])?,
            id: u16_of(&b[8..10])?,
            health: b[10],
            status: u32_of(&b[11..15])?,
            info: b[15],
            elevation_deg: f32_of(&b[16..20])?,
            azimuth_deg: f32_of(&b[20..24])?,
            snr_dbhz: f32_of(&b[24..28])?,
        })
    }
    pub fn encode(&self) -> [u8; limits::SV_RECORD] {
        let mut b = [0; limits::SV_RECORD];
        b[0..4].copy_from_slice(&self.valid.to_le_bytes());
        b[4..8].copy_from_slice(&self.system.to_le_bytes());
        b[8..10].copy_from_slice(&self.id.to_le_bytes());
        b[10] = self.health;
        b[11..15].copy_from_slice(&self.status.to_le_bytes());
        b[15] = self.info;
        b[16..20].copy_from_slice(&self.elevation_deg.to_le_bytes());
        b[20..24].copy_from_slice(&self.azimuth_deg.to_le_bytes());
        b[24..28].copy_from_slice(&self.snr_dbhz.to_le_bytes());
        b
    }
    pub fn has(&self, bit: u32) -> bool {
        self.valid & bit != 0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SatelliteReport {
    pub altitude_assumed: bool,
    pub satellites: Vec<Satellite>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Servers {
    pub urls: Vec<String>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TimeRequest {
    pub delay_threshold_ms: Option<u32>,
    pub servers: Servers,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OrbitRequest {
    pub max_file_size: u32,
    pub max_part_size: u32,
    pub servers: Servers,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PositionRequest {
    pub latitude: f64,
    pub longitude: f64,
    pub horizontal_uncertainty_m: f32,
    pub utc_ms: u64,
}

/// The value carried by a two-stage answer indication besides its status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    None,
    Revision(u32),
    Lock(u32),
    NmeaTypes(u32),
    Events(u64),
    OperationMode(u32),
    Part(u16),
    Validity { start_utc_ms: u64, hours: u16 },
    Source { max_file_size: u32, max_part_size: u32, servers: Servers },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event<'a> {
    /// Immediate response to a request: the common QMI result TLV.
    Response {
        result: u16,
        error: u16,
    },
    /// Second stage of a two-stage request: TLV 0x01 `u32` status plus any value.
    Answer {
        status: Option<u32>,
        value: Value,
    },
    Position(PositionReport),
    Satellites(SatelliteReport),
    Nmea(&'a str),
    TimeRequest(TimeRequest),
    OrbitRequest(OrbitRequest),
    PositionRequest(PositionRequest),
    Engine(u32),
    FixSession {
        state: u32,
        session: Option<u8>,
    },
    /// A well-formed message whose ID this crate does not decode.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decoded<'a> {
    pub kind: Kind,
    pub transaction: u16,
    pub id: u16,
    pub event: Event<'a>,
    /// TLVs present but not decoded: unknown tags and optional tags of an unexpected shape.
    pub skipped: u8,
}

/// What a phone run should log about a message that could not be decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Undecoded {
    pub id: Option<u16>,
    pub length: usize,
    pub error: Error,
}

/// Decode one QMI message (the QRTR data payload).
pub fn decode(bytes: &[u8]) -> core::result::Result<Decoded<'_>, Undecoded> {
    let id = if bytes.len() >= 5 { Some(u16::from_le_bytes([bytes[3], bytes[4]])) } else { None };
    let fail = |error| Undecoded { id, length: bytes.len(), error };
    let message = Message::parse(bytes).map_err(|e| fail(Error::Wire(e)))?;
    let mut f = Fields::new(message);
    let event = decode_event(&mut f).map_err(fail)?;
    let skipped = f.skipped();
    Ok(Decoded { kind: message.kind, transaction: message.transaction, id: message.id, event, skipped })
}

fn decode_event<'a>(f: &mut Fields<'a>) -> Result<Event<'a>> {
    let m = f.message;
    match m.kind {
        Kind::Request => Err(Error::Correlation),
        Kind::Response => {
            let r = f.required(tlv::RESULT, |b| {
                if b.len() != 4 {
                    return Err(Error::Length);
                }
                Ok((u16_of(&b[..2])?, u16_of(&b[2..])?))
            })?;
            Ok(Event::Response { result: r.0, error: r.1 })
        }
        Kind::Indication => match m.id {
            msg::POSITION_REPORT => position(f).map(Event::Position),
            msg::SV_INFO => satellites(f).map(Event::Satellites),
            msg::NMEA => {
                let raw = f.raw(tlv::NMEA_STRING)?.ok_or(Error::Wire(wcn3990::Error::Missing))?;
                // The IDL string carries no terminator; tolerate one anyway.
                let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                if end > limits::NMEA_STRING + 2 {
                    return Err(Error::Length);
                }
                Ok(Event::Nmea(core::str::from_utf8(&raw[..end]).map_err(|_| Error::Malformed)?))
            }
            msg::TIME_REQUEST => {
                let t = f.optional(tlv::TIME_SERVERS, |b| {
                    if b.len() < 4 {
                        return Err(Error::Length);
                    }
                    Ok((u32_of(&b[..4])?, servers(&b[4..], limits::TIME_SERVERS)?))
                })?;
                Ok(Event::TimeRequest(match t {
                    Some((d, servers)) => TimeRequest { delay_threshold_ms: Some(d), servers },
                    None => TimeRequest::default(),
                }))
            }
            msg::ORBIT_REQUEST => {
                let (max_file_size, max_part_size) = f.required(tlv::ORBIT_SIZES, sizes)?;
                let servers =
                    f.optional(tlv::ORBIT_SERVERS, |b| servers(b, limits::ORBIT_SERVERS))?.unwrap_or_default();
                Ok(Event::OrbitRequest(OrbitRequest { max_file_size, max_part_size, servers }))
            }
            msg::POSITION_REQUEST => Ok(Event::PositionRequest(PositionRequest {
                latitude: f.required(tlv::POSREQ_LATITUDE, f64_of)?,
                longitude: f.required(tlv::POSREQ_LONGITUDE, f64_of)?,
                horizontal_uncertainty_m: f.required(tlv::POSREQ_UNC, f32_of)?,
                utc_ms: f.required(tlv::POSREQ_UTC, u64_of)?,
            })),
            msg::ENGINE_STATE => Ok(Event::Engine(f.required(tlv::ENGINE_STATE, u32_of)?)),
            msg::FIX_SESSION_STATE => Ok(Event::FixSession {
                state: f.required(tlv::FIX_STATE, u32_of)?,
                session: f.optional(tlv::FIX_SESSION, u8_of)?,
            }),
            id if msg::two_stage(id) => answer(f, id),
            _ => Ok(Event::Unknown),
        },
    }
}

fn answer<'a>(f: &mut Fields<'a>, id: u16) -> Result<Event<'a>> {
    let status = f.optional(tlv::STATUS, u32_of)?;
    let value = match id {
        msg::GET_SERVICE_REVISION => Value::Revision(f.required(tlv::REVISION, u32_of)?),
        msg::GET_ENGINE_LOCK => f.optional(tlv::GET_VALUE, u32_of)?.map_or(Value::None, Value::Lock),
        msg::GET_NMEA_TYPES => f.optional(tlv::GET_VALUE, u32_of)?.map_or(Value::None, Value::NmeaTypes),
        msg::GET_REGISTERED_EVENTS => f.optional(tlv::GET_VALUE, u64_of)?.map_or(Value::None, Value::Events),
        msg::GET_OPERATION_MODE => f.optional(tlv::GET_VALUE, u32_of)?.map_or(Value::None, Value::OperationMode),
        msg::INJECT_PREDICTED_ORBITS | msg::INJECT_XTRA_DATA => {
            f.optional(tlv::ORBIT_IND_PART, u16_of)?.map_or(Value::None, Value::Part)
        }
        msg::GET_PREDICTED_ORBITS_VALIDITY => f
            .optional(tlv::VALIDITY, |b| {
                if b.len() != 10 {
                    return Err(Error::Length);
                }
                Ok((u64_of(&b[..8])?, u16_of(&b[8..])?))
            })?
            .map_or(Value::None, |(start_utc_ms, hours)| Value::Validity { start_utc_ms, hours }),
        msg::GET_PREDICTED_ORBITS_SOURCE => match f.optional(tlv::SOURCE_SIZES, sizes)? {
            None => Value::None,
            Some((max_file_size, max_part_size)) => Value::Source {
                max_file_size,
                max_part_size,
                servers: f.optional(tlv::SOURCE_SERVERS, |b| servers(b, limits::ORBIT_SERVERS))?.unwrap_or_default(),
            },
        },
        _ => Value::None,
    };
    Ok(Event::Answer { status, value })
}

fn sizes(b: &[u8]) -> Result<(u32, u32)> {
    if b.len() != 8 {
        return Err(Error::Length);
    }
    Ok((u32_of(&b[..4])?, u32_of(&b[4..])?))
}

/// IDL server list: `u8` count, then per URL a `u8` length and that many bytes. Must fill `b` exactly.
fn servers(b: &[u8], max: usize) -> Result<Servers> {
    let (&count, mut rest) = b.split_first().ok_or(Error::Length)?;
    if count as usize > max {
        return Err(Error::Range);
    }
    let mut urls = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let (&len, tail) = rest.split_first().ok_or(Error::Length)?;
        let len = len as usize;
        if len > tail.len() || len > limits::SERVER_URL {
            return Err(Error::Length);
        }
        urls.push(String::from(core::str::from_utf8(&tail[..len]).map_err(|_| Error::Malformed)?));
        rest = &tail[len..];
    }
    if !rest.is_empty() {
        return Err(Error::Length);
    }
    Ok(Servers { urls })
}

fn position(f: &mut Fields<'_>) -> Result<PositionReport> {
    Ok(PositionReport {
        status: f.required(tlv::POS_STATUS, u32_of)?,
        session: f.required(tlv::POS_SESSION, u8_of)?,
        latitude: f.optional(tlv::POS_LATITUDE, f64_of)?,
        longitude: f.optional(tlv::POS_LONGITUDE, f64_of)?,
        horizontal_uncertainty_m: f.optional(tlv::POS_HOR_UNC, f32_of)?,
        speed_mps: f.optional(tlv::POS_SPEED, f32_of)?,
        altitude_ellipsoid_m: f.optional(tlv::POS_ALT_ELLIPSOID, f32_of)?,
        altitude_msl_m: f.optional(tlv::POS_ALT_MSL, f32_of)?,
        vertical_uncertainty_m: f.optional(tlv::POS_VERT_UNC, f32_of)?,
        heading_deg: f.optional(tlv::POS_HEADING, f32_of)?,
        technology: f.optional(tlv::POS_TECHNOLOGY, u32_of)?,
        dop: f.optional(tlv::POS_DOP, |b| {
            if b.len() != 12 {
                return Err(Error::Length);
            }
            Ok([f32_of(&b[..4])?, f32_of(&b[4..8])?, f32_of(&b[8..])?])
        })?,
        utc_ms: f.optional(tlv::POS_UTC, u64_of)?,
        leap_seconds: f.optional(tlv::POS_LEAP_SECONDS, u8_of)?,
        gps_time: f.optional(tlv::POS_GPS_TIME, |b| {
            if b.len() != 6 {
                return Err(Error::Length);
            }
            Ok((u16_of(&b[..2])?, u32_of(&b[2..])?))
        })?,
        satellites_used: f.optional(tlv::POS_SATS_USED, |b| {
            let (&n, ids) = b.split_first().ok_or(Error::Length)?;
            if ids.len() != 2 * n as usize || n as usize > limits::SV_LIST {
                return Err(Error::Length);
            }
            ids.chunks_exact(2).map(u16_of).collect()
        })?,
    })
}

fn satellites(f: &mut Fields<'_>) -> Result<SatelliteReport> {
    let altitude_assumed = f.required(tlv::SV_ALTITUDE_ASSUMED, u8_of)? != 0;
    // The list is the payload; a list that does not fit its own count is an error, not "no satellites".
    let satellites = match f.raw(tlv::SV_LIST)? {
        None => Vec::new(),
        Some(b) => {
            let (&n, records) = b.split_first().ok_or(Error::Length)?;
            if n as usize > limits::SV_LIST || records.len() != n as usize * limits::SV_RECORD {
                return Err(Error::Length);
            }
            records.chunks_exact(limits::SV_RECORD).map(Satellite::parse).collect::<Result<_>>()?
        }
    };
    Ok(SatelliteReport { altitude_assumed, satellites })
}
