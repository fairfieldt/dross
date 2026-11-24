//! Private compositor retirement receipts, sent only after checked GL teardown.
pub const STOP: &[u8] = b"ladybird-graphics-stop-v1";
const RETIRED: &[u8; 8] = b"LBGR\x01\0\0\0";

pub fn receipt(status: i32) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(RETIRED);
    bytes[8..].copy_from_slice(&status.to_le_bytes());
    bytes
}

pub fn retired_status(bytes: &[u8], handles: usize) -> Option<i32> {
    if handles != 0 || bytes.len() != 12 || &bytes[..8] != RETIRED { return None; }
    Some(i32::from_le_bytes(bytes[8..].try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clean_startup_failure_is_distinct_from_missing_retirement() {
        assert_eq!(retired_status(&receipt(0), 0), Some(0));
        assert_eq!(retired_status(&receipt(1), 0), Some(1));
        assert_eq!(retired_status(&[], 0), None);
        assert_eq!(retired_status(STOP, 0), None);
    }
    #[test]
    fn malformed_or_capability_bearing_receipts_cannot_release_custody() {
        let good = receipt(0);
        for length in 0..good.len() { assert_eq!(retired_status(&good[..length], 0), None); }
        assert_eq!(retired_status(&[good.as_slice(), &[0]].concat(), 0), None);
        assert_eq!(retired_status(&good, 1), None);
        for at in 0..8 {
            let mut bad = good;
            bad[at] ^= 1;
            assert_eq!(retired_status(&bad, 0), None);
        }
    }
}
