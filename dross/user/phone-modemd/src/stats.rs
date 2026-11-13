//! What a location session has seen, reduced to what the protocol may say:
//! satellites in view and heard, best C/N0, fix and time to first fix. The
//! position in a report or sentence is never read.
use alloc::vec::Vec;
use oscar_location_control::{State, Status};
use qcom_loc::nmea::{self, Sentence, Talker};

/// A satellite counts as heard for this long after its last signal.
pub const HEARD_MS: u64 = 3_000;

#[derive(Default)]
pub struct Stats {
    /// Satellites in view per constellation (GP, GL, GA, GB), from the latest GSV.
    in_view: [u8; 4],
    /// (constellation, PRN, last time with C/N0 > 0, ms since start).
    heard: Vec<(u8, u16, u64)>,
    best: u8,
    fix: bool,
    first_fix_ms: Option<u32>,
}

fn talker(t: Talker) -> Option<u8> {
    Some(match t {
        Talker::Gp => 0,
        Talker::Gl => 1,
        Talker::Ga => 2,
        Talker::Gb => 3,
        _ => return None,
    })
}

impl Stats {
    /// One NMEA indication's sentences, `t_ms` after Start.
    pub fn nmea(&mut self, text: &str, t_ms: u64) {
        for line in nmea::lines(text) {
            let Ok(Sentence::Gsv(who, g)) = nmea::parse(line) else { continue };
            let Some(i) = talker(who) else { continue };
            self.in_view[usize::from(i)] = g.in_view;
            for sat in &g.satellites[..usize::from(g.count).min(4)] {
                let Some(snr) = sat.snr_dbhz.filter(|s| *s > 0) else { continue };
                self.best = self.best.max(snr);
                match self.heard.iter().position(|h| h.0 == i && h.1 == sat.prn) {
                    Some(n) => self.heard[n].2 = t_ms,
                    None if self.heard.len() < 256 => self.heard.push((i, sat.prn, t_ms)),
                    None => {}
                }
            }
        }
    }
    /// A position report's session status (0 is success) and whether it carried
    /// coordinates; the coordinates themselves are not passed in.
    pub fn position(&mut self, status: u32, has_coordinates: bool, t_ms: u64) {
        self.fix = status == 0 && has_coordinates;
        if self.fix && self.first_fix_ms.is_none() {
            self.first_fix_ms = Some(t_ms.min(u32::MAX as u64 - 1) as u32);
        }
    }
    /// When the session's first fix came, in ms after Start.
    pub fn first_fix_ms(&self) -> Option<u32> {
        self.first_fix_ms
    }
    pub fn heard(&self, t_ms: u64) -> u8 {
        self.heard.iter().filter(|h| t_ms.saturating_sub(h.2) < HEARD_MS).count().min(255) as u8
    }
    pub fn in_view(&self) -> u8 {
        self.in_view.iter().fold(0u8, |a, b| a.saturating_add(*b))
    }
    /// The protocol's Status for a session that started `t_ms` ago. `failed`
    /// marks a session the client gave up on.
    pub fn status(&self, t_ms: u64, failed: bool) -> Status {
        let state = if failed {
            State::Failed
        } else if self.fix {
            State::Fix
        } else {
            State::Searching
        };
        Status {
            state,
            in_view: self.in_view(),
            heard: self.heard(t_ms),
            best_cn0: self.best,
            since_start_ms: t_ms.clamp(1, u32::MAX as u64) as u32,
            // A fix state needs a first-fix time; a failed one may keep it.
            first_fix_ms: self.first_fix_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gsv(talker: &str, in_view: u8, sats: &[(u16, u8)]) -> alloc::string::String {
        let mut body = alloc::format!("{talker}GSV,1,1,{in_view:02}");
        for (prn, snr) in sats {
            body.push_str(&alloc::format!(",{prn:02},45,180,{snr:02}"));
        }
        let sum = body.bytes().fold(0u8, |a, b| a ^ b);
        alloc::format!("${body}*{sum:02X}")
    }

    #[test]
    fn satellites_in_view_add_up_across_constellations_and_heard_ages_out() {
        let mut s = Stats::default();
        s.nmea(&gsv("GP", 7, &[(3, 21), (8, 0), (11, 17)]), 1_000);
        s.nmea(&gsv("GL", 4, &[(70, 15)]), 1_000);
        assert_eq!((s.in_view(), s.heard(1_000), s.best), (11, 3, 21));
        assert_eq!(s.heard(1_000 + HEARD_MS), 0, "a satellite not heard for 3 s is not heard");
        let st = s.status(4_500, false);
        assert_eq!((st.state, st.in_view, st.heard, st.best_cn0, st.first_fix_ms), (State::Searching, 11, 0, 21, None));
    }

    #[test]
    fn a_fix_needs_success_and_coordinates_and_its_time_is_kept() {
        let mut s = Stats::default();
        s.position(1, false, 2_000);
        assert_eq!(s.status(2_000, false).state, State::Searching);
        s.position(0, false, 3_000);
        assert_eq!(s.status(3_000, false).state, State::Searching);
        s.position(0, true, 41_000);
        s.position(1, false, 42_000);
        s.position(0, true, 43_000);
        let st = s.status(44_000, false);
        assert_eq!((st.state, st.first_fix_ms), (State::Fix, Some(41_000)));
        assert!(oscar_location_control::wire::encode_status(&st).is_ok());
    }

    #[test]
    fn a_bad_sentence_changes_nothing() {
        let mut s = Stats::default();
        s.nmea("$GPGSV,1,1,07,03,45,180,21*00", 1_000);
        s.nmea("garbage", 1_000);
        assert_eq!((s.in_view(), s.heard(1_000)), (0, 0));
    }
}
