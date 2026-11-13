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
    /// Recent ARP requests by sender address, with their arrival time (ns).
    requests: [Option<([u8; 4], u64)>; 8],
    next: usize,
    pub replies: u64,
}
/// One ARP reply this host sent and how long after the request it answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub to: [u8; 4],
    pub latency_ns: u64,
    pub first: bool,
}
impl Witness {
    /// Note a received ARP request, at `now` (ns).
    pub fn request(&mut self, frame: &[u8], now: u64) {
        if let Some(arp) = arp(frame).filter(|a| a.operation == 1) {
            self.requests[self.next] = Some((arp.sender_ip, now));
            self.next = (self.next + 1) % self.requests.len();
        }
    }
    /// For a reply this host sends, the time since the request it answers, if seen.
    pub fn reply(&mut self, frame: &[u8], now: u64) -> Option<Reply> {
        let arp = arp(frame).filter(|a| a.operation == 2)?;
        let at = self.requests.iter_mut().filter_map(|r| r.as_mut()).filter(|(ip, _)| *ip == arp.target_ip)
            .map(|(_, at)| *at).max()?;
        self.requests.iter_mut().for_each(|r| if r.is_some_and(|(ip, _)| ip == arp.target_ip) { *r = None });
        let first = self.replies == 0;
        self.replies += 1;
        Some(Reply { to: arp.target_ip, latency_ns: now.saturating_sub(at), first })
    }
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
    #[test]
    fn reply_latency_pairs_with_the_latest_request_from_that_host() {
        let mut w = Witness::default();
        // A reply nobody asked for has no latency.
        let mut reply = REQUEST;
        reply[21] = 2;
        reply[38..42].copy_from_slice(&[192, 0, 2, 1]);
        assert_eq!(w.reply(&reply, 5), None);
        w.request(&REQUEST, 1_000);
        w.request(&REQUEST, 3_000);
        assert_eq!(w.reply(&reply, 3_500), Some(Reply { to: [192, 0, 2, 1], latency_ns: 500, first: true }));
        // Each request is answered once.
        assert_eq!(w.reply(&reply, 9_000), None);
        w.request(&REQUEST, 10_000);
        assert_eq!(w.reply(&reply, 10_200).map(|r| (r.latency_ns, r.first)), Some((200, false)));
        // Other ARP and non-ARP frames are not requests.
        w.request(&reply, 20_000);
        w.request(&[0u8; 60], 20_000);
        assert_eq!(w.reply(&reply, 20_001), None);
    }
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
