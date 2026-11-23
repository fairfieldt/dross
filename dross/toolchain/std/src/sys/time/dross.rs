// Based on Rust 1.99.1 sys/time/unsupported.rs (MIT OR Apache-2.0).
use crate::time::Duration;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Instant(Duration);

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct SystemTime(Duration);

// Store durations from the start of the signed 64-bit Unix seconds range.
// This keeps ordering and subtraction exact across the Unix epoch.
pub const UNIX_EPOCH: SystemTime = SystemTime(Duration::from_secs(1 << 63));

impl Instant {
    pub fn now() -> Instant {
        Instant(Duration::from_nanos(unsafe {
            crate::sys::pal::dross_host_clock()
        }))
    }

    pub fn checked_sub_instant(&self, other: &Instant) -> Option<Duration> {
        self.0.checked_sub(other.0)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<Instant> {
        Some(Instant(self.0.checked_add(*other)?))
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<Instant> {
        Some(Instant(self.0.checked_sub(*other)?))
    }
}

impl SystemTime {
    pub const MAX: SystemTime = SystemTime(Duration::MAX);

    pub const MIN: SystemTime = SystemTime(Duration::ZERO);

    pub fn now() -> SystemTime {
        unsafe extern "C" {
            fn dross_host_walltime(seconds: *mut u64, nanos: *mut u32) -> bool;
        }
        let (mut seconds, mut nanos) = (0, 0);
        assert!(
            unsafe { dross_host_walltime(&mut seconds, &mut nanos) },
            "no boot wall clock provided"
        );
        UNIX_EPOCH
            .checked_add_duration(&Duration::new(seconds, nanos))
            .expect("wall clock exceeds SystemTime range")
    }

    pub fn sub_time(&self, other: &SystemTime) -> Result<Duration, Duration> {
        self.0.checked_sub(other.0).ok_or_else(|| other.0 - self.0)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime(self.0.checked_add(*other)?))
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime(self.0.checked_sub(*other)?))
    }
}
