// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed read-only SMC owner contract. Clients select no keys or writes.
//! Key units: Linux macsmc-power.c, commit067c5c24cef23d913b67eaaf71ae67e7169a6620;
//! metadata/read framing: drivers/mfd/macsmc.c and m1n1 cf37927d.
//! B0RM/BCF0 are deliberately absent: their formats changed with macOS27.
use crate::battery::{self, Snapshot};

pub const REQUEST_BYTES: usize = 16;
pub const REPLY_BYTES: usize = 80;
pub const REFRESH_NS: u64 = 5_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub key: [u8; 4],
    pub size: u8,
    pub kind: [u8; 4],
    pub validity: u32,
}
pub const FIELDS: [Field; 11] = [
    Field {
        key: *b"BUIC",
        size: 1,
        kind: *b"ui8 ",
        validity: battery::CAPACITY,
    },
    Field {
        key: *b"B0AV",
        size: 2,
        kind: *b"ui16",
        validity: battery::VOLTAGE,
    },
    Field {
        key: *b"B0AC",
        size: 2,
        kind: *b"si16",
        validity: battery::CURRENT,
    },
    Field {
        key: *b"B0AT",
        size: 2,
        kind: *b"ui16",
        validity: battery::TEMPERATURE,
    },
    Field {
        key: *b"B0FC",
        size: 2,
        kind: *b"ui16",
        validity: battery::FULL_CHARGE,
    },
    Field {
        key: *b"B0DC",
        size: 2,
        kind: *b"ui16",
        validity: battery::DESIGN_CHARGE,
    },
    Field {
        key: *b"CHCE",
        size: 1,
        kind: *b"flag",
        validity: battery::CHARGER_PRESENT,
    },
    Field {
        key: *b"CHCC",
        size: 1,
        kind: *b"flag",
        validity: battery::CHARGER_CAPABLE,
    },
    Field {
        key: *b"CHSC",
        size: 1,
        kind: *b"flag",
        validity: battery::SYSTEM_CHARGING,
    },
    Field {
        key: *b"BSFC",
        size: 1,
        kind: *b"flag",
        validity: battery::SYSTEM_FULL,
    },
    Field {
        key: *b"CHIS",
        size: 4,
        kind: *b"ui32",
        validity: battery::ADAPTER_ONLINE,
    },
];
impl Field {
    pub fn accepts(self, info: [u8; 6]) -> bool {
        info[0] == self.size
            && info[5] & 0x80 != 0
            && (info[1..5] == self.kind || self.kind == *b"flag" && info[1..5] == *b"ui8 ")
    }
    fn apply(self, bytes: &[u8], snapshot: &mut Snapshot) {
        if bytes.len() != self.size as usize {
            return;
        }
        let value = match self.size {
            1 => bytes[0] as u32,
            2 => u16::from_le_bytes(bytes.try_into().unwrap()) as u32,
            4 => u32::from_le_bytes(bytes.try_into().unwrap()),
            _ => return,
        };
        match self.validity {
            battery::CAPACITY if value <= 100 => snapshot.capacity_percent = value,
            battery::VOLTAGE if value != 0 && value != 0xffff => snapshot.voltage_mv = value,
            battery::CURRENT => snapshot.current_ma = value as u16 as i16 as i32,
            battery::TEMPERATURE if value != 0 && value != 0xffff => {
                snapshot.temperature_mc = (value as i32 - 2732) * 100
            }
            battery::FULL_CHARGE if value != 0 && value != 0xffff => {
                snapshot.full_charge_mah = value
            }
            battery::DESIGN_CHARGE if value != 0 && value != 0xffff => {
                snapshot.design_charge_mah = value
            }
            bit if bit & battery::FLAGS != 0 => {
                if value != 0 {
                    snapshot.flags |= bit;
                }
            }
            _ => return,
        }
        snapshot.valid |= self.validity;
    }
}
/// Small values are inline little-endian bytes; a successful firmware command
/// with a different reported length is still not a valid field sample.
pub fn inline_value(field: Field, reply: u64) -> Option<[u8; 4]> {
    (reply & 255 == 0
        && (1..=4).contains(&field.size)
        && ((reply >> 16) & 0xffff) == field.size as u64)
        .then_some(((reply >> 32) as u32).to_le_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Metadata(Field),
    Read(Field),
}
/// A single owner performs at most one command per step, interleaving GPIO and
/// thermal work. Only a complete bounded batch replaces the visible snapshot.
pub struct Sampler {
    cached: Snapshot,
    pending: Snapshot,
    field: usize,
    metadata: bool,
    active: bool,
    next_at: u64,
}
impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}
impl Sampler {
    pub const fn new() -> Self {
        const EMPTY: Snapshot = Snapshot {
            valid: 0,
            flags: 0,
            started_ns: 0,
            finished_ns: 0,
            generation: 0,
            capacity_percent: 0,
            voltage_mv: 0,
            current_ma: 0,
            temperature_mc: 0,
            full_charge_mah: 0,
            design_charge_mah: 0,
        };
        Self {
            cached: EMPTY,
            pending: EMPTY,
            field: 0,
            metadata: true,
            active: false,
            next_at: 0,
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.cached
    }
    /// Calling this again before accepting the result repeats the same action;
    /// it never silently consumes a field or publishes an incomplete batch.
    pub fn action(&mut self, now: u64) -> Option<Action> {
        if !self.active {
            if now < self.next_at || self.cached.generation == u64::MAX {
                return None;
            }
            self.pending = Snapshot {
                started_ns: now,
                generation: self.cached.generation + 1,
                ..Snapshot::default()
            };
            self.field = 0;
            self.metadata = true;
            self.active = true;
        }
        Some(if self.metadata {
            Action::Metadata(FIELDS[self.field])
        } else {
            Action::Read(FIELDS[self.field])
        })
    }
    pub fn accept_metadata(&mut self, result: Option<[u8; 6]>, now: u64) {
        assert!(self.active && self.metadata);
        if result.is_some_and(|info| FIELDS[self.field].accepts(info)) {
            self.metadata = false;
        } else {
            self.advance(now);
        }
    }
    pub fn accept_read(&mut self, result: Option<&[u8]>, now: u64) {
        assert!(self.active && !self.metadata);
        if let Some(bytes) = result {
            FIELDS[self.field].apply(bytes, &mut self.pending);
        }
        self.advance(now);
    }
    fn advance(&mut self, now: u64) {
        self.field += 1;
        self.metadata = true;
        if self.field == FIELDS.len() {
            self.pending.finished_ns = now;
            // Time reversal/overlong sampling cannot become valid fresh state.
            if !self.pending.fresh(now) {
                self.pending = Snapshot {
                    generation: self.pending.generation,
                    started_ns: self.pending.started_ns,
                    finished_ns: now,
                    ..Snapshot::default()
                };
            }
            self.cached = self.pending;
            self.active = false;
            self.next_at = now.saturating_add(REFRESH_NS);
        }
    }
}

pub fn request(sequence: u64) -> Option<[u8; REQUEST_BYTES]> {
    if sequence == 0 {
        return None;
    }
    let mut out = [0; REQUEST_BYTES];
    out[..4].copy_from_slice(b"SPQ1");
    out[8..].copy_from_slice(&sequence.to_le_bytes());
    Some(out)
}
pub fn parse_request(bytes: &[u8], handles: usize) -> Option<u64> {
    if bytes.len() != REQUEST_BYTES
        || handles != 0
        || &bytes[..4] != b"SPQ1"
        || bytes[4..8] != [0; 4]
    {
        return None;
    }
    let sequence = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    (sequence != 0).then_some(sequence)
}
pub fn reply(sequence: u64, snapshot: Snapshot) -> [u8; REPLY_BYTES] {
    let mut out = [0; REPLY_BYTES];
    out[..4].copy_from_slice(b"SPA1");
    out[8..16].copy_from_slice(&sequence.to_le_bytes());
    out[16..].copy_from_slice(&snapshot.encode());
    out
}
pub fn parse_reply(bytes: &[u8], handles: usize, sequence: u64) -> Option<Snapshot> {
    if bytes.len() != REPLY_BYTES
        || handles != 0
        || sequence == 0
        || &bytes[..4] != b"SPA1"
        || bytes[4..8] != [0; 4]
        || u64::from_le_bytes(bytes[8..16].try_into().unwrap()) != sequence
    {
        return None;
    }
    Snapshot::decode(&bytes[16..])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn info(f: Field) -> [u8; 6] {
        [f.size, f.kind[0], f.kind[1], f.kind[2], f.kind[3], 0x80]
    }
    fn batch(s: &mut Sampler, now: &mut u64, fail: Option<usize>) {
        for (index, f) in FIELDS.into_iter().enumerate() {
            assert_eq!(s.action(*now), Some(Action::Metadata(f)));
            s.accept_metadata(Some(info(f)), *now);
            *now += 1;
            assert_eq!(s.action(*now), Some(Action::Read(f)));
            let values = [
                65u32,
                12000,
                (-1500i16) as u16 as u32,
                3002,
                5000,
                5200,
                1,
                1,
                0,
                0,
                1,
            ];
            let bytes = values[index].to_le_bytes();
            s.accept_read(
                if fail == Some(index) {
                    None
                } else {
                    Some(&bytes[..f.size as usize])
                },
                *now,
            );
            *now += 1;
        }
    }
    #[test]
    fn source_units_flags_signed_current_and_atomic_batch() {
        let mut s = Sampler::new();
        let mut now = 1;
        assert!(!s.snapshot().usable(now));
        batch(&mut s, &mut now, None);
        let p = s.snapshot();
        assert_eq!(p.valid, battery::FIELDS);
        assert_eq!(
            (
                p.capacity_percent,
                p.voltage_mv,
                p.current_ma,
                p.temperature_mc
            ),
            (65, 12000, -1500, 27000)
        );
        assert_eq!(
            p.flags,
            battery::CHARGER_PRESENT | battery::CHARGER_CAPABLE | battery::ADAPTER_ONLINE
        );
        assert_eq!(Snapshot::decode(&p.encode()), Some(p));
        now += REFRESH_NS;
        assert!(s.action(now).is_some());
        assert_eq!(s.snapshot(), p);
    }
    #[test]
    fn missing_or_mistyped_key_is_not_read_or_replaced_with_zero_validity() {
        for index in 0..FIELDS.len() {
            for invalid in 0..3 {
                let mut s = Sampler::new();
                for (at, field) in FIELDS.into_iter().enumerate() {
                    assert!(matches!(s.action(1), Some(Action::Metadata(_))));
                    let mut i = info(field);
                    if at == index {
                        match invalid {
                            0 => i[0] += 1,
                            1 => i[1] = b'?',
                            _ => i[5] = 0,
                        }
                    }
                    s.accept_metadata(Some(i), 1);
                    if at != index {
                        s.accept_read(Some(&[0; 4][..field.size as usize]), 1);
                    }
                }
                assert_eq!(s.snapshot().valid & FIELDS[index].validity, 0);
            }
        }
    }
    #[test]
    fn failed_refresh_clears_earlier_field_instead_of_reusing_a_stale_read() {
        let mut s = Sampler::new();
        let mut now = 1;
        batch(&mut s, &mut now, None);
        now += REFRESH_NS;
        batch(&mut s, &mut now, Some(0));
        assert_eq!(s.snapshot().generation, 2);
        assert_eq!(s.snapshot().valid & battery::CAPACITY, 0);
        assert_eq!(s.snapshot().capacity_percent, 0);
    }
    #[test]
    fn length_or_capacity_sentinels_never_publish_a_value() {
        let mut s = Snapshot::default();
        FIELDS[0].apply(&[101], &mut s);
        FIELDS[1].apply(&[255, 255], &mut s);
        FIELDS[2].apply(&[0], &mut s);
        assert_eq!(s.valid, 0);
        FIELDS[0].apply(&[0], &mut s);
        assert_eq!(s.valid, battery::CAPACITY);
    }
    #[test]
    fn private_wire_has_no_key_operand_and_checks_exact_identity_shape_and_attachments() {
        let r = request(3).unwrap();
        assert_eq!(parse_request(&r, 0), Some(3));
        assert_eq!(parse_request(&r, 1), None);
        assert_eq!(request(0), None);
        let p = reply(3, Snapshot::default());
        assert!(parse_reply(&p, 0, 3).is_some());
        assert_eq!(parse_reply(&p, 0, 4), None);
        assert_eq!(parse_reply(&p, 1, 3), None);
        assert_eq!(parse_request(b"B0AV", 0), None);
    }
    #[test]
    fn firmware_inline_length_error_and_slow_batch_are_not_valid_samples() {
        let f = FIELDS[1];
        assert_eq!(
            inline_value(f, (12000u64 << 32) | (2 << 16)).unwrap()[..2],
            12000u16.to_le_bytes()
        );
        assert!(inline_value(f, (12000u64 << 32) | (4 << 16)).is_none());
        assert!(inline_value(f, (12000u64 << 32) | (2 << 16) | 1).is_none());
        let mut s = Sampler::new();
        for (index, f) in FIELDS.into_iter().enumerate() {
            assert!(s.action(1).is_some());
            s.accept_metadata(Some(info(f)), 1);
            let now = if index + 1 == FIELDS.len() {
                battery::MAX_WINDOW_NS + 2
            } else {
                1
            };
            s.accept_read(Some(&[1; 4][..f.size as usize]), now);
        }
        assert_eq!(s.snapshot().valid, 0);
        assert!(!s.snapshot().usable(battery::MAX_WINDOW_NS + 2));
    }
}
