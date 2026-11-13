//! NMEA 0183 GGA, RMC, GSA and GSV for the GP, GL, GA, GB, GN and PQ talkers, checksum required.
//! Proprietary sentences such as `$PQWP1` (all the modem sends with no satellites) are passed
//! through by address; other well-formed sentences are reported by address and not decoded.
use crate::ids::limits;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Talker {
    Gp,
    Gl,
    Ga,
    Gb,
    Gn,
    Pq,
}
impl Talker {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "GP" => Self::Gp,
            "GL" => Self::Gl,
            "GA" => Self::Ga,
            "GB" => Self::Gb,
            "GN" => Self::Gn,
            "PQ" => Self::Pq,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Time {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millisecond: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gga {
    pub time: Option<Time>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    /// 0 no fix, 1 GPS, 2 differential, 6 estimated, ...
    pub quality: u8,
    pub satellites: Option<u8>,
    pub hdop: Option<f32>,
    pub altitude_m: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rmc {
    pub time: Option<Time>,
    pub valid: bool,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub speed_knots: Option<f32>,
    pub course_deg: Option<f32>,
    /// Day, month, two-digit year.
    pub date: Option<(u8, u8, u8)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gsa {
    pub automatic: bool,
    /// 1 no fix, 2 2D, 3 3D.
    pub fix: u8,
    pub used: [u16; 12],
    pub used_count: u8,
    pub pdop: Option<f32>,
    pub hdop: Option<f32>,
    pub vdop: Option<f32>,
    /// NMEA 4.10 GNSS system ID, when present.
    pub system: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GsvSatellite {
    pub prn: u16,
    pub elevation_deg: Option<u8>,
    pub azimuth_deg: Option<u16>,
    pub snr_dbhz: Option<u8>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Gsv {
    pub messages: u8,
    pub index: u8,
    pub in_view: u8,
    pub satellites: [GsvSatellite; 4],
    pub count: u8,
    /// NMEA 4.10 signal ID, when present.
    pub signal: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sentence<'a> {
    Gga(Talker, Gga),
    Rmc(Talker, Rmc),
    Gsa(Talker, Gsa),
    Gsv(Talker, Gsv),
    /// A checksummed proprietary sentence, by address (for example `PQWP1`).
    Proprietary(&'a str),
    /// A checksummed sentence this parser does not decode (VTG, other talkers), by address.
    Other(&'a str),
}

/// Lines of an NMEA indication string; empty lines dropped.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|l| l.trim_end_matches(['\r', '\0', ' '])).filter(|l| !l.is_empty())
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

pub fn parse(line: &str) -> Result<Sentence<'_>> {
    let line = line.trim_end_matches(['\r', '\n', '\0', ' ']);
    if line.len() > limits::NMEA_STRING {
        return Err(Error::Length);
    }
    let body = line.strip_prefix('$').ok_or(Error::Malformed)?;
    let star = body.rfind('*').ok_or(Error::Checksum)?;
    let (payload, sum) = (&body[..star], body[star + 1..].as_bytes());
    if sum.len() != 2 {
        return Err(Error::Checksum);
    }
    let want = (hex(sum[0]).ok_or(Error::Checksum)? << 4) | hex(sum[1]).ok_or(Error::Checksum)?;
    if payload.bytes().fold(0u8, |a, b| a ^ b) != want {
        return Err(Error::Checksum);
    }
    if !payload.is_ascii() {
        return Err(Error::Malformed);
    }
    let mut fields = payload.split(',');
    let address = fields.next().ok_or(Error::Malformed)?;
    if address.is_empty() || !address.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err(Error::Malformed);
    }
    let typed = if address.len() == 5 { Talker::parse(&address[..2]).map(|t| (t, &address[2..])) } else { None };
    let mut f = Fields { it: fields };
    Ok(match typed {
        Some((t, "GGA")) => Sentence::Gga(t, gga(&mut f)?),
        Some((t, "RMC")) => Sentence::Rmc(t, rmc(&mut f)?),
        Some((t, "GSA")) => Sentence::Gsa(t, gsa(&mut f)?),
        Some((t, "GSV")) => Sentence::Gsv(t, gsv(&mut f)?),
        _ if address.starts_with('P') => Sentence::Proprietary(address),
        _ => Sentence::Other(address),
    })
}

struct Fields<'a, I: Iterator<Item = &'a str>> {
    it: I,
}
impl<'a, I: Iterator<Item = &'a str>> Fields<'a, I> {
    /// Next field; a missing trailing field reads as empty.
    fn next(&mut self) -> &'a str {
        self.it.next().unwrap_or("")
    }
    fn num<T: core::str::FromStr>(&mut self) -> Result<Option<T>> {
        let s = self.next();
        if s.is_empty() { Ok(None) } else { s.parse().map(Some).map_err(|_| Error::Malformed) }
    }
    fn time(&mut self) -> Result<Option<Time>> {
        let s = self.next();
        if s.is_empty() {
            return Ok(None);
        }
        let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
        if whole.len() != 6 || frac.len() > 3 || !frac.bytes().all(|c| c.is_ascii_digit()) {
            return Err(Error::Malformed);
        }
        let two = |at: usize| whole[at..at + 2].parse::<u8>().map_err(|_| Error::Malformed);
        let (hour, minute, second) = (two(0)?, two(2)?, two(4)?);
        let mut ms = 0u16;
        for (i, c) in frac.bytes().enumerate() {
            ms += u16::from(c - b'0') * [100, 10, 1][i];
        }
        if hour > 23 || minute > 59 || second > 60 {
            return Err(Error::Range);
        }
        Ok(Some(Time { hour, minute, second, millisecond: ms }))
    }
    /// `ddmm.mmmm,N` or `dddmm.mmmm,E` as signed decimal degrees.
    fn coordinate(&mut self, degree_digits: usize, positive: char, negative: char) -> Result<Option<f64>> {
        let (value, hemisphere) = (self.next(), self.next());
        if value.is_empty() && hemisphere.is_empty() {
            return Ok(None);
        }
        let (whole, _) = value.split_once('.').unwrap_or((value, ""));
        if whole.len() != degree_digits + 2 || !whole.bytes().all(|c| c.is_ascii_digit()) {
            return Err(Error::Malformed);
        }
        let degrees: f64 = whole[..degree_digits].parse::<u16>().map_err(|_| Error::Malformed)?.into();
        let minutes: f64 = value[degree_digits..].parse().map_err(|_| Error::Malformed)?;
        if minutes >= 60.0 {
            return Err(Error::Range);
        }
        let v = degrees + minutes / 60.0;
        if v > if degree_digits == 2 { 90.0 } else { 180.0 } {
            return Err(Error::Range);
        }
        match hemisphere.chars().next() {
            Some(c) if c == positive && hemisphere.len() == 1 => Ok(Some(v)),
            Some(c) if c == negative && hemisphere.len() == 1 => Ok(Some(-v)),
            _ => Err(Error::Malformed),
        }
    }
}

fn gga<'a, I: Iterator<Item = &'a str>>(f: &mut Fields<'a, I>) -> Result<Gga> {
    let time = f.time()?;
    let latitude = f.coordinate(2, 'N', 'S')?;
    let longitude = f.coordinate(3, 'E', 'W')?;
    let quality = f.num()?.unwrap_or(0);
    let satellites = f.num()?;
    let hdop = f.num()?;
    let altitude_m = f.num()?;
    Ok(Gga { time, latitude, longitude, quality, satellites, hdop, altitude_m })
}

fn rmc<'a, I: Iterator<Item = &'a str>>(f: &mut Fields<'a, I>) -> Result<Rmc> {
    let time = f.time()?;
    let valid = match f.next() {
        "A" => true,
        "V" | "" => false,
        _ => return Err(Error::Malformed),
    };
    let latitude = f.coordinate(2, 'N', 'S')?;
    let longitude = f.coordinate(3, 'E', 'W')?;
    let speed_knots = f.num()?;
    let course_deg = f.num()?;
    let d = f.next();
    let date = if d.is_empty() {
        None
    } else {
        if d.len() != 6 || !d.bytes().all(|c| c.is_ascii_digit()) {
            return Err(Error::Malformed);
        }
        let two = |at: usize| d[at..at + 2].parse::<u8>().map_err(|_| Error::Malformed);
        Some((two(0)?, two(2)?, two(4)?))
    };
    Ok(Rmc { time, valid, latitude, longitude, speed_knots, course_deg, date })
}

fn gsa<'a, I: Iterator<Item = &'a str>>(f: &mut Fields<'a, I>) -> Result<Gsa> {
    let automatic = match f.next() {
        "A" => true,
        "M" | "" => false,
        _ => return Err(Error::Malformed),
    };
    let fix = f.num()?.unwrap_or(1);
    let mut g = Gsa { automatic, fix, ..Default::default() };
    for _ in 0..12 {
        if let Some(prn) = f.num()? {
            g.used[g.used_count as usize] = prn;
            g.used_count += 1;
        }
    }
    g.pdop = f.num()?;
    g.hdop = f.num()?;
    g.vdop = f.num()?;
    g.system = f.num()?;
    Ok(g)
}

fn gsv<'a, I: Iterator<Item = &'a str>>(f: &mut Fields<'a, I>) -> Result<Gsv> {
    let messages = f.num()?.ok_or(Error::Malformed)?;
    let index = f.num()?.ok_or(Error::Malformed)?;
    let in_view = f.num()?.unwrap_or(0);
    if index == 0 || index > messages {
        return Err(Error::Range);
    }
    let mut g = Gsv { messages, index, in_view, ..Default::default() };
    // Up to four blocks of four fields; an odd trailing field is the 4.10 signal ID.
    let mut rest: [&str; 17] = [""; 17];
    let mut n = 0;
    for s in f.it.by_ref() {
        if n == rest.len() {
            return Err(Error::Length);
        }
        rest[n] = s;
        n += 1;
    }
    let blocks = n / 4;
    for b in 0..blocks {
        let q = &rest[b * 4..b * 4 + 4];
        if q[0].is_empty() {
            continue;
        }
        let opt = |s: &str| if s.is_empty() { Ok(None) } else { s.parse().map(Some).map_err(|_| Error::Malformed) };
        g.satellites[g.count as usize] = GsvSatellite {
            prn: q[0].parse().map_err(|_| Error::Malformed)?,
            elevation_deg: opt(q[1])?,
            azimuth_deg: if q[2].is_empty() { None } else { Some(q[2].parse().map_err(|_| Error::Malformed)?) },
            snr_dbhz: opt(q[3])?,
        };
        g.count += 1;
    }
    match n % 4 {
        0 => {}
        1 if !rest[n - 1].is_empty() => g.signal = Some(rest[n - 1].parse().map_err(|_| Error::Malformed)?),
        1 => {}
        _ => return Err(Error::Malformed),
    }
    Ok(g)
}
