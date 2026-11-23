//! Init's private filesystem drain channel. A request carries a fresh reply
//! endpoint and a monotonic deadline. The device owner stays running until
//! init has received successful reports from the filesystem participants.

pub const DRAIN_NS: u64 = 20_000_000_000;
pub const REQUEST_BYTES: usize = 16;
pub const REPLY_BYTES: usize = 32;

pub fn request(deadline: u64) -> [u8; REQUEST_BYTES] {
    let mut bytes = [0; REQUEST_BYTES];
    bytes[..8].copy_from_slice(b"FSDRAIN1");
    bytes[8..].copy_from_slice(&deadline.to_le_bytes());
    bytes
}

pub fn deadline(bytes: &[u8]) -> Option<u64> {
    (bytes.len() == REQUEST_BYTES && &bytes[..8] == b"FSDRAIN1")
        .then(|| u64::from_le_bytes(bytes[8..].try_into().unwrap()))
}

/// Zero for a completed stage, a negative filesystem status for a failed one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub writeback: i64,
    pub unmount: i64,
    pub flush: i64,
}

impl Report {
    pub const fn status(self) -> i64 {
        if self.writeback != 0 { self.writeback }
        else if self.unmount != 0 { self.unmount }
        else { self.flush }
    }

    pub fn encode(self) -> [u8; REPLY_BYTES] {
        let mut bytes = [0; REPLY_BYTES];
        bytes[..8].copy_from_slice(b"FSDONE01");
        for (field, status) in bytes[8..].chunks_exact_mut(8).zip([self.writeback, self.unmount, self.flush]) {
            field.copy_from_slice(&status.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8], attachments: usize) -> Option<Self> {
        if bytes.len() != REPLY_BYTES || &bytes[..8] != b"FSDONE01" || attachments != 0 {
            return None;
        }
        let mut statuses = bytes[8..].chunks_exact(8).map(|field| i64::from_le_bytes(field.try_into().unwrap()));
        let [writeback, unmount, flush] = [statuses.next()?, statuses.next()?, statuses.next()?];
        if [writeback, unmount, flush].iter().any(|&status| status > 0) {
            return None;
        }
        Some(Self { writeback, unmount, flush })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_request_and_report_are_exact() {
        assert_eq!(deadline(&request(42)), Some(42));
        assert_eq!(deadline(&request(42)[..15]), None);
        let report = Report { writeback: 0, unmount: -16, flush: -5 };
        let mut bytes = report.encode();
        assert_eq!(Report::decode(&bytes, 0), Some(report));
        assert_eq!(Report::decode(&bytes, 1), None);
        assert_eq!(Report::decode(&bytes[..24], 0), None);
        bytes[16..24].copy_from_slice(&16i64.to_le_bytes());
        assert_eq!(Report::decode(&bytes, 0), None);
        assert_eq!(report.status(), -16);
    }
}
