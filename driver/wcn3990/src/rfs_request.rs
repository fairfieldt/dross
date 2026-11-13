//! Bounded cached RFS request metadata. This never changes TFTP acceptance.
//! Paths are classified into fixed public OEM names; arbitrary names are not logged.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Path {
    #[default]
    Unknown,
    Firmware,
    FirmwareMnt,
    VendorFirmware,
    ServerCheck,
    /// Any bdwlan.* board file; the name itself is not cached.
    BoardData,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Observed {
    pub bytes: usize,
    pub opcode: u16,
    pub path: Path,
    pub octet: bool,
    pub rsize: Option<u64>,
    pub seek: Option<u64>,
    pub tsize: Option<u64>,
    /// What the requester asked for; the reply may grant less.
    pub blksize: Option<u64>,
    pub wsize: Option<u64>,
    pub timeoutms: Option<u64>,
    pub options: u8,
    pub malformed: bool,
}
fn word<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = bytes.iter().position(|b| *b == 0)?;
    let (value, rest) = bytes.split_at(end);
    *bytes = &rest[1..];
    Some(value)
}
fn number(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || bytes.len() > 20 {
        return None;
    }
    bytes.iter().try_fold(0u64, |value, b| {
        if !b.is_ascii_digit() {
            return None;
        }
        value.checked_mul(10)?.checked_add(u64::from(b - b'0'))
    })
}
pub fn inspect(bytes: &[u8]) -> Observed {
    let mut out = Observed { bytes: bytes.len(), ..Observed::default() };
    let Some(header) = bytes.get(..2) else {
        out.malformed = true;
        return out;
    };
    out.opcode = u16::from_be_bytes([header[0], header[1]]);
    if ![1, 2].contains(&out.opcode) {
        return out;
    }
    // At most1024 cached input bytes and16 option pairs. This diagnostic does
    // not allocate, read a file, emit protocol data or admit an unsupported path.
    if bytes.len() > 1024 {
        out.malformed = true;
    }
    let mut rest = &bytes[2..bytes.len().min(1024)];
    let Some(path) = word(&mut rest) else {
        out.malformed = true;
        return out;
    };
    out.path = match path {
        b"/readonly/firmware/image/wlanmdsp.mbn" => Path::Firmware,
        b"/readonly/vendor/firmware_mnt/image/wlanmdsp.mbn" => Path::FirmwareMnt,
        b"/readonly/vendor/firmware/wlanmdsp.mbn" => Path::VendorFirmware,
        b"/readwrite/server_check.txt" => Path::ServerCheck,
        p if p.windows(7).any(|w| w == b"bdwlan.") => Path::BoardData,
        _ => Path::Unknown,
    };
    let Some(mode) = word(&mut rest) else {
        out.malformed = true;
        return out;
    };
    out.octet = mode.eq_ignore_ascii_case(b"octet");
    while !rest.is_empty() {
        if out.options == 16 {
            out.malformed = true;
            break;
        }
        let (Some(key), Some(value)) = (word(&mut rest), word(&mut rest)) else {
            out.malformed = true;
            break;
        };
        out.options += 1;
        if key.len() > 32 || value.len() > 64 {
            out.malformed = true;
            continue;
        }
        let target = if key.eq_ignore_ascii_case(b"rsize") {
            &mut out.rsize
        } else if key.eq_ignore_ascii_case(b"seek") {
            &mut out.seek
        } else if key.eq_ignore_ascii_case(b"tsize") {
            &mut out.tsize
        } else if key.eq_ignore_ascii_case(b"blksize") {
            &mut out.blksize
        } else if key.eq_ignore_ascii_case(b"wsize") {
            &mut out.wsize
        } else if key.eq_ignore_ascii_case(b"timeoutms") {
            &mut out.timeoutms
        } else {
            continue;
        };
        if target.is_some() {
            out.malformed = true;
        }
        *target = number(value);
        if target.is_none() {
            out.malformed = true;
        }
    }
    out
}
