//! Linux v6.12 qmi_header / qmi_encdec.c. Explicit bytes; no Rust-layout copies.
use crate::{Error, Result, le16};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    Request = 0,
    Response = 2,
    Indication = 4,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Message<'a> {
    pub kind: Kind,
    pub transaction: u16,
    pub id: u16,
    pub body: &'a [u8],
}
impl<'a> Message<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() < 7 {
            return Err(Error::Length);
        }
        let kind = match bytes[0] {
            0 => Kind::Request,
            2 => Kind::Response,
            4 => Kind::Indication,
            _ => return Err(Error::Unsupported),
        };
        if usize::from(le16(&bytes[5..7])?) != bytes.len() - 7 {
            return Err(Error::Length);
        }
        let body = &bytes[7..];
        let mut seen = [false; 256];
        for tlv in Tlvs::new(body) {
            let (id, _) = tlv?;
            if seen[id as usize] {
                return Err(Error::Duplicate);
            }
            seen[id as usize] = true;
        }
        Ok(Self { kind, transaction: le16(&bytes[1..3])?, id: le16(&bytes[3..5])?, body })
    }
    pub fn field(self, id: u8) -> Result<Option<&'a [u8]>> {
        for field in Tlvs::new(self.body) {
            let (tag, value) = field?;
            if tag == id {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }
    pub fn required(self, id: u8) -> Result<&'a [u8]> {
        self.field(id)?.ok_or(Error::Missing)
    }
    pub fn status(self) -> Result<()> {
        if self.kind != Kind::Response {
            return Err(Error::Correlation);
        }
        let b = self.required(2)?;
        if b.len() != 4 {
            return Err(Error::Length);
        }
        let (result, error) = (le16(&b[..2])?, le16(&b[2..])?);
        if result != 0 || error != 0 {
            return Err(Error::Remote { result, error });
        }
        Ok(())
    }
}

pub struct Tlvs<'a> {
    bytes: &'a [u8],
}
impl<'a> Tlvs<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }
}
impl<'a> Iterator for Tlvs<'a> {
    type Item = Result<(u8, &'a [u8])>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.bytes.is_empty() {
            return None;
        }
        if self.bytes.len() < 3 {
            self.bytes = &[];
            return Some(Err(Error::Length));
        }
        let tag = self.bytes[0];
        let len = u16::from_le_bytes([self.bytes[1], self.bytes[2]]) as usize;
        if len > self.bytes.len() - 3 {
            self.bytes = &[];
            return Some(Err(Error::Length));
        }
        let value = &self.bytes[3..3 + len];
        self.bytes = &self.bytes[3 + len..];
        Some(Ok((tag, value)))
    }
}

pub struct Builder {
    bytes: Vec<u8>,
    seen: [bool; 256],
}
impl Builder {
    pub fn new(kind: Kind, transaction: u16, id: u16) -> Self {
        let mut bytes = Vec::with_capacity(64);
        bytes.push(kind as u8);
        bytes.extend_from_slice(&transaction.to_le_bytes());
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
        Self { bytes, seen: [false; 256] }
    }
    pub fn field(&mut self, id: u8, value: &[u8]) -> Result<()> {
        if self.seen[id as usize] {
            return Err(Error::Duplicate);
        }
        if value.len() > u16::MAX as usize || self.bytes.len() - 7 + 3 + value.len() > u16::MAX as usize {
            return Err(Error::Length);
        }
        self.seen[id as usize] = true;
        self.bytes.push(id);
        self.bytes.extend_from_slice(&(value.len() as u16).to_le_bytes());
        self.bytes.extend_from_slice(value);
        Ok(())
    }
    pub fn finish(mut self) -> Vec<u8> {
        let len = (self.bytes.len() - 7) as u16;
        self.bytes[5..7].copy_from_slice(&len.to_le_bytes());
        self.bytes
    }
}
