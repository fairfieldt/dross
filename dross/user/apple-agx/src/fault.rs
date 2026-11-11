// SPDX-License-Identifier: GPL-2.0-or-later
//! G14G fault status from Aurora fc0a0695 regs.rs::get_fault_info/decode_fault.
//! The caller must establish powered-domain access before reading the register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Unmapped,
    AccessFlag,
    WriteOnly,
    ReadOnly,
    NoAccess,
    Unknown(u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub address: u64,
    pub context: u8,
    pub read: bool,
    pub reason: Reason,
    pub level: u8,
    pub unit: u8,
    pub sideband: u8,
}
pub fn g14g(word: u64) -> Option<Fault> {
    if word & 1 == 0 {
        return None;
    }
    Some(Fault {
        address: (word >> 30) << 6,
        context: ((word >> 17) & 63) as u8,
        read: word & (1 << 4) != 0,
        reason: match (word >> 1) & 7 {
            0 => Reason::Unmapped,
            1 => Reason::AccessFlag,
            2 => Reason::WriteOnly,
            3 => Reason::ReadOnly,
            4 => Reason::NoAccess,
            n => Reason::Unknown(n as u8),
        },
        level: ((word >> 7) & 3) as u8,
        unit: ((word >> 9) & 255) as u8,
        sideband: ((word >> 23) & 127) as u8,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_fields_keep_address_context_and_direction_independent() {
        let raw =
            ((0x1500004010u64 >> 6) << 30) | (1 << 17) | (0xe9 << 9) | (3 << 7) | (0x32 << 23) | 1;
        let f = g14g(raw).unwrap();
        assert_eq!(f.address, 0x1500004000);
        assert_eq!(f.context, 1);
        assert!(!f.read);
        assert_eq!(f.reason, Reason::Unmapped);
        assert_eq!(f.unit, 0xe9);
        assert_eq!(f.level, 3);
        assert_eq!(f.sideband, 0x32);
        assert_eq!(g14g(raw & !1), None);
    }
    #[test]
    fn unknown_reasons_and_maximum_fields_are_preserved() {
        let f = g14g(u64::MAX).unwrap();
        assert_eq!(f.address, (1 << 40) - 64);
        assert_eq!(f.context, 63);
        assert!(f.read);
        assert_eq!(f.reason, Reason::Unknown(7));
    }
}
