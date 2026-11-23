//! Closed private WIP1/WIA1 framing; no driver or device dependency.
pub const PAUSE_TIMEOUT_MS: u64 = 30_000;
pub const RESUME_TIMEOUT_MS: u64 = 70_000;

pub fn request(pause: bool, sequence: u64) -> Option<[u8; 16]> {
    if sequence == 0 {
        return None;
    }
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(b"WIP1");
    bytes[4..8].copy_from_slice(&(if pause { 1u32 } else { 2 }).to_le_bytes());
    bytes[8..].copy_from_slice(&sequence.to_le_bytes());
    Some(bytes)
}

pub fn valid_reply(bytes: &[u8], attachments: usize, pause: bool, sequence: u64) -> bool {
    if bytes.len() != 32 || attachments != 0 || sequence == 0 {
        return false;
    }
    let opcode = if pause { 1u32 } else { 2 };
    &bytes[..4] == b"WIA1"
        && bytes[4..8] == opcode.to_le_bytes()
        && bytes[8..16] == sequence.to_le_bytes()
        && bytes[16..20] == [0; 4]
        && bytes[20..24] == u32::from(pause).to_le_bytes()
        && bytes[24..] == [0; 8]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_have_exact_closed_framing_and_nonzero_sequences() {
        assert_eq!(
            request(true, 42),
            Some(*b"WIP1\x01\0\0\0\x2a\0\0\0\0\0\0\0")
        );
        assert_eq!(
            request(false, 43),
            Some(*b"WIP1\x02\0\0\0\x2b\0\0\0\0\0\0\0")
        );
        assert_eq!(request(true, 0), None);
        assert_eq!(PAUSE_TIMEOUT_MS, 30_000);
        assert_eq!(RESUME_TIMEOUT_MS, 70_000);
    }
    #[test]
    fn only_exact_successful_expected_state_is_accepted() {
        let mut paused = [0; 32];
        paused[..16].copy_from_slice(b"WIA1\x01\0\0\0\x2a\0\0\0\0\0\0\0");
        paused[20] = 1;
        assert!(valid_reply(&paused, 0, true, 42));
        for n in 0..32 {
            assert!(!valid_reply(&paused[..n], 0, true, 42));
        }
        let mut extended = [0; 33];
        extended[..32].copy_from_slice(&paused);
        assert!(!valid_reply(&extended, 0, true, 42));
        for index in [0, 4, 8, 16, 20, 24, 31] {
            let mut bad = paused;
            bad[index] ^= 1;
            assert!(!valid_reply(&bad, 0, true, 42));
        }
        for count in [1, 64] {
            assert!(!valid_reply(&paused, count, true, 42));
        }
        assert!(!valid_reply(&paused, 0, false, 42));
        assert!(!valid_reply(&paused, 0, true, 0));
        assert!(!valid_reply(&paused, 0, true, 43));
        let mut running = paused;
        running[4] = 2;
        running[20] = 0;
        assert!(valid_reply(&running, 0, false, 42));
        running[20] = 2;
        assert!(!valid_reply(&running, 0, false, 42));
    }
}
