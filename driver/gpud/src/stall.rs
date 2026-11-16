//! Says when a ring with work on it stops finishing work, and what it was doing, while there's still a client alive to
//! notice: windowd and the wait for ring space both give up after 500 ms. A ring that counts as stalled ends a gpud run
//! under an init `service` line, and the next run resets the GPU (stop.rs `hung`); elsewhere a hung ring stays hung,
//! and these reports are how a hang shows up as a hang. A ring that recovers says after how long, which tells a long
//! job from a stuck one.
use std::collections::HashMap;

/// How long after its last progress a ring is reported, in ms. The first is before anything gives up.
const REPORTS_MS: [u64; 4] = [300, 2_000, 10_000, 60_000];
/// From this report a ring counts as stalled, not slow: longer than any job should run, and a client's wait then fails.
const STALLED_REPORT: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// No progress for this long, with work on the ring.
    Stalled(u64),
    /// Progress again, after this long, following a report.
    Advanced(u64),
}

#[derive(Clone, Copy)]
struct Ring {
    completed: u32,
    since_ms: u64,
    reports: usize,
}

/// What each ring has done. Fences wrap at 32 bits.
#[derive(Default)]
pub struct Watch {
    rings: HashMap<i32, Ring>,
}

impl Watch {
    /// A ring's state now: the last fence completed and the last one submitted. Something to say, if anything.
    pub fn observe(&mut self, ring: i32, now_ms: u64, completed: u32, target: u32) -> Option<Note> {
        let state = self.rings.entry(ring).or_insert(Ring { completed, since_ms: now_ms, reports: 0 });
        let idle = target.wrapping_sub(completed) as i32 <= 0;
        if completed != state.completed || idle {
            let elapsed = now_ms - state.since_ms;
            let reported = state.reports > 0;
            *state = Ring { completed, since_ms: now_ms, reports: 0 };
            return reported.then_some(Note::Advanced(elapsed));
        }
        let elapsed = now_ms - state.since_ms;
        if REPORTS_MS.get(state.reports).is_some_and(|&due| elapsed >= due) {
            state.reports += 1;
            return Some(Note::Stalled(elapsed));
        }
        None
    }

    /// Whether this ring has gone so long without progress that it counts as stalled. Progress clears this.
    pub fn stalled(&self, ring: i32) -> bool {
        self.rings.get(&ring).is_some_and(|state| state.reports > STALLED_REPORT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_keeping_up_says_nothing() {
        let mut w = Watch::default();
        for t in 0..100 {
            assert_eq!(w.observe(1, t * 100, t as u32, t as u32 + 1), None);
        }
    }

    #[test]
    fn an_idle_ring_says_nothing_however_long() {
        let mut w = Watch::default();
        assert_eq!(w.observe(1, 0, 5, 5), None);
        assert_eq!(w.observe(1, 100_000, 5, 5), None);
    }

    #[test]
    fn a_stuck_ring_is_reported_at_each_step_once() {
        let mut w = Watch::default();
        assert_eq!(w.observe(1, 1000, 5, 6), None);
        assert_eq!(w.observe(1, 1299, 5, 6), None);
        assert_eq!(w.observe(1, 1300, 5, 6), Some(Note::Stalled(300)));
        assert_eq!(w.observe(1, 1400, 5, 6), None);
        assert_eq!(w.observe(1, 3100, 5, 7), Some(Note::Stalled(2100)));
        assert_eq!(w.observe(1, 11_000, 5, 7), Some(Note::Stalled(10_000)));
        assert_eq!(w.observe(1, 61_000, 5, 7), Some(Note::Stalled(60_000)));
        assert_eq!(w.observe(1, 900_000, 5, 7), None);
    }

    #[test]
    fn a_long_job_says_how_long_when_it_finishes() {
        let mut w = Watch::default();
        w.observe(1, 0, 5, 6);
        assert_eq!(w.observe(1, 400, 5, 6), Some(Note::Stalled(400)));
        assert_eq!(w.observe(1, 700, 6, 6), Some(Note::Advanced(700)));
        assert_eq!(w.observe(1, 800, 6, 7), None);
        assert_eq!(w.observe(1, 999, 6, 7), None);
        assert_eq!(w.observe(1, 1000, 6, 7), Some(Note::Stalled(300)));
    }

    #[test]
    fn progress_with_more_to_do_restarts_the_clock_quietly() {
        let mut w = Watch::default();
        w.observe(1, 0, 5, 9);
        assert_eq!(w.observe(1, 250, 6, 9), None);
        assert_eq!(w.observe(1, 500, 6, 9), None);
        assert_eq!(w.observe(1, 550, 6, 9), Some(Note::Stalled(300)));
    }

    #[test]
    fn a_ring_stalls_at_ten_seconds_and_progress_clears_it() {
        let mut w = Watch::default();
        w.observe(1, 0, 5, 6);
        w.observe(1, 300, 5, 6);
        w.observe(1, 2_000, 5, 6);
        assert!(!w.stalled(1));
        w.observe(1, 9_999, 5, 6);
        assert!(!w.stalled(1));
        w.observe(1, 10_000, 5, 6);
        assert!(w.stalled(1));
        assert!(!w.stalled(2));
        w.observe(1, 10_050, 6, 7);
        assert!(!w.stalled(1));
    }

    #[test]
    fn a_long_job_that_ends_never_counts_as_stalled() {
        let mut w = Watch::default();
        w.observe(1, 0, 5, 6);
        w.observe(1, 300, 5, 6);
        w.observe(1, 2_000, 5, 6);
        assert!(!w.stalled(1));
        w.observe(1, 2_050, 6, 6);
        assert!(!w.stalled(1));
    }

    #[test]
    fn fences_wrap() {
        let mut w = Watch::default();
        assert_eq!(w.observe(1, 0, u32::MAX, 1), None);
        assert_eq!(w.observe(1, 300, u32::MAX, 1), Some(Note::Stalled(300)));
        assert_eq!(w.observe(1, 400, 1, 1), Some(Note::Advanced(400)));
    }

    #[test]
    fn rings_are_watched_apart() {
        let mut w = Watch::default();
        w.observe(1, 0, 5, 6);
        w.observe(2, 0, 8, 8);
        assert_eq!(w.observe(2, 300, 8, 8), None);
        assert_eq!(w.observe(1, 300, 5, 6), Some(Note::Stalled(300)));
    }
}
