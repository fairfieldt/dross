// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Bounded logging-only ARP witness. Never filters or changes a data packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arp {
    pub operation: u16,
    pub sender_mac: [u8; 6],
    pub sender_ip: [u8; 4],
    pub target_mac: [u8; 6],
    pub target_ip: [u8; 4],
}
/// RFC826 Ethernet/IPv4 ARP header. Padding is permitted; truncation, other
/// hardware/protocol sizes and non-request/reply opcodes are not diagnostic ARP.
pub fn arp(frame: &[u8]) -> Option<Arp> {
    if frame.len() < 42 || frame[12..20] != [8, 6, 0, 1, 8, 0, 6, 4] {
        return None;
    }
    let operation = u16::from_be_bytes(frame[20..22].try_into().ok()?);
    if !matches!(operation, 1 | 2) {
        return None;
    }
    Some(Arp {
        operation,
        sender_mac: frame[22..28].try_into().ok()?,
        sender_ip: frame[28..32].try_into().ok()?,
        target_mac: frame[32..38].try_into().ok()?,
        target_ip: frame[38..42].try_into().ok()?,
    })
}
#[derive(Default, Debug)]
pub struct Witness {
    pub rx: u64,
    pub tx: u64,
}
impl Witness {
    fn record(count: &mut u64, frame: &[u8]) -> Option<Arp> {
        let arp = arp(frame)?;
        let first = *count == 0;
        *count = count.saturating_add(1);
        first.then_some(arp)
    }
    pub fn rx(&mut self, frame: &[u8]) -> Option<Arp> {
        Self::record(&mut self.rx, frame)
    }
    pub fn tx(&mut self, frame: &[u8]) -> Option<Arp> {
        Self::record(&mut self.tx, frame)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    // RFC826 wire order: Ethernet broadcast, Ethernet/IPv4 sizes6/4,
    // request192.0.2.1 ->192.0.2.2. Fixed bytes are independent of the parser.
    const REQUEST: [u8; 42] = [
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2, 0, 0, 0, 0, 1, 8, 6, 0, 1, 8, 0, 6, 4, 0, 1, 2, 0,
        0, 0, 0, 1, 192, 0, 2, 1, 0, 0, 0, 0, 0, 0, 192, 0, 2, 2,
    ];
    #[test]
    fn fixed_arp_fields_and_all_truncations() {
        assert_eq!(
            arp(&REQUEST),
            Some(Arp {
                operation: 1,
                sender_mac: [2, 0, 0, 0, 0, 1],
                sender_ip: [192, 0, 2, 1],
                target_mac: [0; 6],
                target_ip: [192, 0, 2, 2]
            })
        );
        for n in 0..REQUEST.len() {
            assert_eq!(arp(&REQUEST[..n]), None);
        }
        let mut reply = [0; 60];
        reply[..42].copy_from_slice(&REQUEST);
        reply[21] = 2;
        assert_eq!(arp(&reply).unwrap().operation, 2);
        for (offset, value) in [
            (12, 0x86),
            (14, 1),
            (16, 0x86),
            (18, 8),
            (19, 16),
            (20, 1),
            (21, 3),
        ] {
            let mut invalid = REQUEST;
            invalid[offset] = value;
            assert_eq!(arp(&invalid), None);
        }
    }
    #[test]
    fn first_valid_per_direction_and_saturating_counts() {
        let mut w = Witness::default();
        assert_eq!(w.rx(&REQUEST[..41]), None);
        assert_eq!((w.rx, w.tx), (0, 0));
        assert!(w.rx(&REQUEST).is_some());
        assert_eq!(w.rx(&REQUEST), None);
        assert!(w.tx(&REQUEST).is_some());
        assert_eq!(w.tx(&REQUEST), None);
        assert_eq!((w.rx, w.tx), (2, 2));
        w.rx = u64::MAX;
        assert_eq!(w.rx(&REQUEST), None);
        assert_eq!(w.rx, u64::MAX);
    }
}
