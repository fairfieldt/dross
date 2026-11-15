//! Touch latency samples, summarised every `WINDOW` frames: how long a touch frame took from one point to another,
//! in microseconds. The window server measures a frame's report time (`TouchFrame::time`, set by its driver) to its
//! own read of the seat; qcom-touchd measures its attention interrupt to its seat write. Each logs one line a window,
//! so a session's latency can be read off the running machine's log (dross/phone/touch_latency.py).

/// Frames per summary line.
pub const WINDOW: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub frames: usize,
    pub p50: u32,
    pub p95: u32,
    pub max: u32,
}

pub struct Samples {
    us: [u32; WINDOW],
    n: usize,
}
impl Default for Samples {
    fn default() -> Self {
        Self { us: [0; WINDOW], n: 0 }
    }
}
impl Samples {
    /// One frame's latency from `from` to `to` on the monotonic clock (ns). A summary when the window fills.
    pub fn add(&mut self, from: u64, to: u64) -> Option<Summary> {
        if from == 0 || to < from {
            return None;
        }
        self.us[self.n] = ((to - from) / 1000).min(u64::from(u32::MAX)) as u32;
        self.n += 1;
        if self.n == WINDOW { self.take() } else { None }
    }
    /// The frames so far (a session ending), if any.
    pub fn take(&mut self) -> Option<Summary> {
        let n = core::mem::take(&mut self.n);
        if n == 0 {
            return None;
        }
        let window = &mut self.us[..n];
        window.sort_unstable();
        Some(Summary { frames: n, p50: window[(n - 1) / 2], p95: window[(n - 1) * 95 / 100], max: window[n - 1] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_full_window_summarises_and_starts_again() {
        let mut s = Samples::default();
        for i in 0..WINDOW as u64 - 1 {
            assert_eq!(s.add(1_000_000, 1_000_000 + (i + 1) * 1000), None);
        }
        let summary = s.add(1_000_000, 1_000_000 + WINDOW as u64 * 1000).unwrap();
        assert_eq!(summary, Summary { frames: WINDOW, p50: 128, p95: 243, max: 256 });
        assert_eq!(s.take(), None);
    }
    #[test]
    fn frames_without_a_time_or_from_the_future_are_left_out() {
        let mut s = Samples::default();
        assert_eq!(s.add(0, 5), None);
        assert_eq!(s.add(9, 5), None);
        s.add(1000, 4000);
        assert_eq!(s.take(), Some(Summary { frames: 1, p50: 3, p95: 3, max: 3 }));
    }
}
