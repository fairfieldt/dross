// SPDX-License-Identifier: GPL-2.0-or-later
//! Private diagnostic collector. An offline frame proves data consistency,
//! never that a live native Engine read this hardware in a particular epoch.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;
use pcid::apple::link::{self, DiscoveryCapture, SnapshotError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveError {
    Write,
    Readback,
    Mismatch,
    Frame,
}
pub trait Sink {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SaveError>;
    fn readback(&mut self) -> Result<Vec<u8>, SaveError>;
}
/// Persist and compare every received byte before any decoding or OTP parsing.
/// A saved ACK means exact byte preservation, including partial/error frames.
pub fn save(sink: &mut impl Sink, bytes: &[u8]) -> Result<[u8; 16], SaveError> {
    if bytes.len() > dross_abi::MSG_BYTES {
        return Err(SaveError::Frame);
    }
    sink.write(bytes)?;
    if sink.readback()?.as_slice() != bytes {
        return Err(SaveError::Mismatch);
    }
    link::snapshot_saved_ack(bytes).ok_or(SaveError::Frame)
}
#[derive(Debug)]
pub enum Inspection {
    /// Raw EROM and partial OTP remain useful diagnostics, without authority to
    /// feed an incomplete capture into the firmware tuple parser.
    Diagnostic {
        capture: DiscoveryCapture,
        error: SnapshotError,
    },
    Complete {
        capture: DiscoveryCapture,
        otp: Result<apple_wifi::firmware::Otp, apple_wifi::Error>,
    },
}
pub fn inspect(bytes: &[u8]) -> Result<Inspection, SnapshotError> {
    let capture = DiscoveryCapture::decode(bytes)?;
    match capture.qualified_data() {
        Err(error) => Ok(Inspection::Diagnostic { capture, error }),
        Ok(_) => {
            // Otp::parse stops at the first zero tuple. The qualified_data
            // check above, not parser success, requires all368 halfwords.
            let otp = apple_wifi::firmware::Otp::parse(&capture.otp_bytes());
            Ok(Inspection::Complete { capture, otp })
        }
    }
}

/// Synthetic source-comparison fixtures, never observed core addresses.
pub fn synthetic_erom(case: u8, revision: u8) -> Vec<u32> {
    let cia = |id: u32| 0x4bf00000 | id << 8 | 1;
    let cib = |rev: u8| (rev as u32) << 24 | 1 << 9 | 1;
    let mut words = alloc::vec![
        cia(0x800),
        cib(71) | if case == 4 { 1 << 14 | 1 << 4 } else { 1 << 19 }
    ];
    if case == 4 {
        words.push(3);
    }
    words.extend_from_slice(&[
        0x18000005,
        if case == 4 { 0x181000c5 } else { 0x18100085 },
        cia(0x840),
        cib(revision),
    ]);
    match case {
        0 | 4 => words.push(0x18824015),
        1 => words.extend_from_slice(&[0x18824005, 0x18825005]),
        2 | 3 => words.extend_from_slice(&[
            0x18864035,
            if case == 2 { 0x1000 } else { 0x2000 },
            0x18824015,
        ]),
        _ => panic!("unknown synthetic fixture"),
    }
    words.extend_from_slice(&[cia(0x827), cib(45), 0x18830005, 15]);
    words
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::vec;
    struct Ram {
        bytes: Vec<u8>,
        calls: Vec<u8>,
        fail: u8,
    }
    impl Sink for Ram {
        fn write(&mut self, bytes: &[u8]) -> Result<(), SaveError> {
            self.calls.push(1);
            self.bytes = bytes.to_vec();
            if self.fail == 1 {
                Err(SaveError::Write)
            } else {
                Ok(())
            }
        }
        fn readback(&mut self) -> Result<Vec<u8>, SaveError> {
            self.calls.push(2);
            if self.fail == 2 {
                return Err(SaveError::Readback);
            }
            let mut bytes = self.bytes.clone();
            if self.fail == 3 {
                bytes[0] ^= 1;
            }
            Ok(bytes)
        }
    }
    #[test]
    fn diagnostic_or_malformed_data_is_saved_before_inspection() {
        let bytes = b"not a qualified frame";
        let mut ram = Ram {
            bytes: vec![],
            calls: vec![],
            fail: 0,
        };
        let ack = save(&mut ram, bytes).unwrap();
        assert_eq!(ram.bytes, bytes);
        assert_eq!(ram.calls, [1, 2]);
        assert_eq!(ack, link::snapshot_saved_ack(bytes).unwrap());
        assert!(inspect(bytes).is_err());
    }
    #[test]
    fn every_persistence_failure_withholds_saved_ack_and_never_retries() {
        for (fail, expected, calls) in [
            (1, SaveError::Write, 1),
            (2, SaveError::Readback, 2),
            (3, SaveError::Mismatch, 2),
        ] {
            let mut ram = Ram {
                bytes: vec![],
                calls: vec![],
                fail,
            };
            assert_eq!(save(&mut ram, b"AWOT diagnostic frame"), Err(expected));
            assert_eq!(ram.calls.len(), calls);
        }
    }
    #[test]
    fn acknowledgements_bind_length_and_exact_footer_instead_of_crc_residue() {
        for n in 4..100 {
            let mut bytes = vec![0; n];
            bytes[n - 4..].copy_from_slice(&(n as u32).to_le_bytes());
            let ack = link::snapshot_saved_ack(&bytes).unwrap();
            assert_eq!(&ack[..8], b"AWOTSAVE");
            assert_eq!(&ack[8..12], &(n as u32).to_le_bytes());
            assert_eq!(&ack[12..], &bytes[n - 4..]);
        }
    }
}
