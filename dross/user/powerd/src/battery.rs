// SPDX-License-Identifier: GPL-2.0-or-later
//! No inferred presence, charge status, energy or remaining time. A zero value
//! is meaningful only with its corresponding validity bit and a fresh sample.

pub const CAPACITY: u32 = 1 << 0;
pub const VOLTAGE: u32 = 1 << 1;
pub const CURRENT: u32 = 1 << 2;
pub const TEMPERATURE: u32 = 1 << 3;
pub const FULL_CHARGE: u32 = 1 << 4;
pub const DESIGN_CHARGE: u32 = 1 << 5;
pub const CHARGER_PRESENT: u32 = 1 << 6;
pub const CHARGER_CAPABLE: u32 = 1 << 7;
pub const SYSTEM_CHARGING: u32 = 1 << 8;
pub const SYSTEM_FULL: u32 = 1 << 9;
pub const ADAPTER_ONLINE: u32 = 1 << 10;
pub const FLAGS: u32 =
    CHARGER_PRESENT | CHARGER_CAPABLE | SYSTEM_CHARGING | SYSTEM_FULL | ADAPTER_ONLINE;
pub const FIELDS: u32 = (1 << 11) - 1;
pub const BYTES: usize = 64;
/// The oldest read bounds freshness; finishing a slow batch cannot refresh it.
pub const MAX_AGE_NS: u64 = 15_000_000_000;
pub const MAX_WINDOW_NS: u64 = 3_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub valid: u32,
    /// Boolean values use the same bit positions as `valid`, limited to FLAGS.
    pub flags: u32,
    pub started_ns: u64,
    pub finished_ns: u64,
    pub generation: u64,
    pub capacity_percent: u32,
    pub voltage_mv: u32,
    /// Signed value from SMC, without inferring a charging state from its sign.
    pub current_ma: i32,
    pub temperature_mc: i32,
    pub full_charge_mah: u32,
    pub design_charge_mah: u32,
}
impl Snapshot {
    pub fn fresh(&self, now: u64) -> bool {
        self.generation != 0
            && self.started_ns <= self.finished_ns
            && self.finished_ns <= now
            && self.finished_ns - self.started_ns <= MAX_WINDOW_NS
            && now - self.started_ns <= MAX_AGE_NS
    }
    pub fn usable(&self, now: u64) -> bool {
        self.valid != 0 && self.fresh(now)
    }
    pub fn encode(self) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        out[0..4].copy_from_slice(&self.valid.to_le_bytes());
        out[4..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..16].copy_from_slice(&self.started_ns.to_le_bytes());
        out[16..24].copy_from_slice(&self.finished_ns.to_le_bytes());
        out[24..32].copy_from_slice(&self.generation.to_le_bytes());
        out[32..36].copy_from_slice(&self.capacity_percent.to_le_bytes());
        out[36..40].copy_from_slice(&self.voltage_mv.to_le_bytes());
        out[40..44].copy_from_slice(&self.current_ma.to_le_bytes());
        out[44..48].copy_from_slice(&self.temperature_mc.to_le_bytes());
        out[48..52].copy_from_slice(&self.full_charge_mah.to_le_bytes());
        out[52..56].copy_from_slice(&self.design_charge_mah.to_le_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != BYTES || bytes[56..] != [0; 8] {
            return None;
        }
        let d = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let q = |at| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let s = Self {
            valid: d(0),
            flags: d(4),
            started_ns: q(8),
            finished_ns: q(16),
            generation: q(24),
            capacity_percent: d(32),
            voltage_mv: d(36),
            current_ma: d(40) as i32,
            temperature_mc: d(44) as i32,
            full_charge_mah: d(48),
            design_charge_mah: d(52),
        };
        if s.valid & !FIELDS != 0
            || s.flags & !(s.valid & FLAGS) != 0
            || s.valid & CAPACITY != 0 && s.capacity_percent > 100
            || s.valid & VOLTAGE != 0 && (s.voltage_mv == 0 || s.voltage_mv >= u16::MAX as u32)
            || s.valid & CURRENT != 0
                && (s.current_ma < i16::MIN as i32 || s.current_ma > i16::MAX as i32)
            || s.valid & TEMPERATURE != 0 && !(-273_100..=6_280_200).contains(&s.temperature_mc)
            || s.valid & FULL_CHARGE != 0
                && (s.full_charge_mah == 0 || s.full_charge_mah >= u16::MAX as u32)
            || s.valid & DESIGN_CHARGE != 0
                && (s.design_charge_mah == 0 || s.design_charge_mah >= u16::MAX as u32)
        {
            return None;
        }
        for (mask, value) in [
            (CAPACITY, s.capacity_percent),
            (VOLTAGE, s.voltage_mv),
            (CURRENT, s.current_ma as u32),
            (TEMPERATURE, s.temperature_mc as u32),
            (FULL_CHARGE, s.full_charge_mah),
            (DESIGN_CHARGE, s.design_charge_mah),
        ] {
            if s.valid & mask == 0 && value != 0 {
                return None;
            }
        }
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn freshness_is_bounded_by_the_oldest_read_and_never_future_or_partial() {
        let mut s = Snapshot {
            valid: CAPACITY,
            started_ns: 1,
            finished_ns: 2,
            generation: 1,
            ..Snapshot::default()
        };
        assert!(s.usable(2));
        assert!(!s.usable(1));
        assert!(!s.usable(MAX_AGE_NS + 2));
        s.finished_ns = MAX_WINDOW_NS + 2;
        assert!(!s.usable(s.finished_ns));
        s.finished_ns = 2;
        s.generation = 0;
        assert!(!s.usable(2));
    }
    #[test]
    fn exact_wire_rejects_unknown_bits_reserved_and_unqualified_values() {
        let s = Snapshot {
            valid: CURRENT | CHARGER_PRESENT,
            flags: CHARGER_PRESENT,
            current_ma: -1700,
            ..Snapshot::default()
        };
        assert_eq!(Snapshot::decode(&s.encode()), Some(s));
        let mut b = s.encode();
        b[63] = 1;
        assert_eq!(Snapshot::decode(&b), None);
        let mut b = s.encode();
        b[0] |= CAPACITY as u8;
        b[32] = 101;
        assert_eq!(Snapshot::decode(&b), None);
        let mut b = s.encode();
        b[32] = 1;
        assert_eq!(Snapshot::decode(&b), None);
        let mut b = s.encode();
        b[5] |= 4;
        assert_eq!(Snapshot::decode(&b), None);
    }
}
