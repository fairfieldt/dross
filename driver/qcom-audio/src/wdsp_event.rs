// SPDX-License-Identifier: GPL-2.0-only
//! Host-side decoding for a *dispatched* GCS callback, not a GLINK packet parser.
//! Both OOS 11.1.2.2 stock XMLs map these three use cases to the single handset CPE
//! mic. UID 4 selects a different input. The driver must also match the graph's
//! session generation before using the result. No callback here arms or wakes a phone.
use crate::{Error, Result};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Source {
    pub graph: u32,
    pub module: u32,
    pub instance: u32,
    pub parameter: u32,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Candidate {
    FirstStageDetected,
    Rejected,
}

/// Legacy single-engine callback layout: two LE u16s, followed by exactly the
/// indicated number of opaque bytes. Do not send them to Oscar. Multi-engine
/// tokenized/extended events need a different negotiated ABI and are not supported.
pub fn legacy_single_engine(expected_graph: u32, handset_uid: u32, src: Source, payload: &[u8]) -> Result<Candidate> {
    let (module, instance) = match handset_uid {
        1 => (0x12c0d, 2),
        2 => (0x12c0d, 3),
        3 => (0x18000001, 4),
        _ => return Err(Error::Unsupported),
    };
    let expected = Source { graph: expected_graph, module, instance, parameter: 0x12c29 };
    if expected_graph == 0 || src != expected {
        return Err(Error::Invalid);
    }
    // A bounded local limit, not a claim about the largest firmware payload.
    if !(4..=1024).contains(&payload.len()) {
        return Err(Error::Malformed);
    }
    let size = u16::from_le_bytes([payload[2], payload[3]]) as usize;
    if payload.len() - 4 != size {
        return Err(Error::Malformed);
    }
    match u16::from_le_bytes([payload[0], payload[1]]) {
        0 => Ok(Candidate::FirstStageDetected),
        1 => Ok(Candidate::Rejected),
        _ => Err(Error::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SRC: Source = Source { graph: 7, module: 0x12c0d, instance: 2, parameter: 0x12c29 };
    #[test]
    fn dispatch_is_bound_to_the_single_mic_graph_and_specific_event() {
        for (uid, module, instance) in [(1, 0x12c0d, 2), (2, 0x12c0d, 3), (3, 0x18000001, 4)] {
            let s = Source { module, instance, ..SRC };
            assert_eq!(legacy_single_engine(7, uid, s, &[0, 0, 1, 0, 85]), Ok(Candidate::FirstStageDetected));
            assert_eq!(legacy_single_engine(7, uid, s, &[1, 0, 0, 0]), Ok(Candidate::Rejected));
        }
        for s in [
            Source { graph: 8, ..SRC },
            Source { module: 0, ..SRC },
            Source { instance: 3, ..SRC },
            Source { parameter: 0x20016, ..SRC },
        ] {
            assert!(legacy_single_engine(7, 1, s, &[0; 4]).is_err())
        }
        assert!(legacy_single_engine(7, 4, SRC, &[0; 4]).is_err());
    }
    #[test]
    fn lengths_unknown_status_and_trailing_bytes_are_not_detections() {
        for b in [&[][..], &[0, 0, 0], &[0, 0, 1, 0], &[0, 0, 0, 0, 9], &[2, 0, 0, 0], &[0; 1025]] {
            assert!(legacy_single_engine(7, 1, SRC, b).is_err())
        }
    }
}
