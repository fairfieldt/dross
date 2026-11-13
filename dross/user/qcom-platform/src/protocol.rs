// SPDX-License-Identifier: GPL-2.0-only
//! Private authority-routing protocol. Replies never assert power readiness or carry a manufactured lease.
//! Endpoint identity fixes the allowed profile; the actual driver calls kernel120 for its own process.
use crate::{Error, Result};
const MAGIC: u32 = 0x42504c51;
const VERSION: u16 = 1;
pub const BYTES: usize = 16;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Operation {
    InspectAuthority = 1,
    GetAuthority = 2,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub request_id: u64,
}
impl Request {
    pub fn decode(bytes: &[u8], received_handles: usize) -> Result<Self> {
        if bytes.len() != BYTES || received_handles != 0 {
            return Err(Error::BadCommand);
        }
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) != MAGIC
            || u16::from_le_bytes(bytes[4..6].try_into().unwrap()) != VERSION
        {
            return Err(Error::BadCommand);
        }
        let operation = match u16::from_le_bytes(bytes[6..8].try_into().unwrap()) {
            1 => Operation::InspectAuthority,
            2 => Operation::GetAuthority,
            _ => return Err(Error::BadCommand),
        };
        let request_id = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        if request_id == 0 {
            return Err(Error::BadCommand);
        }
        Ok(Self {
            operation,
            request_id,
        })
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut bytes = [0; BYTES];
        bytes[..4].copy_from_slice(&MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
        bytes[6..8].copy_from_slice(&(self.operation as u16).to_le_bytes());
        bytes[8..16].copy_from_slice(&self.request_id.to_le_bytes());
        bytes
    }
    /// Successful GET delivers exactly one fixed profile-authority capability. INSPECT delivers none.
    /// It never delivers an opaque process-bound lease acquired by the routing service.
    pub fn expected_reply_handles(self) -> usize {
        usize::from(self.operation == Operation::GetAuthority)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_raw_power_operands_scope_ids_or_sent_handles_are_accepted() {
        let r = Request {
            operation: Operation::GetAuthority,
            request_id: 17,
        };
        let b = r.encode();
        assert_eq!(Request::decode(&b, 0), Ok(r));
        assert_eq!(r.expected_reply_handles(), 1);
        assert_eq!(Request::decode(&b, 1), Err(Error::BadCommand));
        for n in 0..BYTES {
            assert_eq!(Request::decode(&b[..n], 0), Err(Error::BadCommand));
        }
        let mut extra = std::vec::Vec::from(b);
        extra.extend_from_slice(&7u64.to_le_bytes());
        assert_eq!(Request::decode(&extra, 0), Err(Error::BadCommand));
        let mut b = b;
        b[6..8].copy_from_slice(&120u16.to_le_bytes());
        assert_eq!(Request::decode(&b, 0), Err(Error::BadCommand));
    }
    #[test]
    fn bad_version_magic_and_zero_request_are_refused() {
        for at in [0, 4, 8] {
            let mut b = Request {
                operation: Operation::InspectAuthority,
                request_id: 1,
            }
            .encode();
            b[at] = 0;
            assert!(Request::decode(&b, 0).is_err());
        }
        assert_eq!(
            Request {
                operation: Operation::InspectAuthority,
                request_id: 1
            }
            .expected_reply_handles(),
            0
        );
    }
}
