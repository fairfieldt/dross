//! Trusted window input state, independent of any document's owned gestures.
use oscar_desktop::protocol::{Input, Key, KeyState, Mods};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Seat {
    modifiers: Mods,
    normalized_keyboard: bool,
    pub primary: bool,
    pub back: bool,
    pub forward: bool,
}

impl Seat {
    pub fn modifiers(&self) -> Mods {
        self.modifiers
    }

    pub fn focus(&mut self, focused: bool) {
        if !focused {
            *self = Self::default();
        }
    }

    /// Observe before Chrome shortcuts and document ownership can filter input.
    pub fn observe(&mut self, input: Input) {
        match input {
            Input::Pointer { down, .. } => self.primary = down,
            Input::Key {
                usage: 0,
                logical: Key::Back,
                state,
                ..
            } => self.back = state != KeyState::Release,
            Input::Key {
                usage: 0,
                logical: Key::Forward,
                state,
                ..
            } => self.forward = state != KeyState::Release,
            Input::Key { mods, .. } => {
                self.modifiers = mods;
                self.normalized_keyboard = true;
            }
            Input::KeyboardState { modifiers, .. } => {
                // This byte is USB HID, not Mods. It contains no lock/layout
                // identity. It may arrive after translated Keys were drained.
                // Preserve known Caps and a known right-Alt interpretation;
                // AltGr layouts intentionally omit ALT in native Key.mods.
                // A dropped normalized right-Alt transition cannot be fully
                // reconstructed without richer native layout metadata.
                let mut mods = self.modifiers.0 & Mods::CAPS;
                for (hid, flag) in [(0x11, Mods::CTRL), (0x22, Mods::SHIFT), (0x88, Mods::SUPER)] {
                    if modifiers & hid != 0 {
                        mods |= flag;
                    }
                }
                if modifiers & 0x04 != 0
                    || (modifiers & 0x40 != 0
                        && (!self.normalized_keyboard || self.modifiers.has(Mods::ALT)))
                {
                    mods |= Mods::ALT;
                }
                self.modifiers = Mods(mods);
            }
            // SecondaryPress is an atomic down/up, not a held-button report.
            _ => {}
        }
    }
}

/// Key transitions owned by one document. A physical snapshot never adds keys.
#[derive(Default)]
pub struct OwnedKeys(Vec<(u8, Key)>);

impl OwnedKeys {
    pub fn transition(&mut self, usage: u8, logical: Key, state: KeyState) -> bool {
        let at = self.0.iter().position(|(held_usage, held_key)| {
            if usage == 0 {
                *held_usage == 0 && *held_key == logical
            } else {
                *held_usage == usage
            }
        });
        if state != KeyState::Press && at.is_none() {
            return false;
        }
        if let Some(at) = at {
            self.0.remove(at);
        }
        if state != KeyState::Release {
            self.0.push((usage, logical));
        }
        true
    }

    pub fn take(&mut self) -> Vec<(u8, Key)> {
        std::mem::take(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(usage: u8, logical: Key, state: KeyState, mods: u8) -> Input {
        Input::Key {
            usage,
            logical,
            state,
            mods: Mods(mods),
        }
    }

    #[test]
    fn commit_discards_dom_ownership_but_physical_control_release_still_clears_seat() {
        let mut seat = Seat::default();
        let mut owned = OwnedKeys::default();
        seat.observe(key(0xe0, Key::Control, KeyState::Press, Mods::CTRL));
        assert!(owned.transition(0xe0, Key::Control, KeyState::Press));
        // Ctrl-R belongs to Chrome; its modifier press was seen by the page.
        seat.observe(key(21, Key::Character('r'), KeyState::Press, Mods::CTRL));
        assert!(seat.modifiers().has(Mods::CTRL));
        owned = OwnedKeys::default();
        seat.observe(key(0xe0, Key::Control, KeyState::Release, 0));
        assert!(!owned.transition(0xe0, Key::Control, KeyState::Release));
        assert_eq!(seat.modifiers(), Mods::default());
        seat.observe(Input::Pointer {
            x: 120,
            y: 132,
            down: true,
        });
        assert!(seat.primary);
        assert!(!seat.modifiers().shortcut());
    }

    #[test]
    fn mouse_navigation_keys_do_not_erase_actual_keyboard_modifiers() {
        let mut seat = Seat::default();
        seat.observe(key(0xe0, Key::Control, KeyState::Press, Mods::CTRL));
        for logical in [Key::Back, Key::Forward] {
            seat.observe(key(0, logical, KeyState::Press, 0));
            assert!(seat.modifiers().has(Mods::CTRL));
            assert!(if logical == Key::Back {
                seat.back
            } else {
                seat.forward
            });
            seat.observe(key(0, logical, KeyState::Release, 0));
            assert!(seat.modifiers().has(Mods::CTRL));
        }
        assert!(!seat.back && !seat.forward);
    }

    #[test]
    fn raw_hid_snapshot_is_decoded_and_does_not_create_dom_key_ownership() {
        let mut seat = Seat::default();
        let mut owned = OwnedKeys::default();
        for hid in [0x01, 0x10] {
            seat.observe(Input::KeyboardState {
                modifiers: hid,
                keys: [4, 0, 0, 0, 0, 0],
            });
            assert_eq!(seat.modifiers(), Mods(Mods::CTRL));
            assert!(!owned.transition(4, Key::Character('a'), KeyState::Release));
        }
        for (hid, flag) in [
            (0x02, Mods::SHIFT),
            (0x20, Mods::SHIFT),
            (0x04, Mods::ALT),
            (0x40, Mods::ALT),
            (0x08, Mods::SUPER),
            (0x80, Mods::SUPER),
        ] {
            seat.observe(Input::KeyboardState {
                modifiers: hid,
                keys: [0; 6],
            });
            assert_eq!(seat.modifiers(), Mods(flag));
        }
    }

    #[test]
    fn translated_layout_modifiers_override_raw_fallback_and_caps_are_not_hid_bits() {
        let mut seat = Seat::default();
        seat.observe(Input::KeyboardState {
            modifiers: 0x40,
            keys: [0; 6],
        });
        assert_eq!(seat.modifiers(), Mods(Mods::ALT));
        // On an AltGr layout, native Key.mods intentionally omits ALT.
        seat.observe(key(0xe6, Key::Alt, KeyState::Press, 0));
        // Native windowd commonly drains translated Keys before releasing the
        // coalesced raw snapshot. It must not restore ALT after that Key.
        seat.observe(Input::KeyboardState {
            modifiers: 0x40,
            keys: [0; 6],
        });
        assert_eq!(seat.modifiers(), Mods::default());
        seat.observe(key(0x39, Key::CapsLock, KeyState::Press, Mods::CAPS));
        seat.observe(Input::KeyboardState {
            modifiers: 0x40,
            keys: [0; 6],
        });
        assert_eq!(seat.modifiers(), Mods(Mods::CAPS));
        seat.focus(false);
        seat.focus(true);
        seat.observe(Input::KeyboardState {
            modifiers: 0x40,
            keys: [0; 6],
        });
        assert_eq!(seat.modifiers(), Mods(Mods::ALT));
    }

    #[test]
    fn raw_snapshots_repair_lost_unambiguous_modifiers_and_clear_stale_control() {
        let mut seat = Seat::default();
        seat.observe(key(4, Key::Character('a'), KeyState::Press, 0));
        // SeatKey can be dropped under upstream backpressure; the retained
        // raw report must still repair unambiguous physical modifier groups.
        seat.observe(Input::KeyboardState {
            modifiers: 0x01,
            keys: [0; 6],
        });
        assert_eq!(seat.modifiers(), Mods(Mods::CTRL));
        seat.observe(Input::KeyboardState {
            modifiers: 0,
            keys: [0; 6],
        });
        assert_eq!(seat.modifiers(), Mods::default());
    }

    #[test]
    fn canceling_document_keys_does_not_change_the_physical_seat() {
        let mut seat = Seat::default();
        let mut owned = OwnedKeys::default();
        for (usage, logical) in [(0xe0, Key::Control), (25, Key::Character('v'))] {
            seat.observe(key(usage, logical, KeyState::Press, Mods::CTRL));
            assert!(owned.transition(usage, logical, KeyState::Press));
        }
        assert_eq!(owned.take().len(), 2);
        assert!(seat.modifiers().has(Mods::CTRL));
        seat.observe(key(0xe0, Key::Control, KeyState::Release, 0));
        seat.observe(key(25, Key::Character('v'), KeyState::Release, 0));
        assert!(!owned.transition(25, Key::Character('v'), KeyState::Release));
        assert_eq!(seat.modifiers(), Mods::default());
    }

    #[test]
    fn suppressed_pointer_release_and_delayed_focus_do_not_lose_physical_state() {
        let mut seat = Seat::default();
        seat.focus(false);
        seat.observe(Input::Pointer {
            x: 120,
            y: 92,
            down: true,
        });
        seat.focus(true);
        assert!(seat.primary);
        // The old document may have discarded this gesture; its physical Up
        // still reaches the seat before any DOM ownership filter.
        seat.observe(Input::Pointer {
            x: 120,
            y: 92,
            down: false,
        });
        assert!(!seat.primary);
        seat.observe(Input::SecondaryPress { x: 120, y: 92 });
        assert!(!seat.primary);
        seat.observe(key(0xe0, Key::Control, KeyState::Press, Mods::CTRL));
        seat.focus(false);
        assert!(!seat.primary && !seat.back && !seat.forward);
        assert_eq!(seat.modifiers(), Mods::default());
        seat.focus(true);
        assert_eq!(seat.modifiers(), Mods::default());
    }

    #[test]
    fn ownership_matches_physical_usage_when_layout_changes_between_press_and_release() {
        let mut owned = OwnedKeys::default();
        assert!(owned.transition(4, Key::Character('a'), KeyState::Press));
        assert!(owned.transition(4, Key::Character('A'), KeyState::Release));
        assert!(!owned.transition(4, Key::Character('a'), KeyState::Repeat));
    }
}
