// SPDX-License-Identifier: GPL-2.0-only
//! Explain the existing kernel validate() refusal from its cached full frame.
//! No read, store, clock, authority, retry or admission decision is made here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    ParentActive,
    AdmacOff,
    Ap88Low,
    Parameters,
    TlbIdle,
    ErrorFlagClear,
    ErrorMaskZero,
    ProtectionClear,
    Sid2Enable,
    Sid2Tcr,
    Sid2TtbrZero,
    InheritedTtbrInvalid,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mismatch {
    pub rule: Rule,
    pub word: usize,
    pub mask: u32,
    pub expected: u32,
    pub raw: u32,
}
/// The expected value is masked, not a replacement register value.
pub fn at(word: usize, after: bool, raw: u32) -> Option<Mismatch> {
    use Rule::*;
    let active = 255 | (1 << 31) | (1 << 28) | (1 << 11) | (1 << 10);
    let (rule, mask, expected) = match word {
        0..=7 => (ParentActive, active, 255),
        8 => (AdmacOff, active, 0),
        9 => (Ap88Low, (1 << 21) | (3 << 5) | (7 << 1) | 1, 2),
        10..=13 => (
            Parameters,
            u32::MAX,
            [0xbed01022, 0x31221003, 0x24200101, 0x40010][word - 10],
        ),
        14 => (TlbIdle, 1 << 31, 0),
        15 => (ErrorFlagClear, 1 << 31, 0),
        16 => (ErrorMaskZero, u32::MAX, 0),
        19 | 20 => (ProtectionClear, 1, 0),
        21 => (Sid2Enable, u32::MAX, if after { 4 } else { 0 }),
        24 if after => (Sid2Tcr, u32::MAX, 0),
        24 => (Sid2Tcr, !(1 << 8), 0x006),
        40 => (Sid2TtbrZero, u32::MAX, 0),
        38..=53 => (InheritedTtbrInvalid, 1, 0),
        _ => return None,
    };
    (raw & mask != expected).then_some(Mismatch {
        rule,
        word,
        mask,
        expected,
        raw,
    })
}
pub fn first(words: &[u32; 54], after: bool) -> Option<Mismatch> {
    // Preserve validate()'s predicate order, including SID2 TTBR before the
    // inherited TTBR valid-bit scan. No before[] image exists until scan1 passes.
    for word in (0..=16).chain([19, 20, 21, 24, 40]).chain(38..54) {
        if let Some(v) = at(word, after, words[word]) {
            return Some(v);
        }
    }
    None
}
