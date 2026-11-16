//! WFCT/OSCP v1. No handles or credentials cross this public control channel.
use crate::{profile::ProfileId, *};
use alloc::{vec, vec::Vec};
use dross_rt::protocol::{
    frame::{Frame, Header},
    schema as s,
};

/// A network to save: management connections only. The passphrase is erased
/// on drop and never appears in Debug output or any reply.
#[derive(PartialEq, Eq)]
pub struct NetworkRequest {
    pub security: Security,
    pub ssid: Vec<u8>,
    secret: Vec<u8>,
}
impl NetworkRequest {
    pub fn new(security: Security, ssid: &[u8], secret: &[u8]) -> Result<Self> {
        let valid = match security {
            Security::Open => secret.is_empty(),
            Security::Wpa2PersonalCcmp => (8..=63).contains(&secret.len()) && !secret.contains(&0),
            _ => false,
        };
        if ssid.is_empty() || ssid.len() > 32 || !valid {
            return Err(Error::Malformed);
        }
        Ok(Self { security, ssid: ssid.to_vec(), secret: secret.to_vec() })
    }
    pub fn secret(&self) -> &[u8] {
        &self.secret
    }
}
impl core::fmt::Debug for NetworkRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "NetworkRequest {{ security: {:?}, ssid: {} bytes }}", self.security, self.ssid.len())
    }
}
impl Drop for NetworkRequest {
    fn drop(&mut self) {
        for b in self.secret.iter_mut() {
            unsafe { core::ptr::write_volatile(b, 0) }
        }
    }
}
/// A saved network as listed: never its secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedNetwork {
    pub id: ProfileId,
    pub security: Security,
    pub ssid: Ssid,
}
pub const MAX_SAVED: usize = MAX_PROFILES;

#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Describe,
    Status,
    Scan(ScanRequest),
    Join(ProfileId),
    Disconnect,
    SetRadio(bool),
    SaveNetwork(NetworkRequest),
    ListNetworks,
    ForgetNetwork(ProfileId),
}
impl Request {
    pub fn ordinal(&self) -> u32 {
        match self {
            Self::Describe => s::WIFI_CONTROL_DESCRIBE,
            Self::Status => s::WIFI_CONTROL_STATUS,
            Self::Scan(_) => s::WIFI_CONTROL_SCAN,
            Self::Join(_) => s::WIFI_CONTROL_JOIN,
            Self::Disconnect => s::WIFI_CONTROL_DISCONNECT,
            Self::SetRadio(_) => s::WIFI_CONTROL_SET_RADIO,
            Self::SaveNetwork(_) => s::WIFI_CONTROL_SAVE_NETWORK,
            Self::ListNetworks => s::WIFI_CONTROL_LIST_NETWORKS,
            Self::ForgetNetwork(_) => s::WIFI_CONTROL_FORGET_NETWORK,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct RequestPacket {
    pub request_id: u64,
    pub request: Request,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Describe(Description),
    Status(Status),
    Scan(ScanPage),
    Saved(ProfileId),
    Networks(Vec<SavedNetwork>),
    Forgotten,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyPacket {
    pub request_id: u64,
    pub ordinal: u32,
    pub result: Result<Reply>,
}

fn frame(bytes: &[u8], handles: usize, kind: u16) -> Result<Frame<'_>> {
    let frame = Frame::parse(bytes, handles).map_err(|_| Error::Malformed)?;
    if !frame
        .header
        .supported(s::PROTOCOL_WIFI_CONTROL, s::MAJOR_WIFI_CONTROL)
    {
        return Err(Error::Unsupported);
    }
    if frame.header.kind != kind || handles != 0 {
        return Err(Error::Malformed);
    }
    Ok(frame)
}
fn packet(kind: u16, ordinal: u32, request_id: u64, body: &[u8]) -> Result<Vec<u8>> {
    let header = Header::new(
        s::PROTOCOL_WIFI_CONTROL,
        s::MAJOR_WIFI_CONTROL,
        kind,
        ordinal,
        request_id,
        body.len(),
        0,
    )
    .map_err(|_| Error::Malformed)?;
    let mut bytes = vec![0; 32 + body.len()];
    header.encode(&mut bytes).map_err(|_| Error::Malformed)?;
    bytes[32..].copy_from_slice(body);
    Ok(bytes)
}
pub fn encode_request(value: &RequestPacket) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    match &value.request {
        Request::Describe | Request::Status | Request::Disconnect | Request::ListNetworks => (),
        Request::Join(id) | Request::ForgetNetwork(id) => body.extend_from_slice(&id.get().to_le_bytes()),
        Request::SaveNetwork(n) => {
            body.extend_from_slice(&[security_code(n.security)?, n.ssid.len() as u8, n.secret.len() as u8, 0]);
            let mut ssid = [0u8; 32];
            ssid[..n.ssid.len()].copy_from_slice(&n.ssid);
            body.extend_from_slice(&ssid);
            let mut secret = [0u8; 128];
            secret[..n.secret.len()].copy_from_slice(&n.secret);
            body.extend_from_slice(&secret);
            secret.fill(0);
        }
        Request::SetRadio(enabled) => body.extend_from_slice(&[*enabled as u8, 0, 0, 0]),
        Request::Scan(request) => {
            request.validate()?;
            body.extend_from_slice(&request.generation.to_le_bytes());
            body.extend_from_slice(&request.cursor.to_le_bytes());
            body.extend_from_slice(&[0; 6]);
        }
    }
    packet(
        s::KIND_REQUEST,
        value.request.ordinal(),
        value.request_id,
        &body,
    )
}
pub fn decode_request(bytes: &[u8], handles: usize) -> Result<RequestPacket> {
    let f = frame(bytes, handles, s::KIND_REQUEST)?;
    let b = f.body;
    let request = match f.header.ordinal {
        s::WIFI_CONTROL_LIST_NETWORKS if b.is_empty() => Request::ListNetworks,
        s::WIFI_CONTROL_FORGET_NETWORK if b.len() == 8 => Request::ForgetNetwork(ProfileId::new(u64le(b, 0))?),
        s::WIFI_CONTROL_SAVE_NETWORK if b.len() == 164 && b[3] == 0 => {
            let (ssid_len, secret_len) = (b[1] as usize, b[2] as usize);
            if ssid_len > 32 || secret_len > 128 || !zero(&b[4 + ssid_len..36]) || !zero(&b[36 + secret_len..164]) {
                return Err(Error::Malformed);
            }
            Request::SaveNetwork(NetworkRequest::new(security_from(b[0])?, &b[4..4 + ssid_len], &b[36..36 + secret_len])?)
        }
        s::WIFI_CONTROL_DESCRIBE if b.is_empty() => Request::Describe,
        s::WIFI_CONTROL_STATUS if b.is_empty() => Request::Status,
        s::WIFI_CONTROL_DISCONNECT if b.is_empty() => Request::Disconnect,
        s::WIFI_CONTROL_JOIN if b.len() == 8 => Request::Join(ProfileId::new(u64le(b, 0))?),
        s::WIFI_CONTROL_SET_RADIO if b.len() == 4 && b[0] <= 1 && zero(&b[1..]) => {
            Request::SetRadio(b[0] == 1)
        }
        s::WIFI_CONTROL_SCAN if b.len() == 16 && zero(&b[10..]) => Request::Scan(
            ScanRequest {
                generation: u64le(b, 0),
                cursor: u16le(b, 8),
            }
            .validate()?,
        ),
        0..=8 => return Err(Error::Malformed),
        _ => return Err(Error::Unsupported),
    };
    Ok(RequestPacket {
        request_id: f.header.request_id,
        request,
    })
}

pub fn encode_reply(value: &ReplyPacket) -> Result<Vec<u8>> {
    if value.ordinal > s::WIFI_CONTROL_FORGET_NETWORK && value.result.is_ok() {
        return Err(Error::Unsupported);
    }
    let mut body = Vec::new();
    match &value.result {
        Err(error) => body.extend_from_slice(&error_code(*error).to_le_bytes()),
        Ok(reply) => {
            body.extend_from_slice(&s::STATUS_OK.to_le_bytes());
            match (value.ordinal, reply) {
                (s::WIFI_CONTROL_DESCRIBE, Reply::Describe(value)) => {
                    validate_description(*value)?;
                    body.extend_from_slice(&[value.backend as u8, value.readiness as u8, 0, 0]);
                    body.extend_from_slice(&value.operations.to_le_bytes());
                    body.extend_from_slice(&value.security.to_le_bytes());
                }
                (
                    s::WIFI_CONTROL_STATUS
                    | s::WIFI_CONTROL_JOIN
                    | s::WIFI_CONTROL_DISCONNECT
                    | s::WIFI_CONTROL_SET_RADIO,
                    Reply::Status(value),
                ) => body.extend_from_slice(&encode_status(value)?),
                (s::WIFI_CONTROL_SCAN, Reply::Scan(value)) => {
                    if value.generation == 0
                        || value.entries.len() > MAX_SCAN_PAGE
                        || value
                            .next_cursor
                            .is_some_and(|v| v as usize >= MAX_SCAN_ENTRIES)
                    {
                        return Err(Error::Malformed);
                    }
                    body.extend_from_slice(&value.generation.to_le_bytes());
                    body.extend_from_slice(&[value.state as u8, 0]);
                    body.extend_from_slice(&value.next_cursor.unwrap_or(u16::MAX).to_le_bytes());
                    body.extend_from_slice(&(value.entries.len() as u16).to_le_bytes());
                    body.extend_from_slice(&[0; 2]);
                    for bss in &value.entries {
                        body.extend_from_slice(&encode_bss(bss)?);
                    }
                }
                (s::WIFI_CONTROL_SAVE_NETWORK, Reply::Saved(id)) => body.extend_from_slice(&id.get().to_le_bytes()),
                (s::WIFI_CONTROL_FORGET_NETWORK, Reply::Forgotten) => {}
                (s::WIFI_CONTROL_LIST_NETWORKS, Reply::Networks(list)) => {
                    if list.len() > MAX_SAVED {
                        return Err(Error::Malformed);
                    }
                    body.extend_from_slice(&(list.len() as u16).to_le_bytes());
                    body.extend_from_slice(&[0; 6]);
                    for n in list {
                        body.extend_from_slice(&n.id.get().to_le_bytes());
                        body.extend_from_slice(&[security_code(n.security)?, n.ssid.len() as u8, 0, 0, 0, 0, 0, 0]);
                        let mut ssid = [0u8; 32];
                        ssid[..n.ssid.len()].copy_from_slice(n.ssid.as_bytes());
                        body.extend_from_slice(&ssid);
                    }
                }
                _ => return Err(Error::Malformed),
            }
        }
    }
    packet(s::KIND_REPLY, value.ordinal, value.request_id, &body)
}
pub fn decode_reply(bytes: &[u8], handles: usize) -> Result<ReplyPacket> {
    let f = frame(bytes, handles, s::KIND_REPLY)?;
    let code = i32::from_le_bytes(f.body.get(..4).ok_or(Error::Malformed)?.try_into().unwrap());
    let b = &f.body[4..];
    let result = if code != s::STATUS_OK {
        if !b.is_empty() {
            return Err(Error::Malformed);
        }
        Err(decode_error(code)?)
    } else {
        if f.header.ordinal > s::WIFI_CONTROL_FORGET_NETWORK {
            return Err(Error::Unsupported);
        }
        Ok(match f.header.ordinal {
            s::WIFI_CONTROL_SAVE_NETWORK if b.len() == 8 => Reply::Saved(ProfileId::new(u64le(b, 0))?),
            s::WIFI_CONTROL_FORGET_NETWORK if b.is_empty() => Reply::Forgotten,
            s::WIFI_CONTROL_LIST_NETWORKS if b.len() >= 8 && zero(&b[2..8]) => {
                let count = u16le(b, 0) as usize;
                if count > MAX_SAVED || b.len() != 8 + 48 * count {
                    return Err(Error::Malformed);
                }
                let mut list = Vec::with_capacity(count);
                for e in b[8..].chunks_exact(48) {
                    let len = e[9] as usize;
                    if len == 0 || len > 32 || !zero(&e[10..16]) || !zero(&e[16 + len..48]) {
                        return Err(Error::Malformed);
                    }
                    list.push(SavedNetwork {
                        id: ProfileId::new(u64le(e, 0))?,
                        security: security_from(e[8])?,
                        ssid: Ssid::new(&e[16..16 + len])?,
                    });
                }
                Reply::Networks(list)
            }
            s::WIFI_CONTROL_DESCRIBE if b.len() == 12 && zero(&b[2..4]) => {
                let value = Description {
                    backend: match b[0] {
                        1 => BackendKind::Rtl8822ce,
                        2 => BackendKind::AppleBrcmfmac,
                        3 => BackendKind::QualcommWcn3990,
                        _ => return Err(Error::Malformed),
                    },
                    readiness: match b[1] {
                        0 => Readiness::Unavailable,
                        1 => Readiness::Ready,
                        2 => Readiness::Uncertain,
                        _ => return Err(Error::Malformed),
                    },
                    operations: u32le(b, 4),
                    security: u32le(b, 8),
                };
                validate_description(value)?;
                Reply::Describe(value)
            }
            s::WIFI_CONTROL_STATUS
            | s::WIFI_CONTROL_JOIN
            | s::WIFI_CONTROL_DISCONNECT
            | s::WIFI_CONTROL_SET_RADIO => Reply::Status(decode_status(b)?),
            s::WIFI_CONTROL_SCAN if b.len() >= 16 && b[9] == 0 && zero(&b[14..16]) => {
                let count = u16le(b, 12) as usize;
                if u64le(b, 0) == 0
                    || count > MAX_SCAN_PAGE
                    || b.len() != 16 + 48 * count
                    || (u16le(b, 10) != u16::MAX && u16le(b, 10) as usize >= MAX_SCAN_ENTRIES)
                {
                    return Err(Error::Malformed);
                }
                let mut entries = Vec::with_capacity(count);
                for bytes in b[16..].chunks_exact(48) {
                    entries.push(decode_bss(bytes)?);
                }
                Reply::Scan(ScanPage {
                    generation: u64le(b, 0),
                    state: scan_state(b[8])?,
                    next_cursor: match u16le(b, 10) {
                        u16::MAX => None,
                        v => Some(v),
                    },
                    entries,
                })
            }
            _ => return Err(Error::Malformed),
        })
    };
    Ok(ReplyPacket {
        request_id: f.header.request_id,
        ordinal: f.header.ordinal,
        result,
    })
}

fn security_code(value: Security) -> Result<u8> {
    match value {
        Security::Open => Ok(1),
        Security::Wpa2PersonalCcmp => Ok(2),
        _ => Err(Error::Unsupported),
    }
}
fn security_from(code: u8) -> Result<Security> {
    match code {
        1 => Ok(Security::Open),
        2 => Ok(Security::Wpa2PersonalCcmp),
        _ => Err(Error::Unsupported),
    }
}

fn validate_description(value: Description) -> Result<()> {
    if value.operations & !capability::ALL != 0
        || value.security & !(capability::OPEN | capability::WPA2_PERSONAL_CCMP) != 0
    {
        return Err(Error::Malformed);
    }
    Ok(())
}
fn encode_status(value: &Status) -> Result<[u8; 64]> {
    if value.bssid.is_some_and(|v| !valid_bssid(v))
        || value.frequency_mhz == Some(0)
        || (value.link == Link::Authorized && (value.bssid.is_none() || value.radio != Radio::On))
    {
        return Err(Error::Malformed);
    }
    let mut b = [0; 64];
    b[0] = value.radio as u8;
    b[1] = value.link as u8;
    b[2] = value.scan as u8;
    b[3] = (value.profile.is_some() as u8)
        | ((value.bssid.is_some() as u8) << 1)
        | ((value.frequency_mhz.is_some() as u8) << 2)
        | ((value.signal_dbm.is_some() as u8) << 3);
    b[4..12].copy_from_slice(&value.profile.map_or(0, ProfileId::get).to_le_bytes());
    b[12..20].copy_from_slice(&value.scan_generation.to_le_bytes());
    b[20..26].copy_from_slice(&value.bssid.unwrap_or([0; 6]));
    b[26..28].copy_from_slice(&value.frequency_mhz.unwrap_or(0).to_le_bytes());
    b[28..30].copy_from_slice(&value.signal_dbm.unwrap_or(0).to_le_bytes());
    b[30] = value.ssid.len;
    b[32..64].copy_from_slice(&value.ssid.bytes);
    Ok(b)
}
fn decode_status(b: &[u8]) -> Result<Status> {
    if b.len() != 64
        || b[3] & !15 != 0
        || b[31] != 0
        || b[30] > 32
        || !zero(&b[32 + b[30] as usize..64])
    {
        return Err(Error::Malformed);
    }
    let flags = b[3];
    if (flags & 1 == 0 && u64le(b, 4) != 0)
        || (flags & 2 == 0 && !zero(&b[20..26]))
        || (flags & 4 == 0 && u16le(b, 26) != 0)
        || (flags & 8 == 0 && u16le(b, 28) != 0)
    {
        return Err(Error::Malformed);
    }
    let value = Status {
        radio: match b[0] {
            0 => Radio::Unknown,
            1 => Radio::Off,
            2 => Radio::On,
            _ => return Err(Error::Malformed),
        },
        link: match b[1] {
            0 => Link::Down,
            1 => Link::Associating,
            2 => Link::Authenticating,
            3 => Link::Authorized,
            4 => Link::Unknown,
            _ => return Err(Error::Malformed),
        },
        scan: scan_state(b[2])?,
        profile: if flags & 1 != 0 {
            Some(ProfileId::new(u64le(b, 4))?)
        } else {
            None
        },
        bssid: if flags & 2 != 0 {
            Some(b[20..26].try_into().unwrap())
        } else {
            None
        },
        frequency_mhz: if flags & 4 != 0 {
            Some(u16le(b, 26))
        } else {
            None
        },
        signal_dbm: if flags & 8 != 0 {
            Some(u16le(b, 28) as i16)
        } else {
            None
        },
        scan_generation: u64le(b, 12),
        ssid: Ssid::new(&b[32..32 + b[30] as usize])?,
    };
    encode_status(&value)?;
    Ok(value)
}
fn encode_bss(value: &Bss) -> Result<[u8; 48]> {
    if !valid_bssid(value.bssid) || value.frequency_mhz == 0 {
        return Err(Error::Malformed);
    }
    let mut b = [0; 48];
    b[..6].copy_from_slice(&value.bssid);
    b[6] = value.ssid.len;
    b[7] = value.security as u8;
    b[8..10].copy_from_slice(&value.frequency_mhz.to_le_bytes());
    b[10..12].copy_from_slice(&value.signal_dbm.to_le_bytes());
    b[12..44].copy_from_slice(&value.ssid.bytes);
    Ok(b)
}
fn decode_bss(b: &[u8]) -> Result<Bss> {
    if b.len() != 48 || b[6] > 32 || !zero(&b[12 + b[6] as usize..44]) || !zero(&b[44..]) {
        return Err(Error::Malformed);
    }
    let value = Bss {
        bssid: b[..6].try_into().unwrap(),
        ssid: Ssid::new(&b[12..12 + b[6] as usize])?,
        frequency_mhz: u16le(b, 8),
        signal_dbm: u16le(b, 10) as i16,
        security: match b[7] {
            0 => Security::Unknown,
            1 => Security::Open,
            2 => Security::Wpa2PersonalCcmp,
            3 => Security::OtherProtected,
            _ => return Err(Error::Malformed),
        },
    };
    encode_bss(&value)?;
    Ok(value)
}
fn scan_state(value: u8) -> Result<ScanState> {
    match value {
        0 => Ok(ScanState::Idle),
        1 => Ok(ScanState::Running),
        2 => Ok(ScanState::Complete),
        3 => Ok(ScanState::Failed),
        _ => Err(Error::Malformed),
    }
}
fn zero(b: &[u8]) -> bool {
    b.iter().all(|v| *v == 0)
}
fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}
fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn u64le(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn error_code(value: Error) -> i32 {
    match value {
        Error::Unsupported => s::STATUS_UNSUPPORTED,
        Error::Denied => s::STATUS_DENIED,
        Error::Unavailable => s::STATUS_UNAVAILABLE,
        Error::Limit => s::STATUS_LIMIT,
        Error::Malformed => s::STATUS_MALFORMED,
        Error::BadState => s::STATUS_BAD_STATE,
        Error::TimedOut => s::STATUS_TIMED_OUT,
        Error::WouldBlock => s::STATUS_WOULD_BLOCK,
    }
}
fn decode_error(value: i32) -> Result<Error> {
    match value {
        s::STATUS_UNSUPPORTED => Ok(Error::Unsupported),
        s::STATUS_DENIED => Ok(Error::Denied),
        s::STATUS_UNAVAILABLE => Ok(Error::Unavailable),
        s::STATUS_LIMIT => Ok(Error::Limit),
        s::STATUS_MALFORMED => Ok(Error::Malformed),
        s::STATUS_BAD_STATE => Ok(Error::BadState),
        s::STATUS_TIMED_OUT => Ok(Error::TimedOut),
        s::STATUS_WOULD_BLOCK => Ok(Error::WouldBlock),
        _ => Err(Error::Malformed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_request_shapes_are_exact_and_join_cannot_transport_credentials_or_handles() {
        for request in [
            Request::Describe,
            Request::Status,
            Request::Scan(ScanRequest {
                generation: 0,
                cursor: 0,
            }),
            Request::Join(ProfileId::new(7).unwrap()),
            Request::Disconnect,
            Request::SetRadio(false),
        ] {
            let packet = RequestPacket {
                request_id: 23,
                request,
            };
            let encoded = encode_request(&packet).unwrap();
            assert_eq!(decode_request(&encoded, 0), Ok(packet));
            for end in 0..encoded.len() {
                assert!(decode_request(&encoded[..end], 0).is_err());
            }
            assert!(decode_request(&encoded, 1).is_err());
            let mut extended = encoded.clone();
            extended.push(0);
            assert!(decode_request(&extended, 0).is_err());
        }
        // Saving a network: the secret survives the round trip but never Debug.
        let save = RequestPacket {
            request_id: 9,
            request: Request::SaveNetwork(NetworkRequest::new(Security::Wpa2PersonalCcmp, b"home", b"password1").unwrap()),
        };
        let encoded = encode_request(&save).unwrap();
        assert_eq!(encoded.len(), 32 + 164);
        let back = decode_request(&encoded, 0).unwrap();
        let Request::SaveNetwork(n) = &back.request else { panic!() };
        assert_eq!((n.ssid.as_slice(), n.secret()), (&b"home"[..], &b"password1"[..]));
        assert!(!alloc::format!("{back:?}").contains("password1"));
        assert!(NetworkRequest::new(Security::Wpa2PersonalCcmp, b"home", b"short").is_err());
        assert!(NetworkRequest::new(Security::Open, b"home", b"x").is_err());
        let list = ReplyPacket {
            request_id: 9,
            ordinal: s::WIFI_CONTROL_LIST_NETWORKS,
            result: Ok(Reply::Networks(alloc::vec![SavedNetwork {
                id: ProfileId::new(3).unwrap(),
                security: Security::Open,
                ssid: Ssid::new(b"cafe").unwrap(),
            }])),
        };
        assert_eq!(decode_reply(&encode_reply(&list).unwrap(), 0), Ok(list));
        let mut join = encode_request(&RequestPacket {
            request_id: 1,
            request: Request::Join(ProfileId::new(7).unwrap()),
        })
        .unwrap();
        assert_eq!(join.len(), 40);
        assert_eq!(&join[..4], b"WFCT");
        join[12..16].copy_from_slice(&16u32.to_le_bytes());
        join.extend_from_slice(b"password");
        assert_eq!(decode_request(&join, 0), Err(Error::Malformed));
    }
    #[test]
    fn reply_enforces_correlation_shape_bounds_canonical_fields_and_authorization_claims() {
        let mut value = Status {
            radio: Radio::On,
            link: Link::Authenticating,
            profile: Some(ProfileId::new(4).unwrap()),
            bssid: Some([2, 3, 4, 5, 6, 7]),
            ssid: Ssid::new(b"test").unwrap(),
            frequency_mhz: Some(5240),
            signal_dbm: Some(-42),
            scan_generation: 3,
            scan: ScanState::Running,
        };
        let packet = ReplyPacket {
            request_id: 8,
            ordinal: s::WIFI_CONTROL_STATUS,
            result: Ok(Reply::Status(value)),
        };
        let bytes = encode_reply(&packet).unwrap();
        assert_eq!(decode_reply(&bytes, 0), Ok(packet));
        for offset in [31 + 36, 32 + 4 + 3, 32 + 4 + 30] {
            let mut bad = bytes.clone();
            bad[offset] = 255;
            assert!(decode_reply(&bad, 0).is_err());
        }
        value.link = Link::Authorized;
        value.radio = Radio::Off;
        assert!(
            encode_reply(&ReplyPacket {
                request_id: 8,
                ordinal: s::WIFI_CONTROL_STATUS,
                result: Ok(Reply::Status(value))
            })
            .is_err()
        );
        let page = ScanPage {
            generation: 2,
            state: ScanState::Complete,
            next_cursor: None,
            entries: vec![Bss {
                bssid: [2, 0, 0, 0, 0, 1],
                ssid: Ssid::new(b"hidden?").unwrap(),
                frequency_mhz: 2412,
                signal_dbm: -60,
                security: Security::OtherProtected,
            }],
        };
        let packet = ReplyPacket {
            request_id: 9,
            ordinal: s::WIFI_CONTROL_SCAN,
            result: Ok(Reply::Scan(page)),
        };
        assert_eq!(decode_reply(&encode_reply(&packet).unwrap(), 0), Ok(packet));
        let error = ReplyPacket {
            request_id: 10,
            ordinal: s::WIFI_CONTROL_JOIN,
            result: Err(Error::Denied),
        };
        assert_eq!(decode_reply(&encode_reply(&error).unwrap(), 0), Ok(error));
        let unknown = ReplyPacket {
            request_id: 11,
            ordinal: 0x1000,
            result: Err(Error::Unsupported),
        };
        assert_eq!(
            decode_reply(&encode_reply(&unknown).unwrap(), 0),
            Ok(unknown)
        );
        assert!(
            encode_request(&RequestPacket {
                request_id: 0,
                request: Request::Status
            })
            .is_err()
        );
    }
}
