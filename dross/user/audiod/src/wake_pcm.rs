//! PCM at the OnePlus 6 recognizer boundary. One converter per utterance, bound to one
//! trusted route. Consumes mono signed little-endian PCM, not HCI/SCO packets. This
//! is only sample conversion, not microphone authority or proof of a current lease.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Route {
    BuiltIn48k,
    Headset16k,
}

// 63-tap Blackman-windowed sinc at 6500/48000, rounded to Q15 with unity DC gain.
// Keep the delay line between periods, never between sessions. Group delay: 31 input samples.
const TAPS: [i16; 63] = [
    0, 0, -1, -3, -5, -1, 10, 23, 21, -6, -50, -76, -45, 50, 156, 178, 50, -190, -381, -328, 37,
    537, 802, 496, -389, -1378, -1683, -631, 1860, 5084, 7809, 8876, 7809, 5084, 1860, -631, -1683,
    -1378, -389, 496, 802, 537, 37, -328, -381, -190, 50, 178, 156, 50, -45, -76, -50, -6, 21, 23,
    10, -1, -5, -3, -1, 0, 0,
];

pub struct Converter {
    route: Route,
    delay: [i16; 63],
    write: usize,
    phase: u8,
}
impl Drop for Converter {
    fn drop(&mut self) { for sample in &mut self.delay { unsafe { core::ptr::write_volatile(sample,0); } } }
}
impl Converter {
    pub fn new(route: Route) -> Self {
        Self {
            route,
            delay: [0; 63],
            write: 0,
            phase: 0,
        }
    }
    /// Processes a validated complete or partial ASM period; reject errors before
    /// handing *any* samples to the decoder. The caller discards the utterance on error.
    pub fn feed(
        &mut self,
        route: Route,
        block: &[u8],
        mut sample: impl FnMut(i16),
    ) -> Result<(), dross_abi::Error> {
        let limit = if self.route == Route::BuiltIn48k {
            1920
        } else {
            640
        };
        if self.route != route || block.is_empty() || block.len() % 2 != 0 || block.len() > limit {
            return Err(dross_abi::Error::InvalidArgs);
        }
        for b in block.chunks_exact(2) {
            let s = i16::from_le_bytes([b[0], b[1]]);
            if self.route == Route::Headset16k {
                sample(s);
                continue;
            }
            self.delay[self.write] = s;
            self.write = (self.write + 1) % TAPS.len();
            self.phase += 1;
            if self.phase == 3 {
                self.phase = 0;
                let mut sum = 0i64;
                for (s, tap) in self.delay[self.write..]
                    .iter()
                    .chain(&self.delay[..self.write])
                    .zip(TAPS)
                {
                    sum += i64::from(*s) * i64::from(tap);
                }
                sample(((sum + 16384) >> 15).clamp(i16::MIN as i64, i16::MAX as i64) as i16);
            }
        }
        Ok(())
    }
}

/// Built-in command front end. The real attended period peaked at -56 dBFS
/// (results/wake-word-2235/live-voice-130/console-1.log). Lift a quiet block by at
/// most 30 dB before feature extraction, but never clip or boost a full-level block.
/// Keep the highest peak for this utterance, so a trailing pause cannot pump up noise.
/// No audio history and no heap allocation. Never changes mic hardware or the matcher.
#[derive(Default)]
pub struct CommandLevel { peak: u32 }
impl CommandLevel {
    pub fn apply(&mut self, block:&mut [i16]) {
        let peak=block.iter().map(|x|u32::from(x.unsigned_abs())).max().unwrap_or(0);
        self.peak=self.peak.max(peak);
        let factor=(8192/self.peak.max(1)).clamp(1,32) as i32;
        for x in block { *x=(i32::from(*x)*factor) as i16; }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn level_lifts_quiet_never_clips_or_renews_on_tail(){
        let mut l=CommandLevel::default();let mut a=[0,50,-50];l.apply(&mut a);assert_eq!(a,[0,1600,-1600]);
        let mut b=[i16::MIN,i16::MAX];l.apply(&mut b);assert_eq!(b,[i16::MIN,i16::MAX]);
        l.apply(&mut a);assert_eq!(a,[0,1600,-1600]);
    }
    fn convert(raw: &[u8], size: usize) -> Vec<i16> {
        let mut c = Converter::new(Route::BuiltIn48k);
        let mut v = Vec::new();
        for block in raw.chunks(size) {
            c.feed(Route::BuiltIn48k, block, |s| v.push(s)).unwrap();
        }
        v
    }

    #[test]
    fn period_boundaries_do_not_change_data_or_phase() {
        let raw: Vec<_> = (0..1920i16)
            .flat_map(|n| n.wrapping_mul(997).to_le_bytes())
            .collect();
        let v = convert(&raw, 1920);
        assert_eq!(v.len(), 640);
        assert_eq!(v, convert(&raw, 22));
        assert_eq!(v, convert(&raw, 2));
    }
    #[test]
    fn rejects_out_of_band_energy_and_preserves_dc() {
        // 12 kHz samples, which would alias to 4 kHz if we simply kept every third one.
        let raw: Vec<_> = [0i16, 32000, 0, -32000]
            .into_iter()
            .cycle()
            .take(960)
            .flat_map(i16::to_le_bytes)
            .collect();
        assert!(
            convert(&raw, 1920)[21..]
                .iter()
                .all(|s| s.unsigned_abs() < 32)
        );
        for n in [i16::MIN, -12345, 0, i16::MAX] {
            let raw = n.to_le_bytes().repeat(960);
            assert!(convert(&raw, 1920)[21..].iter().all(|&s| s == n));
        }
    }
    #[test]
    fn independent_sources_and_invalid_periods() {
        let mut c = Converter::new(Route::Headset16k);
        let mut out = Vec::new();
        for (route, block) in [
            (Route::BuiltIn48k, &[0u8; 2][..]),
            (Route::Headset16k, &[]),
            (Route::Headset16k, &[0]),
            (Route::Headset16k, &[0; 642]),
        ] {
            assert!(c.feed(route, block, |s| out.push(s)).is_err());
        }
        assert!(out.is_empty());
        c.feed(Route::Headset16k, &[0, 128, 255, 127], |s| out.push(s))
            .unwrap();
        assert_eq!(out, [i16::MIN, i16::MAX]);
    }
}
