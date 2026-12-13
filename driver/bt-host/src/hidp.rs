//! HID Profile (HIDP), boot protocol on a BR/EDR link. Unlike HID over GATT, there is a
//! control L2CAP channel and a separate interrupt channel; each carries one transaction per
//! SDU. Boot reports have fixed report IDs (HID Profile 1.1.1, "Boot Protocol").
//!
//! One `Boot` belongs to *one* encrypted, authenticated peer and its two configured channels.
//! Pairing, checking the peer/handle, opening channels, and disconnecting on loss of encryption
//! are the owner's responsibility. This module never opens a link or trusts a Class of Device
//! as evidence of authentication.

pub mod channels;
pub mod security;
pub mod session;

use crate::hid;

pub const CONTROL_PSM: u16 = 0x0011;
pub const INTERRUPT_PSM: u16 = 0x0013;

/// The role the user selected when pairing. The role of a bonded peer must not widen on reconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Keyboard,
    Mouse,
    Combo,
}

impl Device {
    /// Major class peripheral, with keyboard and/or pointing device minor class bits.
    /// Useful for choosing the role to offer, not for admitting a link.
    pub fn from_class(class: u32) -> Option<Self> {
        if (class >> 8) & 0x1f != 5 {
            return None;
        }
        match (class >> 6) & 3 {
            1 => Some(Self::Keyboard),
            2 => Some(Self::Mouse),
            3 => Some(Self::Combo),
            _ => None,
        }
    }
}

/// A complete boot report; intentionally no `Debug`: input is not for logs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Keyboard([u8; 8]),
    Mouse { buttons: u8, dx: i32, dy: i32, wheel: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Waiting { until_ms: u64 },
    Ready,
    Closed,
}

/// State from opening both L2CAP channels to losing either. No allocation and no input buffering.
pub struct Boot {
    device: Device,
    state: State,
}

impl Boot {
    /// Begin with SET_PROTOCOL(boot) on control. Do not expose a usable input device until the
    /// peer's successful HANDSHAKE: HID devices start in report protocol, which may be arbitrary.
    pub fn start(device: Device, now_ms: u64) -> (Self, [u8; 1]) {
        let state = State::Waiting { until_ms: now_ms.saturating_add(5_000) };
        (Self { device, state }, [0x70])
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn tick(&mut self, now_ms: u64) {
        if matches!(self.state, State::Waiting { until_ms } if now_ms >= until_ms) {
            self.close();
        }
    }

    /// HANDSHAKE success or refusal of SET_PROTOCOL. A Virtual Cable Unplug (HID_CONTROL 5)
    /// ends this session too; it must never introduce a new pairing. The owner handles unbonding.
    pub fn control(&mut self, sdu: &[u8], now_ms: u64) {
        self.tick(now_ms);
        if sdu == [0x15] {
            self.close();
        } else if matches!(self.state, State::Waiting { .. }) {
            // Nothing else expected here: no fallback to guessing report-protocol layouts.
            self.state = if sdu == [0x00] { State::Ready } else { State::Closed };
        }
    }

    /// DATA(Input) only, *on this session's interrupt channel*. A mouse can't send keystrokes.
    /// Ignore error/rollover keyboard arrays rather than interpreting them as six key releases.
    pub fn interrupt(&self, sdu: &[u8]) -> Option<Input> {
        if self.state != State::Ready {
            return None;
        }
        match (self.device, sdu) {
            (Device::Keyboard | Device::Combo, [0xa1, 1, report @ ..]) if report.len() == 8 => {
                let keys = hid::keyboard(report)?;
                if keys[1] != 0 || keys[2..].iter().any(|k| (1..=3).contains(k)) {
                    return None;
                }
                Some(Input::Keyboard(keys))
            }
            (Device::Mouse | Device::Combo, [0xa1, 2, report @ ..]) if matches!(report.len(), 3 | 4) => {
                let (buttons, dx, dy, wheel) = hid::mouse(report)?;
                Some(Input::Mouse { buttons, dx, dy, wheel })
            }
            _ => None,
        }
    }

    /// Either channel, authentication or encryption was lost: discard outstanding state. The
    /// seat writer releases any keys/buttons it delivered. A later link starts at SET_PROTOCOL.
    pub fn close(&mut self) {
        self.state = State::Closed;
    }
}
