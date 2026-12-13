//! BTCT/OSCP v1. No handle crosses this channel, and no key ever does.
use crate::*;
use alloc::{vec, vec::Vec};
use dross_rt::protocol::{
    frame::{Frame, Header},
    schema as s,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Describe,
    Status,
    Discover(DiscoverRequest),
    Pair(DeviceId),
    Pairing,
    Confirm(bool),
    Connect(DeviceId),
    Disconnect(DeviceId),
    SetPower(bool),
    ListDevices,
    Forget(DeviceId),
}
impl Request {
    pub fn ordinal(&self) -> u32 {
        match self {
            Self::Describe => s::BLUETOOTH_CONTROL_DESCRIBE,
            Self::Status => s::BLUETOOTH_CONTROL_STATUS,
            Self::Discover(_) => s::BLUETOOTH_CONTROL_DISCOVER,
            Self::Pair(_) => s::BLUETOOTH_CONTROL_PAIR,
            Self::Pairing => s::BLUETOOTH_CONTROL_PAIRING,
            Self::Confirm(_) => s::BLUETOOTH_CONTROL_CONFIRM,
            Self::Connect(_) => s::BLUETOOTH_CONTROL_CONNECT,
            Self::Disconnect(_) => s::BLUETOOTH_CONTROL_DISCONNECT,
            Self::SetPower(_) => s::BLUETOOTH_CONTROL_SET_POWER,
            Self::ListDevices => s::BLUETOOTH_CONTROL_LIST_DEVICES,
            Self::Forget(_) => s::BLUETOOTH_CONTROL_FORGET,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestPacket {
    pub request_id: u64,
    pub request: Request,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Describe(Description),
    Status(Status),
    Discover(DiscoveryPage),
    Pairing(Pairing),
    Devices(Vec<Device>),
    Forgotten,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyPacket {
    pub request_id: u64,
    pub ordinal: u32,
    pub result: Result<Reply>,
}

pub(crate) const DEVICE_BYTES: usize = 64;
const LAST: u32 = s::BLUETOOTH_CONTROL_FORGET;

fn zero(b: &[u8]) -> bool {
    b.iter().all(|&x| x == 0)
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

fn frame(bytes: &[u8], handles: usize, kind: u16) -> Result<Frame<'_>> {
    let frame = Frame::parse(bytes, handles).map_err(|_| Error::Malformed)?;
    if !frame.header.supported(s::PROTOCOL_BLUETOOTH_CONTROL, s::MAJOR_BLUETOOTH_CONTROL) {
        return Err(Error::Unsupported);
    }
    if frame.header.kind != kind || handles != 0 {
        return Err(Error::Malformed);
    }
    Ok(frame)
}
fn packet(kind: u16, ordinal: u32, request_id: u64, body: &[u8]) -> Result<Vec<u8>> {
    let header = Header::new(s::PROTOCOL_BLUETOOTH_CONTROL, s::MAJOR_BLUETOOTH_CONTROL, kind, ordinal, request_id, body.len(), 0)
        .map_err(|_| Error::Malformed)?;
    let mut bytes = vec![0; 32 + body.len()];
    header.encode(&mut bytes).map_err(|_| Error::Malformed)?;
    bytes[32..].copy_from_slice(body);
    Ok(bytes)
}

fn encode_id(id: &DeviceId) -> Result<[u8; 8]> {
    let valid = match id.transport {
        Transport::Le => id.address_type <= 3,
        Transport::Classic => id.address_type == 0,
    };
    if !valid {
        return Err(Error::Malformed);
    }
    let mut out = [0; 8];
    out[..6].copy_from_slice(&id.address);
    out[6] = id.address_type;
    out[7] = id.transport as u8;
    Ok(out)
}
fn decode_id(b: &[u8]) -> Result<DeviceId> {
    let transport = match b[7] {
        1 => Transport::Le,
        2 => Transport::Classic,
        _ => return Err(Error::Malformed),
    };
    let id = DeviceId { transport, address_type: b[6], address: b[..6].try_into().unwrap() };
    encode_id(&id)?;
    Ok(id)
}
pub(crate) fn encode_device(d: &Device) -> Result<[u8; DEVICE_BYTES]> {
    if d.flags & !flag::ALL != 0 || d.class >> 24 != 0 || d.rssi.is_some_and(|r| !(-127..=20).contains(&r)) {
        return Err(Error::Malformed);
    }
    let mut out = [0; DEVICE_BYTES];
    out[..8].copy_from_slice(&encode_id(&d.id)?);
    out[8] = d.flags;
    out[9] = d.rssi.unwrap_or(127) as u8;
    out[10..12].copy_from_slice(&d.appearance.to_le_bytes());
    out[12..16].copy_from_slice(&d.class.to_le_bytes());
    out[16] = d.name.as_str().len() as u8;
    out[20..20 + d.name.as_str().len()].copy_from_slice(d.name.as_str().as_bytes());
    Ok(out)
}
pub(crate) fn decode_device(b: &[u8]) -> Result<Device> {
    let len = b[16] as usize;
    if len > MAX_NAME || !zero(&b[17..20]) || !zero(&b[20 + len..]) || b[8] & !flag::ALL != 0 || b[15] != 0 {
        return Err(Error::Malformed);
    }
    let text = core::str::from_utf8(&b[20..20 + len]).map_err(|_| Error::Malformed)?;
    let rssi = b[9] as i8;
    if rssi != 127 && !(-127..=20).contains(&rssi) {
        return Err(Error::Malformed);
    }
    Ok(Device {
        id: decode_id(&b[..8])?,
        flags: b[8],
        rssi: (rssi != 127).then_some(rssi),
        appearance: u16le(b, 10),
        class: u32le(b, 12),
        name: Name::new(text),
    })
}
fn encode_status(v: &Status) -> [u8; 24] {
    let mut out = [0; 24];
    out[0] = v.power as u8;
    out[1] = v.discovery as u8;
    out[2] = v.pairing as u8;
    out[3] = v.address.is_some() as u8;
    out[4..12].copy_from_slice(&v.generation.to_le_bytes());
    out[12..18].copy_from_slice(&v.address.unwrap_or([0; 6]));
    out[18] = v.paired;
    out[19] = v.connected;
    out
}
fn discovery_state(b: u8) -> Result<DiscoveryState> {
    Ok(match b {
        0 => DiscoveryState::Idle,
        1 => DiscoveryState::Running,
        2 => DiscoveryState::Complete,
        3 => DiscoveryState::Failed,
        _ => return Err(Error::Malformed),
    })
}
fn pairing_state(b: u8) -> Result<PairingState> {
    Ok(match b {
        0 => PairingState::Idle,
        1 => PairingState::InProgress,
        2 => PairingState::DisplayPasskey,
        3 => PairingState::ConfirmPasskey,
        4 => PairingState::Paired,
        5 => PairingState::Failed,
        _ => return Err(Error::Malformed),
    })
}
fn decode_status(b: &[u8]) -> Result<Status> {
    if b.len() != 24 || b[3] > 1 || !zero(&b[20..]) || (b[3] == 0 && !zero(&b[12..18])) {
        return Err(Error::Malformed);
    }
    Ok(Status {
        power: match b[0] {
            0 => Power::Unknown,
            1 => Power::Off,
            2 => Power::On,
            _ => return Err(Error::Malformed),
        },
        discovery: discovery_state(b[1])?,
        pairing: pairing_state(b[2])?,
        generation: u64le(b, 4),
        address: (b[3] == 1).then(|| b[12..18].try_into().unwrap()),
        paired: b[18],
        connected: b[19],
    })
}
fn passkey_shown(state: PairingState) -> bool {
    matches!(state, PairingState::DisplayPasskey | PairingState::ConfirmPasskey)
}
fn encode_pairing(v: &Pairing) -> Result<[u8; 16]> {
    if v.passkey.is_some() != passkey_shown(v.state)
        || v.passkey.is_some_and(|p| p > 999_999)
        || (v.state == PairingState::Idle) != v.device.is_none()
    {
        return Err(Error::Malformed);
    }
    let mut out = [0; 16];
    out[0] = v.state as u8;
    out[1] = v.device.is_some() as u8 | (v.passkey.is_some() as u8) << 1;
    out[4..8].copy_from_slice(&v.passkey.unwrap_or(0).to_le_bytes());
    if let Some(id) = &v.device {
        out[8..].copy_from_slice(&encode_id(id)?);
    }
    Ok(out)
}
fn decode_pairing(b: &[u8]) -> Result<Pairing> {
    if b.len() != 16 || b[1] > 3 || !zero(&b[2..4]) {
        return Err(Error::Malformed);
    }
    let value = Pairing {
        state: pairing_state(b[0])?,
        device: if b[1] & 1 != 0 { Some(decode_id(&b[8..])?) } else { None },
        passkey: (b[1] & 2 != 0).then(|| u32le(b, 4)),
    };
    if (b[1] & 1 == 0 && !zero(&b[8..])) || (b[1] & 2 == 0 && !zero(&b[4..8])) {
        return Err(Error::Malformed);
    }
    encode_pairing(&value)?;
    Ok(value)
}

pub fn encode_request(value: &RequestPacket) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    match &value.request {
        Request::Describe | Request::Status | Request::Pairing | Request::ListDevices => (),
        Request::Pair(id) | Request::Connect(id) | Request::Disconnect(id) | Request::Forget(id) => {
            body.extend_from_slice(&encode_id(id)?)
        }
        Request::Confirm(flag) | Request::SetPower(flag) => body.extend_from_slice(&[*flag as u8, 0, 0, 0]),
        Request::Discover(request) => {
            request.validate()?;
            body.extend_from_slice(&request.generation.to_le_bytes());
            body.extend_from_slice(&request.cursor.to_le_bytes());
            body.extend_from_slice(&[0; 6]);
        }
    }
    packet(s::KIND_REQUEST, value.request.ordinal(), value.request_id, &body)
}
pub fn decode_request(bytes: &[u8], handles: usize) -> Result<RequestPacket> {
    let f = frame(bytes, handles, s::KIND_REQUEST)?;
    let b = f.body;
    let flag = || b.len() == 4 && b[0] <= 1 && zero(&b[1..]);
    let request = match f.header.ordinal {
        s::BLUETOOTH_CONTROL_DESCRIBE if b.is_empty() => Request::Describe,
        s::BLUETOOTH_CONTROL_STATUS if b.is_empty() => Request::Status,
        s::BLUETOOTH_CONTROL_PAIRING if b.is_empty() => Request::Pairing,
        s::BLUETOOTH_CONTROL_LIST_DEVICES if b.is_empty() => Request::ListDevices,
        s::BLUETOOTH_CONTROL_PAIR if b.len() == 8 => Request::Pair(decode_id(b)?),
        s::BLUETOOTH_CONTROL_CONNECT if b.len() == 8 => Request::Connect(decode_id(b)?),
        s::BLUETOOTH_CONTROL_DISCONNECT if b.len() == 8 => Request::Disconnect(decode_id(b)?),
        s::BLUETOOTH_CONTROL_FORGET if b.len() == 8 => Request::Forget(decode_id(b)?),
        s::BLUETOOTH_CONTROL_CONFIRM if flag() => Request::Confirm(b[0] == 1),
        s::BLUETOOTH_CONTROL_SET_POWER if flag() => Request::SetPower(b[0] == 1),
        s::BLUETOOTH_CONTROL_DISCOVER if b.len() == 16 && zero(&b[10..]) => {
            Request::Discover(DiscoverRequest { generation: u64le(b, 0), cursor: u16le(b, 8) }.validate()?)
        }
        0..=LAST => return Err(Error::Malformed),
        _ => return Err(Error::Unsupported),
    };
    Ok(RequestPacket { request_id: f.header.request_id, request })
}

fn validate_description(v: Description) -> Result<()> {
    let ready = v.readiness == Readiness::Ready;
    if v.operations & !operation::ALL != 0 || v.transports & !transports::ALL != 0 || (!ready && v.operations != 0) {
        return Err(Error::Malformed);
    }
    Ok(())
}

pub fn encode_reply(value: &ReplyPacket) -> Result<Vec<u8>> {
    if value.ordinal > LAST && value.result.is_ok() {
        return Err(Error::Unsupported);
    }
    let mut body = Vec::new();
    match &value.result {
        Err(error) => body.extend_from_slice(&error_code(*error).to_le_bytes()),
        Ok(reply) => {
            body.extend_from_slice(&s::STATUS_OK.to_le_bytes());
            match (value.ordinal, reply) {
                (s::BLUETOOTH_CONTROL_DESCRIBE, Reply::Describe(v)) => {
                    validate_description(*v)?;
                    body.extend_from_slice(&[v.backend as u8, v.readiness as u8, 0, 0]);
                    body.extend_from_slice(&v.operations.to_le_bytes());
                    body.extend_from_slice(&v.transports.to_le_bytes());
                }
                (
                    s::BLUETOOTH_CONTROL_STATUS
                    | s::BLUETOOTH_CONTROL_CONNECT
                    | s::BLUETOOTH_CONTROL_DISCONNECT
                    | s::BLUETOOTH_CONTROL_SET_POWER,
                    Reply::Status(v),
                ) => body.extend_from_slice(&encode_status(v)),
                (s::BLUETOOTH_CONTROL_PAIR | s::BLUETOOTH_CONTROL_PAIRING | s::BLUETOOTH_CONTROL_CONFIRM, Reply::Pairing(v)) => {
                    body.extend_from_slice(&encode_pairing(v)?)
                }
                (s::BLUETOOTH_CONTROL_DISCOVER, Reply::Discover(v)) => {
                    if v.generation == 0 || v.entries.len() > MAX_PAGE || v.next_cursor.is_some_and(|c| c as usize >= MAX_DISCOVERED) {
                        return Err(Error::Malformed);
                    }
                    body.extend_from_slice(&v.generation.to_le_bytes());
                    body.extend_from_slice(&[v.state as u8, 0]);
                    body.extend_from_slice(&v.next_cursor.unwrap_or(u16::MAX).to_le_bytes());
                    body.extend_from_slice(&(v.entries.len() as u16).to_le_bytes());
                    body.extend_from_slice(&[0; 2]);
                    for device in &v.entries {
                        body.extend_from_slice(&encode_device(device)?);
                    }
                }
                (s::BLUETOOTH_CONTROL_LIST_DEVICES, Reply::Devices(list)) => {
                    if list.len() > MAX_PAIRED {
                        return Err(Error::Malformed);
                    }
                    body.extend_from_slice(&(list.len() as u16).to_le_bytes());
                    body.extend_from_slice(&[0; 6]);
                    for device in list {
                        body.extend_from_slice(&encode_device(device)?);
                    }
                }
                (s::BLUETOOTH_CONTROL_FORGET, Reply::Forgotten) => {}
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
        if f.header.ordinal > LAST {
            return Err(Error::Unsupported);
        }
        Ok(match f.header.ordinal {
            s::BLUETOOTH_CONTROL_DESCRIBE if b.len() == 12 && zero(&b[2..4]) => {
                let v = Description {
                    backend: match b[0] {
                        1 => BackendKind::AppleBcm4387,
                        2 => BackendKind::QualcommWcn3990,
                        3 => BackendKind::UsbHci,
                        255 => BackendKind::Fake,
                        _ => return Err(Error::Malformed),
                    },
                    readiness: match b[1] {
                        0 => Readiness::Unavailable,
                        1 => Readiness::Ready,
                        _ => return Err(Error::Malformed),
                    },
                    operations: u32le(b, 4),
                    transports: u32le(b, 8),
                };
                validate_description(v)?;
                Reply::Describe(v)
            }
            s::BLUETOOTH_CONTROL_STATUS
            | s::BLUETOOTH_CONTROL_CONNECT
            | s::BLUETOOTH_CONTROL_DISCONNECT
            | s::BLUETOOTH_CONTROL_SET_POWER => Reply::Status(decode_status(b)?),
            s::BLUETOOTH_CONTROL_PAIR | s::BLUETOOTH_CONTROL_PAIRING | s::BLUETOOTH_CONTROL_CONFIRM => {
                Reply::Pairing(decode_pairing(b)?)
            }
            s::BLUETOOTH_CONTROL_DISCOVER if b.len() >= 16 && b[9] == 0 && zero(&b[14..16]) => {
                let count = u16le(b, 12) as usize;
                let next = u16le(b, 10);
                if u64le(b, 0) == 0
                    || count > MAX_PAGE
                    || b.len() != 16 + DEVICE_BYTES * count
                    || (next != u16::MAX && next as usize >= MAX_DISCOVERED)
                {
                    return Err(Error::Malformed);
                }
                Reply::Discover(DiscoveryPage {
                    generation: u64le(b, 0),
                    state: discovery_state(b[8])?,
                    next_cursor: (next != u16::MAX).then_some(next),
                    entries: b[16..].chunks_exact(DEVICE_BYTES).map(decode_device).collect::<Result<_>>()?,
                })
            }
            s::BLUETOOTH_CONTROL_LIST_DEVICES if b.len() >= 8 && zero(&b[2..8]) => {
                let count = u16le(b, 0) as usize;
                if count > MAX_PAIRED || b.len() != 8 + DEVICE_BYTES * count {
                    return Err(Error::Malformed);
                }
                Reply::Devices(b[8..].chunks_exact(DEVICE_BYTES).map(decode_device).collect::<Result<_>>()?)
            }
            s::BLUETOOTH_CONTROL_FORGET if b.is_empty() => Reply::Forgotten,
            _ => return Err(Error::Malformed),
        })
    };
    Ok(ReplyPacket { request_id: f.header.request_id, ordinal: f.header.ordinal, result })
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
mod tests;
