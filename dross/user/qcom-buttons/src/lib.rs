// SPDX-License-Identifier: GPL-2.0-only
//! Key and alert-slider logic for the OnePlus 6, free of hardware access so it is tested on the host.
//! Inputs are raw levels read by the caller: PON real-time status bit 0 (power, 1 = pressed), PM8998 GPIO5 and
//! GPIO6 level bit 0 (volume down and up, 0 = pressed), TLMM pins 126, 52, 24 (slider, 0 = that position).
//! Plan: dross/phone/plans/buttons-vibration-led.md sections 4.3, 4.4 and 6.4.
#![no_std]
#[cfg(test)]
extern crate std;
pub mod ipc;
pub mod worker;
#[cfg(test)]
mod ipc_tests;
#[cfg(test)]
mod worker_tests;
#[cfg(test)]
mod tests;

/// USB HID keyboard usages (Linux `hid-input.c` maps them to key codes 116, 115, 114).
pub const USAGE_POWER: u8 = 0x66;
pub const USAGE_VOLUME_UP: u8 = 0x80;
pub const USAGE_VOLUME_DOWN: u8 = 0x81;
/// Debounce of the volume keys (stock `debounce-interval`, 15 ms). The PON power key is debounced in hardware.
pub const VOLUME_DEBOUNCE_MS: u32 = 15;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Power,
    VolumeUp,
    VolumeDown,
}
impl Key {
    pub const ALL: [Key; 3] = [Key::Power, Key::VolumeUp, Key::VolumeDown];
    pub const fn usage(self) -> u8 {
        match self {
            Key::Power => USAGE_POWER,
            Key::VolumeUp => USAGE_VOLUME_UP,
            Key::VolumeDown => USAGE_VOLUME_DOWN,
        }
    }
    pub const fn index(self) -> usize {
        match self {
            Key::Power => 0,
            Key::VolumeUp => 1,
            Key::VolumeDown => 2,
        }
    }
    pub const fn debounce_ms(self) -> u32 {
        match self {
            Key::Power => 0,
            _ => VOLUME_DEBOUNCE_MS,
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Key::Power => "power",
            Key::VolumeUp => "volup",
            Key::VolumeDown => "voldown",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edge {
    Press,
    Release,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Event {
    pub key: Key,
    pub edge: Edge,
    pub at_ms: u32,
}

/// Reports a level change only after the raw level has held for the debounce time.
#[derive(Clone, Copy, Debug)]
pub struct Debouncer {
    reported: bool,
    candidate: bool,
    since: u32,
    window: u32,
}
impl Debouncer {
    /// Starts with `initial` already reported, so a key held at boot is not an event.
    pub const fn new(initial: bool, now_ms: u32, window_ms: u32) -> Self {
        Debouncer { reported: initial, candidate: initial, since: now_ms, window: window_ms }
    }
    pub const fn pressed(&self) -> bool {
        self.reported
    }
    /// Feed one raw sample (true = pressed); returns the edge when the new level has held for the window.
    pub fn sample(&mut self, now_ms: u32, pressed: bool) -> Option<Edge> {
        if pressed != self.candidate {
            self.candidate = pressed;
            self.since = now_ms;
        }
        if self.candidate != self.reported && now_ms.wrapping_sub(self.since) >= self.window {
            self.reported = self.candidate;
            return Some(if self.reported { Edge::Press } else { Edge::Release });
        }
        None
    }
}

/// Raw key levels as read from the hardware, converted to "pressed" with the right polarity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Raw {
    /// PON `0x0810` bit 0: 1 while the power key is down.
    pub pon_status: u8,
    /// PM8998 GPIO5 and GPIO6 real-time status (`+0x10`) bit 0: 0 while the key is down.
    pub gpio_vol_down: u8,
    pub gpio_vol_up: u8,
}
impl Raw {
    pub const fn pressed(&self, key: Key) -> bool {
        match key {
            Key::Power => self.pon_status & 1 != 0,
            Key::VolumeDown => self.gpio_vol_down & 1 == 0,
            Key::VolumeUp => self.gpio_vol_up & 1 == 0,
        }
    }
}

/// The three keys together, with counts for the verdict line.
#[derive(Clone, Copy, Debug)]
pub struct Keys {
    debounce: [Debouncer; 3],
    pub presses: [u32; 3],
    pub releases: [u32; 3],
}
impl Keys {
    pub fn new(first: Raw, now_ms: u32) -> Self {
        let d = |k: Key| Debouncer::new(first.pressed(k), now_ms, k.debounce_ms());
        Keys { debounce: [d(Key::Power), d(Key::VolumeUp), d(Key::VolumeDown)], presses: [0; 3], releases: [0; 3] }
    }
    /// One poll of all three keys; events in key order.
    pub fn poll(&mut self, raw: Raw, now_ms: u32) -> [Option<Event>; 3] {
        let mut out = [None; 3];
        for key in Key::ALL {
            let i = key.index();
            if let Some(edge) = self.debounce[i].sample(now_ms, raw.pressed(key)) {
                match edge {
                    Edge::Press => self.presses[i] += 1,
                    Edge::Release => self.releases[i] += 1,
                }
                out[i] = Some(Event { key, edge, at_ms: now_ms });
            }
        }
        out
    }
    pub fn any_pressed(&self) -> bool {
        self.debounce.iter().any(|d| d.pressed())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Position {
    /// TLMM 126 low.
    Silent,
    /// TLMM 52 low.
    Vibrate,
    /// TLMM 24 low.
    Ring,
}
impl Position {
    pub const fn name(self) -> &'static str {
        match self {
            Position::Silent => "top silent",
            Position::Vibrate => "middle vibrate",
            Position::Ring => "bottom ring",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SliderFault {
    /// No pin is low: the pins are not driven as expected or the switch is between positions.
    NoneLow,
    /// More than one pin is low.
    SeveralLow,
}
/// Decode the three active-low pin levels (`true` = high) in the order top 126, middle 52, bottom 24.
pub const fn decode_slider(pin126: bool, pin52: bool, pin24: bool) -> Result<Position, SliderFault> {
    match (pin126, pin52, pin24) {
        (false, true, true) => Ok(Position::Silent),
        (true, false, true) => Ok(Position::Vibrate),
        (true, true, false) => Ok(Position::Ring),
        (true, true, true) => Err(SliderFault::NoneLow),
        _ => Err(SliderFault::SeveralLow),
    }
}

/// A key event as sent on a channel: 16 bytes, little endian: magic `BTN1`, usage, edge (1 press, 0 release),
/// two zero bytes, `at_ms`, a sequence number.
pub const RECORD_BYTES: usize = 16;
const MAGIC: [u8; 4] = *b"BTN1";
pub fn encode(event: Event, sequence: u32) -> [u8; RECORD_BYTES] {
    let mut b = [0u8; RECORD_BYTES];
    b[..4].copy_from_slice(&MAGIC);
    b[4] = event.key.usage();
    b[5] = (event.edge == Edge::Press) as u8;
    b[8..12].copy_from_slice(&event.at_ms.to_le_bytes());
    b[12..16].copy_from_slice(&sequence.to_le_bytes());
    b
}
pub fn decode(bytes: &[u8]) -> Option<(Event, u32)> {
    if bytes.len() != RECORD_BYTES || bytes[..4] != MAGIC || bytes[6] != 0 || bytes[7] != 0 || bytes[5] > 1 {
        return None;
    }
    let key = Key::ALL.into_iter().find(|k| k.usage() == bytes[4])?;
    let edge = if bytes[5] == 1 { Edge::Press } else { Edge::Release };
    Some((
        Event { key, edge, at_ms: u32::from_le_bytes(bytes[8..12].try_into().ok()?) },
        u32::from_le_bytes(bytes[12..16].try_into().ok()?),
    ))
}
/// Valid `Input::SeatKey` usage range (`dross/desktop/core/src/protocol.rs`): `4..=0xe7`.
pub const fn seat_usage_valid(usage: u8) -> bool {
    usage >= 4 && usage <= 0xe7
}
