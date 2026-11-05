// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Deterministic test traffic. No device or credentials are accessed here.
pub const TOTAL: usize = 8 * 1024 * 1024;
pub const PORTS: [u16; 2] = [37002, 37003];
pub const BARRIER_PORT: u16 = 37004;
pub const BARRIER: [u8; 8] = *b"WFC1\0\0\0\0";
pub fn byte(phase: u8, index: usize) -> u8 {
    (index as u8).wrapping_mul(71) ^ ((index >> 8) as u8) ^ if phase == 0 { 0x35 } else { 0xa7 }
}
pub fn header(phase: u8) -> [u8; 16] {
    let mut h = [0; 16];
    h[..4].copy_from_slice(b"WFE1");
    h[4..8].copy_from_slice(&(phase as u32).to_le_bytes());
    h[8..16].copy_from_slice(&(TOTAL as u64).to_le_bytes());
    h
}
pub struct Check {
    phase: u8,
    count: usize,
    checksum: u64,
}
impl Check {
    pub fn new(phase: u8) -> Option<Self> {
        (phase <= 1).then_some(Self { phase, count: 0, checksum: 0xcbf29ce484222325 })
    }
    pub fn accept(&mut self, bytes: &[u8]) -> Result<(), ()> {
        if bytes.is_empty()
            || self.count.checked_add(bytes.len()).is_none_or(|n| n > TOTAL)
            || bytes.iter().enumerate().any(|(i, b)| *b != byte(self.phase, self.count + i))
        {
            return Err(());
        }
        for &b in bytes {
            self.checksum = (self.checksum ^ b as u64).wrapping_mul(0x100000001b3);
        }
        self.count += bytes.len();
        Ok(())
    }
    pub fn count(&self) -> usize {
        self.count
    }
    pub fn complete(&self) -> bool {
        self.count == TOTAL
    }
    pub fn checksum(&self) -> u64 {
        self.checksum
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_phase_bytes_match_independent_known_vectors() {
        assert_eq!(
            (0..8).map(|i| byte(0, i)).collect::<std::vec::Vec<_>>(),
            [0x35, 0x72, 0xbb, 0xe0, 0x29, 0x56, 0x9f, 0xc4]
        );
        assert_eq!(
            (0..8).map(|i| byte(1, i)).collect::<std::vec::Vec<_>>(),
            [0xa7, 0xe0, 0x29, 0x72, 0xbb, 0xc4, 0x0d, 0x56]
        );
        assert_eq!(&header(0)[..8], b"WFE1\0\0\0\0");
        assert_eq!(&header(1)[4..8], &[1, 0, 0, 0]);
        assert_eq!(u64::from_le_bytes(header(1)[8..16].try_into().unwrap()), TOTAL as u64);
        assert_eq!(PORTS, [37002, 37003]);
        assert_eq!(BARRIER_PORT, 37004);
        assert_eq!(&BARRIER, b"WFC1\0\0\0\0");
    }
    #[test]
    fn truncation_corruption_overrun_and_cross_phase_cannot_pass() {
        let mut check = Check::new(0).unwrap();
        assert!(!check.complete());
        assert!(check.accept(&[]).is_err());
        assert!(check.accept(&[0x35, 0x72, 0xba]).is_err());
        assert_eq!(check.count(), 0);
        assert!(check.accept(&[0xa7]).is_err());
        assert!(Check::new(2).is_none());
        let mut data = [0; 4096];
        for index in 0..TOTAL / data.len() {
            for (i, b) in data.iter_mut().enumerate() {
                *b = byte(0, index * 4096 + i);
            }
            check.accept(&data).unwrap();
        }
        assert!(check.complete());
        assert_eq!(check.count(), TOTAL);
        assert!(check.accept(&[byte(0, TOTAL)]).is_err());
        assert_ne!(check.checksum(), 0xcbf29ce484222325);
    }
}
