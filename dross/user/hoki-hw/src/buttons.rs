// SPDX-License-Identifier: GPL-2.0-only
//! Debounced button tracker for Fossil Gen 6 TLMM active-low side pushers + PM660 PON crown button.

use crate::protocol::{ButtonId, InputEvent};

pub const TLMM_IN_OUT_OFFSET: u64 = 0x04;
pub const DEBOUNCE_SAMPLES: u8 = 2;

#[derive(Clone, Copy, Debug)]
struct Debouncer {
    stable: bool,
    candidate: bool,
    count: u8,
}

impl Debouncer {
    const fn new() -> Self {
        Self { stable: false, candidate: false, count: 0 }
    }

    fn update(&mut self, raw_pressed: bool) -> Option<bool> {
        if raw_pressed == self.stable {
            self.candidate = raw_pressed;
            self.count = 0;
            return None;
        }
        if raw_pressed == self.candidate {
            self.count = self.count.saturating_add(1);
        } else {
            self.candidate = raw_pressed;
            self.count = 1;
        }
        if self.count >= DEBOUNCE_SAMPLES {
            self.stable = raw_pressed;
            self.count = 0;
            Some(self.stable)
        } else {
            None
        }
    }
}

/// Tracks the 4 Fossil Gen 6 physical buttons (Top, Crown, Bottom, Fn1) and emits edge events.
pub struct ButtonTracker {
    buttons: [Debouncer; 4],
}

impl ButtonTracker {
    pub const fn new() -> Self {
        Self { buttons: [Debouncer::new(); 4] }
    }

    /// Feed current raw pressed states `[top, crown, bottom, fn1]` and emit any debounced transitions.
    pub fn poll<F: FnMut(InputEvent)>(&mut self, raw: [bool; 4], mut emit: F) {
        const IDS: [ButtonId; 4] = [ButtonId::Top, ButtonId::Crown, ButtonId::Bottom, ButtonId::Fn1];
        for i in 0..4 {
            if let Some(pressed) = self.buttons[i].update(raw[i]) {
                emit(InputEvent::Button { id: IDS[i], pressed });
            }
        }
    }
}

impl Default for ButtonTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Active-low TLMM GPIO input helper: returns `true` when pressed (bit 0 == 0).
pub const fn tlmm_active_low_pressed(in_out_reg: u32) -> bool {
    (in_out_reg & 1) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[test]
    fn debounces_glitches_and_emits_press_release() {
        let mut tracker = ButtonTracker::new();
        let mut events = Vec::new();
        // Single-sample glitch ignored
        tracker.poll([true, false, false, false], |e| events.push(e));
        tracker.poll([false, false, false, false], |e| events.push(e));
        assert!(events.is_empty());

        // Two consecutive pressed samples -> press emitted
        tracker.poll([false, true, false, false], |e| events.push(e));
        tracker.poll([false, true, false, false], |e| events.push(e));
        assert_eq!(events, std::vec![InputEvent::Button { id: ButtonId::Crown, pressed: true }]);

        // Two consecutive released samples -> release emitted
        events.clear();
        tracker.poll([false, false, false, false], |e| events.push(e));
        tracker.poll([false, false, false, false], |e| events.push(e));
        assert_eq!(events, std::vec![InputEvent::Button { id: ButtonId::Crown, pressed: false }]);
    }
}
