//! The renderer connection's messages. Little-endian, fixed layouts. A request is an 8-byte header (`op`,
//! `sequence`) and its body; a reply is `sequence`, a status (0 or a negative errno) and, on success, its body.
//! A `BoAlloc` reply carries one handle, the buffer's Memory; nothing else carries handles.
use core::convert::TryInto;

/// Most indirect buffers in one submission (Turnip's limit through the owner seam).
pub const MAX_IBS: usize = 32;
/// The longest request: a full `Submit`.
pub const MAX_REQUEST: usize = 16 + MAX_IBS * IB_BYTES;
/// The longest reply: `Query`'s.
pub const MAX_REPLY: usize = 8 + INFO_BYTES;
pub const INFO_BYTES: usize = 48;
pub const BO_BYTES: usize = 24;
pub const IB_BYTES: usize = 16;

pub const ENOENT: i32 = 2;
pub const ENOMEM: i32 = 12;
pub const EFAULT: i32 = 14;
pub const EBUSY: i32 = 16;
pub const ENODEV: i32 = 19;
pub const EINVAL: i32 = 22;
pub const EOVERFLOW: i32 = 75;
pub const ETIMEDOUT: i32 = 110;

mod op {
    pub const STATUS: u32 = 1;
    pub const QUERY: u32 = 2;
    pub const BO_ALLOC: u32 = 3;
    pub const BO_RETIRE: u32 = 4;
    pub const SUBMIT: u32 = 5;
    pub const TIMESTAMP: u32 = 6;
}

/// The GPU and the client aperture, as `dross_adreno_query` returns them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub chip_id: u64,
    pub gmem_base: u64,
    pub heap_bytes: u64,
    pub va_start: u64,
    pub va_bytes: u64,
    pub gpu_id: u32,
    pub gmem_bytes: u32,
}

/// A buffer: its id on this connection, its page-rounded size and its GPU address. Its CPU address is wherever
/// the client maps the Memory that comes with it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bo {
    pub id: u32,
    pub bytes: u64,
    pub iova: u64,
}

/// One indirect buffer: `words` PM4 dwords at `offset` bytes into buffer `bo`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ib {
    pub bo: u32,
    pub offset: u32,
    pub words: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Status,
    Query,
    BoAlloc { bytes: u64, readonly: bool },
    BoRetire { id: u32 },
    Submit { ibs: alloc::vec::Vec<Ib> },
    Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// A request that failed: a positive errno.
    Error(i32),
    Done,
    Info(Info),
    /// With one handle: the buffer's Memory.
    Bo(Bo),
    /// The submission's receipt: it has finished on the GPU.
    Receipt(u32),
    Timestamp(u64),
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The request's bytes, after its header.
pub fn encode_request(sequence: u32, request: &Request, out: &mut alloc::vec::Vec<u8>) {
    let (op, body_len) = match request {
        Request::Status => (op::STATUS, 0),
        Request::Query => (op::QUERY, 0),
        Request::BoAlloc { .. } => (op::BO_ALLOC, 16),
        Request::BoRetire { .. } => (op::BO_RETIRE, 8),
        Request::Submit { ibs } => (op::SUBMIT, 8 + ibs.len() * IB_BYTES),
        Request::Timestamp => (op::TIMESTAMP, 0),
    };
    out.clear();
    out.reserve(8 + body_len);
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&sequence.to_le_bytes());
    match request {
        Request::BoAlloc { bytes, readonly } => {
            out.extend_from_slice(&bytes.to_le_bytes());
            out.extend_from_slice(&u32::from(*readonly).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        Request::BoRetire { id } => {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        Request::Submit { ibs } => {
            out.extend_from_slice(&(ibs.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            for ib in ibs {
                out.extend_from_slice(&ib.bo.to_le_bytes());
                out.extend_from_slice(&ib.offset.to_le_bytes());
                out.extend_from_slice(&ib.words.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
            }
        }
        Request::Status | Request::Query | Request::Timestamp => {}
    }
}

/// A request and its sequence, or the sequence (if readable) and an errno. Every length and reserved word is
/// checked: anything else is refused, not guessed at.
pub fn decode_request(b: &[u8], handles: usize) -> Result<(u32, Request), (Option<u32>, i32)> {
    let op = u32_at(b, 0).ok_or((None, EINVAL))?;
    let sequence = u32_at(b, 4).ok_or((None, EINVAL))?;
    let bad = (Some(sequence), EINVAL);
    if handles != 0 || b.len() > MAX_REQUEST {
        return Err(bad);
    }
    let body = &b[8..];
    let request = match op {
        op::STATUS if body.is_empty() => Request::Status,
        op::QUERY if body.is_empty() => Request::Query,
        op::TIMESTAMP if body.is_empty() => Request::Timestamp,
        op::BO_ALLOC if body.len() == 16 => {
            let readonly = u32_at(body, 8).ok_or(bad)?;
            if readonly > 1 || u32_at(body, 12) != Some(0) {
                return Err(bad);
            }
            Request::BoAlloc { bytes: u64_at(body, 0).ok_or(bad)?, readonly: readonly == 1 }
        }
        op::BO_RETIRE if body.len() == 8 => {
            if u32_at(body, 4) != Some(0) {
                return Err(bad);
            }
            Request::BoRetire { id: u32_at(body, 0).ok_or(bad)? }
        }
        op::SUBMIT => {
            let count = u32_at(body, 0).ok_or(bad)? as usize;
            if u32_at(body, 4) != Some(0) || count == 0 || count > MAX_IBS || body.len() != 8 + count * IB_BYTES {
                return Err(bad);
            }
            let mut ibs = alloc::vec::Vec::new();
            ibs.try_reserve_exact(count).map_err(|_| (Some(sequence), ENOMEM))?;
            for i in 0..count {
                let at = 8 + i * IB_BYTES;
                if u32_at(body, at + 12) != Some(0) {
                    return Err(bad);
                }
                ibs.push(Ib {
                    bo: u32_at(body, at).ok_or(bad)?,
                    offset: u32_at(body, at + 4).ok_or(bad)?,
                    words: u32_at(body, at + 8).ok_or(bad)?,
                });
            }
            Request::Submit { ibs }
        }
        _ => return Err(bad),
    };
    Ok((sequence, request))
}

pub fn encode_reply(sequence: u32, reply: &Reply, out: &mut alloc::vec::Vec<u8>) {
    out.clear();
    out.extend_from_slice(&sequence.to_le_bytes());
    let status = if let Reply::Error(errno) = reply { -errno.abs() } else { 0 };
    out.extend_from_slice(&status.to_le_bytes());
    match reply {
        Reply::Error(_) | Reply::Done => {}
        Reply::Info(i) => {
            for word in [i.chip_id, i.gmem_base, i.heap_bytes, i.va_start, i.va_bytes] {
                out.extend_from_slice(&word.to_le_bytes());
            }
            out.extend_from_slice(&i.gpu_id.to_le_bytes());
            out.extend_from_slice(&i.gmem_bytes.to_le_bytes());
        }
        Reply::Bo(bo) => {
            out.extend_from_slice(&bo.id.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&bo.bytes.to_le_bytes());
            out.extend_from_slice(&bo.iova.to_le_bytes());
        }
        Reply::Receipt(r) => {
            out.extend_from_slice(&r.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        Reply::Timestamp(t) => out.extend_from_slice(&t.to_le_bytes()),
    }
}

/// The reply to `request` with `sequence`, and whether it brought the one handle a `Bo` reply carries.
pub fn decode_reply(b: &[u8], handles: usize, sequence: u32, request: &Request) -> Result<Reply, i32> {
    if u32_at(b, 0) != Some(sequence) {
        return Err(EINVAL);
    }
    let status = u32_at(b, 4).ok_or(EINVAL)? as i32;
    let body = &b[8..];
    if status != 0 {
        if status > 0 || !body.is_empty() || handles != 0 {
            return Err(EINVAL);
        }
        return Ok(Reply::Error(-status));
    }
    let reply = match request {
        Request::Status | Request::BoRetire { .. } if body.is_empty() => Reply::Done,
        Request::Query if body.len() == INFO_BYTES => Reply::Info(Info {
            chip_id: u64_at(body, 0).ok_or(EINVAL)?,
            gmem_base: u64_at(body, 8).ok_or(EINVAL)?,
            heap_bytes: u64_at(body, 16).ok_or(EINVAL)?,
            va_start: u64_at(body, 24).ok_or(EINVAL)?,
            va_bytes: u64_at(body, 32).ok_or(EINVAL)?,
            gpu_id: u32_at(body, 40).ok_or(EINVAL)?,
            gmem_bytes: u32_at(body, 44).ok_or(EINVAL)?,
        }),
        Request::BoAlloc { .. } if body.len() == BO_BYTES && u32_at(body, 4) == Some(0) => Reply::Bo(Bo {
            id: u32_at(body, 0).ok_or(EINVAL)?,
            bytes: u64_at(body, 8).ok_or(EINVAL)?,
            iova: u64_at(body, 16).ok_or(EINVAL)?,
        }),
        Request::Submit { .. } if body.len() == 8 && u32_at(body, 4) == Some(0) => {
            Reply::Receipt(u32_at(body, 0).ok_or(EINVAL)?)
        }
        Request::Timestamp if body.len() == 8 => Reply::Timestamp(u64_at(body, 0).ok_or(EINVAL)?),
        _ => return Err(EINVAL),
    };
    if handles != usize::from(matches!(reply, Reply::Bo(_))) {
        return Err(EINVAL);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    fn round_trip(request: Request) {
        let mut bytes = Vec::new();
        encode_request(7, &request, &mut bytes);
        assert_eq!(decode_request(&bytes, 0), Ok((7, request)));
    }

    #[test]
    fn every_request_round_trips() {
        round_trip(Request::Status);
        round_trip(Request::Query);
        round_trip(Request::Timestamp);
        round_trip(Request::BoAlloc { bytes: 1 << 20, readonly: true });
        round_trip(Request::BoRetire { id: 9 });
        round_trip(Request::Submit { ibs: vec![Ib { bo: 1, offset: 64, words: 12 }; MAX_IBS] });
    }

    #[test]
    fn malformed_requests_are_refused() {
        let mut bytes = Vec::new();
        encode_request(3, &Request::Submit { ibs: vec![Ib::default(); 2] }, &mut bytes);
        assert_eq!(decode_request(&bytes, 1), Err((Some(3), EINVAL)), "a handle");
        let mut short = bytes.clone();
        short.pop();
        assert_eq!(decode_request(&short, 0), Err((Some(3), EINVAL)), "a short submission");
        let mut reserved = bytes.clone();
        reserved[8 + 8 + 12] = 1;
        assert_eq!(decode_request(&reserved, 0), Err((Some(3), EINVAL)), "a reserved word");
        let mut zero = Vec::new();
        encode_request(4, &Request::Submit { ibs: Vec::new() }, &mut zero);
        assert_eq!(decode_request(&zero, 0), Err((Some(4), EINVAL)), "no indirect buffers");
        let mut many = Vec::new();
        encode_request(5, &Request::Submit { ibs: vec![Ib::default(); MAX_IBS + 1] }, &mut many);
        assert_eq!(decode_request(&many, 0), Err((Some(5), EINVAL)), "too many");
        assert_eq!(decode_request(&[1, 0, 0], 0), Err((None, EINVAL)), "no header");
        let mut unknown = Vec::new();
        encode_request(6, &Request::Status, &mut unknown);
        unknown[0] = 99;
        assert_eq!(decode_request(&unknown, 0), Err((Some(6), EINVAL)), "an unknown op");
        let mut readonly = Vec::new();
        encode_request(8, &Request::BoAlloc { bytes: 4096, readonly: false }, &mut readonly);
        readonly[16] = 2;
        assert_eq!(decode_request(&readonly, 0), Err((Some(8), EINVAL)), "readonly 2");
    }

    #[test]
    fn replies_round_trip_and_carry_handles_only_with_buffers() {
        let info = Info { chip_id: 0x06030001, gmem_base: 0x100000, heap_bytes: 24 << 20, va_start: 0x200_0000,
                          va_bytes: 24 << 20, gpu_id: 630, gmem_bytes: 0x100000 };
        let bo = Bo { id: 3, bytes: 8192, iova: 0x200_2000 };
        for (request, reply, handles) in [
            (Request::Query, Reply::Info(info), 0),
            (Request::BoAlloc { bytes: 5000, readonly: false }, Reply::Bo(bo), 1),
            (Request::Submit { ibs: vec![Ib::default()] }, Reply::Receipt(41), 0),
            (Request::Timestamp, Reply::Timestamp(123456789), 0),
            (Request::BoRetire { id: 3 }, Reply::Done, 0),
            (Request::Submit { ibs: vec![Ib::default()] }, Reply::Error(ENODEV), 0),
        ] {
            let mut bytes = Vec::new();
            encode_reply(11, &reply, &mut bytes);
            assert!(bytes.len() <= MAX_REPLY);
            assert_eq!(decode_reply(&bytes, handles, 11, &request), Ok(reply));
            assert_eq!(decode_reply(&bytes, handles ^ 1, 11, &request), Err(EINVAL));
            assert_eq!(decode_reply(&bytes, handles, 12, &request), Err(EINVAL), "another sequence");
        }
    }
}
