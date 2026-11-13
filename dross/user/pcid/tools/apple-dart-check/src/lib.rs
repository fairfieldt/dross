// SPDX-License-Identifier: GPL-2.0-or-later
//! Private AWDO preservation and offline consistency, never native provenance.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;
use pcid::apple::link::{self, DartCapture, DartDataError, DartGeometry};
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
pub fn save(sink: &mut impl Sink, bytes: &[u8]) -> Result<[u8; 16], SaveError> {
    if bytes.len() > dross_abi::MSG_BYTES {
        return Err(SaveError::Frame);
    }
    sink.write(bytes)?;
    if sink.readback()?.as_slice() != bytes {
        return Err(SaveError::Mismatch);
    }
    link::dart_saved_ack(bytes).ok_or(SaveError::Frame)
}
#[derive(Debug)]
pub enum Inspection {
    Diagnostic {
        capture: DartCapture,
        error: DartDataError,
    },
    Complete {
        capture: DartCapture,
        geometry: DartGeometry,
    },
}
pub fn inspect(bytes: &[u8]) -> Result<Inspection, DartDataError> {
    let capture = DartCapture::decode(bytes)?;
    match capture.qualified_data() {
        Ok(geometry) => Ok(Inspection::Complete { capture, geometry }),
        Err(error) => Ok(Inspection::Diagnostic { capture, error }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Ram {
        value: Vec<u8>,
        fail: u8,
        calls: Vec<u8>,
    }
    impl Sink for Ram {
        fn write(&mut self, b: &[u8]) -> Result<(), SaveError> {
            self.calls.push(1);
            if self.fail == 1 {
                return Err(SaveError::Write);
            }
            self.value = b.to_vec();
            Ok(())
        }
        fn readback(&mut self) -> Result<Vec<u8>, SaveError> {
            self.calls.push(2);
            if self.fail == 2 {
                return Err(SaveError::Readback);
            }
            let mut v = self.value.clone();
            if self.fail == 3 {
                v.push(1);
            }
            Ok(v)
        }
    }
    #[test]
    fn bytes_are_saved_before_decoding_and_acknowledged_only_after_exact_readback() {
        let bytes = b"AWDO partial diagnostic";
        let mut ram = Ram {
            value: Vec::new(),
            fail: 0,
            calls: Vec::new(),
        };
        let ack = save(&mut ram, bytes).unwrap();
        assert_eq!(ram.value, bytes);
        assert_eq!(ram.calls, [1, 2]);
        assert_eq!(&ack[..8], b"AWDOSAVE");
        assert!(inspect(bytes).is_err());
        for (fail, error) in [
            (1, SaveError::Write),
            (2, SaveError::Readback),
            (3, SaveError::Mismatch),
        ] {
            let mut ram = Ram {
                value: Vec::new(),
                fail,
                calls: Vec::new(),
            };
            assert_eq!(save(&mut ram, bytes), Err(error));
            assert_eq!(
                ram.calls,
                if fail == 1 {
                    alloc::vec![1]
                } else {
                    alloc::vec![1, 2]
                }
            );
        }
    }
    #[test]
    fn protocol_is_distinct_and_oversized_message_is_not_written() {
        assert_ne!(link::DART_READY, link::SNAPSHOT_READY);
        assert_ne!(link::DART_FILE, link::SNAPSHOT_FILE);
        let mut ram = Ram {
            value: Vec::new(),
            fail: 0,
            calls: Vec::new(),
        };
        assert_eq!(
            save(&mut ram, &alloc::vec![0;dross_abi::MSG_BYTES+1]),
            Err(SaveError::Frame)
        );
        assert!(ram.calls.is_empty());
        assert_ne!(
            link::dart_saved_ack(b"data"),
            link::snapshot_saved_ack(b"data")
        );
    }
}
