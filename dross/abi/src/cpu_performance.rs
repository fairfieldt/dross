//! The CPU's performance window (`sys::CPU_PERFORMANCE`): the part of its range of speeds the hardware may choose
//! from as the load changes, which way it leans, and what it runs at now.
//!
//! `(0, READ, &mut [u8; STATE_BYTES], 0, 0, 0)`: the CPU's state now (`State`). No grant: what the CPU runs at is
//! no secret (on a Transmeta CPU any program's CPUID reads it).
//!
//! `(cpu-performance resource WRITE, SET, low, high, preference, 0)`: from now on the hardware chooses between `low`
//! and `high` percent of its range (0 its slowest, 100 its fastest; `low <= high`), leaning to `ECONOMY` or
//! `PERFORMANCE`. Any window is safe to hold: every speed in it is one the hardware runs at. It stays until the next
//! SET; the kernel's own at boot is the whole range with the firmware's leaning.
//!
//! Both are NotSupported on a CPU whose speed is not the kernel's to read or set (today all but a Transmeta CPU
//! with LongRun, on the 32-bit kernel). SET is NotSupported too where the kernel holds the CPU at its fastest
//! because its time stamp counter follows the clock, and Io where the CPU refuses the window or holds another (READ
//! then reports what it holds). InvalidArgs: a window outside 0..=100, `low > high`, or another leaning.
pub const READ: u64 = 0;
pub const SET: u64 = 1;

/// Leanings: toward saving energy, or toward speed (Transmeta's economy and performance modes).
pub const ECONOMY: u64 = 0;
pub const PERFORMANCE: u64 = 1;

pub const STATE_BYTES: usize = 32;

/// The CPU's state, as READ writes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// What it runs at now: its clock, its core voltage and where that is in its range (0..=100).
    pub mhz: u32,
    pub millivolts: u32,
    pub percent: u8,
    /// The window it may choose from, in percent of its range, and its leaning.
    pub low: u8,
    pub high: u8,
    pub performance: bool,
    /// The slowest and fastest it can run, and how many speeds it has: 0 where the CPU doesn't say.
    pub lowest_mhz: u32,
    pub highest_mhz: u32,
    pub levels: u32,
}

impl State {
    /// Little endian: `u32 mhz`, `u32 millivolts`, `u8 percent`, `u8 low`, `u8 high`, `u8 flags` (bit 0
    /// performance), `u32 lowest_mhz`, `u32 highest_mhz`, `u32 levels`, eight zero bytes.
    pub fn encode(&self) -> [u8; STATE_BYTES] {
        let mut out = [0; STATE_BYTES];
        out[0..4].copy_from_slice(&self.mhz.to_le_bytes());
        out[4..8].copy_from_slice(&self.millivolts.to_le_bytes());
        out[8] = self.percent;
        out[9] = self.low;
        out[10] = self.high;
        out[11] = self.performance as u8;
        out[12..16].copy_from_slice(&self.lowest_mhz.to_le_bytes());
        out[16..20].copy_from_slice(&self.highest_mhz.to_le_bytes());
        out[20..24].copy_from_slice(&self.levels.to_le_bytes());
        out
    }

    /// None for a record READ can't have written: a percentage over 100, a window the wrong way round, unknown flags
    /// or a nonzero reserved byte.
    pub fn decode(bytes: &[u8; STATE_BYTES]) -> Option<Self> {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let state = State {
            mhz: word(0),
            millivolts: word(4),
            percent: bytes[8],
            low: bytes[9],
            high: bytes[10],
            performance: bytes[11] & 1 != 0,
            lowest_mhz: word(12),
            highest_mhz: word(16),
            levels: word(20),
        };
        let valid = state.percent <= 100
            && state.low <= state.high
            && state.high <= 100
            && bytes[11] & !1 == 0
            && bytes[24..].iter().all(|&b| b == 0);
        valid.then_some(state)
    }
}

/// Checks SET's operands: the window and the leaning, as the kernel takes them.
pub fn window(low: u64, high: u64, preference: u64) -> Option<(u8, u8, bool)> {
    (low <= high && high <= 100 && preference <= PERFORMANCE).then_some((low as u8, high as u8, preference == PERFORMANCE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_and_refuses_what_read_cannot_write() {
        let state = State {
            mhz: 533,
            millivolts: 1100,
            percent: 33,
            low: 0,
            high: 100,
            performance: false,
            lowest_mhz: 300,
            highest_mhz: 867,
            levels: 8,
        };
        let bytes = state.encode();
        assert_eq!(State::decode(&bytes), Some(state));
        assert_eq!(&bytes[..12], &[0x15, 2, 0, 0, 0x4c, 4, 0, 0, 33, 0, 100, 0]);
        let mut bad = bytes;
        bad[8] = 101;
        assert_eq!(State::decode(&bad), None);
        let mut bad = bytes;
        (bad[9], bad[10]) = (60, 40);
        assert_eq!(State::decode(&bad), None);
        let mut bad = bytes;
        bad[11] = 2;
        assert_eq!(State::decode(&bad), None);
        let mut bad = bytes;
        bad[31] = 1;
        assert_eq!(State::decode(&bad), None);
        let performance = State { performance: true, ..state };
        assert_eq!(State::decode(&performance.encode()), Some(performance));
    }

    #[test]
    fn set_takes_only_a_window_inside_the_range_and_a_known_leaning() {
        assert_eq!(window(0, 100, ECONOMY), Some((0, 100, false)));
        assert_eq!(window(0, 100, PERFORMANCE), Some((0, 100, true)));
        assert_eq!(window(40, 40, ECONOMY), Some((40, 40, false)));
        assert_eq!(window(60, 40, ECONOMY), None);
        assert_eq!(window(0, 101, ECONOMY), None);
        assert_eq!(window(0, u64::MAX, ECONOMY), None);
        assert_eq!(window(0, 100, 2), None);
    }
}
