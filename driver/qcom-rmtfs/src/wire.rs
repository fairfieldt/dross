//! Actual RMTFS .qmi/.c EI declarations and R11 RFSA EI declarations.
use crate::{Error, Result};
use alloc::vec::Vec;
use wcn3990::qmi::{self, Kind};
pub const RMTFS_SERVICE: u32 = 14;
pub const RMTFS_RAW_INSTANCE: u32 = 1;
pub const RFSA_SERVICE: u32 = 28;
pub const RFSA_RAW_INSTANCE: u32 = 257;
pub const MAX_MESSAGE: usize = 3086;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Path {
    Fs1,
    Fs2,
    Fsg,
    Fsc,
}
impl Path {
    pub const ALL: [Self; 4] = [Self::Fs1, Self::Fs2, Self::Fsg, Self::Fsc];
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn name(self) -> &'static [u8] {
        match self {
            Self::Fs1 => b"/boot/modem_fs1",
            Self::Fs2 => b"/boot/modem_fs2",
            Self::Fsg => b"/boot/modem_fsg",
            Self::Fsc => b"/boot/modem_fsc",
        }
    }
    pub fn parse(b: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == b)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Read,
    Write,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub sector: u32,
    pub address: u32,
    pub sectors: u32,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Operation {
    Open(Option<Path>),
    Close(u32),
    Io { caller: u32, direction: Direction, force: bool, entries: Vec<Entry> },
    Alloc { caller: u32, bytes: u32 },
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub transaction: u16,
    pub id: u16,
    pub operation: Operation,
}
fn u32_field(q: qmi::Message<'_>, tag: u8) -> Result<u32> {
    Ok(u32::from_le_bytes(q.required(tag)?.try_into().map_err(|_| Error::Length)?))
}
fn tags(q: qmi::Message<'_>, allowed: &[u8]) -> Result<()> {
    for x in qmi::Tlvs::new(q.body) {
        if !allowed.contains(&x?.0) {
            return Err(Error::Unsupported);
        }
    }
    Ok(())
}
pub fn parse(bytes: &[u8]) -> Result<Request> {
    if bytes.len() > MAX_MESSAGE {
        return Err(Error::Length);
    }
    let q = qmi::Message::parse(bytes)?;
    if q.kind != Kind::Request {
        return Err(Error::Correlation);
    }
    let operation = match q.id {
        1 => {
            tags(q, &[1])?;
            let p = q.required(1)?;
            if p.is_empty() || p.len() > 255 || p.contains(&0) {
                return Err(Error::Malformed);
            }
            Operation::Open(Path::parse(p))
        }
        2 => {
            tags(q, &[1])?;
            Operation::Close(u32_field(q, 1)?)
        }
        3 => {
            tags(q, &[1, 2, 3, 4])?;
            let caller = u32_field(q, 1)?;
            let direction = match q.required(2)? {
                [0] => Direction::Read,
                [1] => Direction::Write,
                _ => return Err(Error::Malformed),
            };
            let force = match q.required(4)? {
                [0] => false,
                [1] => true,
                _ => return Err(Error::Malformed),
            };
            let b = q.required(3)?;
            let count = usize::from(*b.first().ok_or(Error::Length)?);
            if b.len() != 1 + 12 * count {
                return Err(Error::Length);
            }
            let mut entries = Vec::new();
            entries.try_reserve_exact(count).map_err(|_| Error::NoMemory)?;
            for e in b[1..].chunks_exact(12) {
                let w = |n| u32::from_le_bytes(e[n..n + 4].try_into().unwrap());
                entries.push(Entry { sector: w(0), address: w(4), sectors: w(8) });
            }
            Operation::Io { caller, direction, force, entries }
        }
        4 => {
            tags(q, &[1, 2])?;
            Operation::Alloc { caller: u32_field(q, 1)?, bytes: u32_field(q, 2)? }
        }
        _ => return Err(Error::Unsupported),
    };
    Ok(Request { transaction: q.transaction, id: q.id, operation })
}
pub fn response(transaction: u16, id: u16, status: (u16, u16), value: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut b = qmi::Builder::new(Kind::Response, transaction, id);
    let mut s = [0; 4];
    s[..2].copy_from_slice(&status.0.to_le_bytes());
    s[2..].copy_from_slice(&status.1.to_le_bytes());
    b.field(2, &s)?;
    if let Some(v) = value {
        b.field(16, v)?;
    }
    Ok(b.finish())
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RfsaRequest {
    pub transaction: u16,
    pub client: u32,
    pub bytes: u32,
}
pub fn parse_rfsa(bytes: &[u8]) -> Result<RfsaRequest> {
    if bytes.len() > 21 {
        return Err(Error::Length);
    }
    let q = qmi::Message::parse(bytes)?;
    if q.kind != Kind::Request || q.id != 0x23 {
        return Err(Error::Correlation);
    }
    tags(q, &[1, 2])?;
    Ok(RfsaRequest { transaction: q.transaction, client: u32_field(q, 1)?, bytes: u32_field(q, 2)? })
}
