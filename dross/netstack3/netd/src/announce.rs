// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! RFC 5227 address announcements on an Ethernet link.
//!
//! A peer that tried to reach this address while the link was down may have given up on it: macOS marks
//! a host down for 20 s after 5 unanswered ARP requests (net.link.ether.inet.maxtries, host_down_time).
//! Announcing the address when the link comes up, or the address changes, lets such a peer resolve it
//! at once instead of after its back-off (results/apple-m2/servo-network/net/net2-plain-1).
use alloc::vec::Vec;

/// Announcements per change, and the time between them (RFC 5227's ANNOUNCE_INTERVAL).
pub const COUNT: u8 = 3;
pub const INTERVAL_NS: u64 = 2_000_000_000;

#[derive(Default, Debug)]
pub struct Announcer {
    address: [u8; 4],
    usable: bool,
    left: u8,
    next: u64,
}
impl Announcer {
    /// Tracks the link and its address; becoming usable, or a new address, schedules announcements now.
    pub fn observe(&mut self, up: bool, address: [u8; 4], now: u64) {
        let usable = up && address != [0; 4];
        if usable && (!self.usable || address != self.address) {
            (self.left, self.next) = (COUNT, now);
        }
        if !usable {
            self.left = 0;
        }
        (self.usable, self.address) = (usable, address);
    }
    /// The address to announce now, if one is due.
    pub fn due(&mut self, now: u64) -> Option<[u8; 4]> {
        if self.left == 0 || now < self.next {
            return None;
        }
        self.left -= 1;
        self.next = now.saturating_add(INTERVAL_NS);
        Some(self.address)
    }
    /// When the next announcement is due.
    pub fn deadline(&self) -> Option<u64> {
        (self.left > 0).then_some(self.next)
    }
    /// How many have been sent for the current change, counting from 1.
    pub fn sent(&self) -> u8 {
        COUNT - self.left
    }
}

/// An ARP announcement: a broadcast request whose sender and target are both this address.
pub fn frame(mac: [u8; 6], address: [u8; 4]) -> Vec<u8> {
    let mut f = Vec::with_capacity(42);
    f.extend_from_slice(&[0xff; 6]);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&address);
    f.extend_from_slice(&[0; 6]);
    f.extend_from_slice(&address);
    f
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn link_up_with_an_address_announces_three_times_two_seconds_apart() {
        let mut a = Announcer::default();
        a.observe(false, [192, 168, 0, 206], 0);
        assert_eq!((a.due(0), a.deadline()), (None, None));
        a.observe(true, [192, 168, 0, 206], 10);
        assert_eq!(a.due(10), Some([192, 168, 0, 206]));
        assert_eq!(a.due(11), None);
        assert_eq!(a.deadline(), Some(10 + INTERVAL_NS));
        assert_eq!(a.due(10 + INTERVAL_NS), Some([192, 168, 0, 206]));
        assert_eq!(a.due(10 + 2 * INTERVAL_NS), Some([192, 168, 0, 206]));
        assert_eq!((a.sent(), a.due(10 + 3 * INTERVAL_NS), a.deadline()), (3, None, None));
        // Staying up with the same address announces nothing more.
        a.observe(true, [192, 168, 0, 206], 99 * INTERVAL_NS);
        assert_eq!(a.due(99 * INTERVAL_NS), None);
    }

    #[test]
    fn down_stops_and_up_again_or_a_new_address_starts_over() {
        let mut a = Announcer::default();
        a.observe(true, [10, 0, 0, 2], 0);
        assert!(a.due(0).is_some());
        a.observe(false, [10, 0, 0, 2], 1);
        assert_eq!((a.due(INTERVAL_NS), a.deadline()), (None, None));
        a.observe(true, [10, 0, 0, 2], 5);
        assert_eq!(a.due(5), Some([10, 0, 0, 2]));
        a.observe(true, [10, 0, 0, 3], 6);
        assert_eq!((a.due(6), a.sent()), (Some([10, 0, 0, 3]), 1));
        // No address yet (waiting for DHCP): nothing to announce.
        let mut b = Announcer::default();
        b.observe(true, [0; 4], 0);
        assert_eq!(b.due(0), None);
    }

    #[test]
    fn frame_is_an_rfc5227_announcement() {
        let f = frame([2, 0, 0, 0, 0, 1], [192, 0, 2, 7]);
        assert_eq!(f.len(), 42);
        let arp = crate::ethernet_diag::arp(&f).unwrap();
        assert_eq!((arp.operation, arp.sender_ip, arp.target_ip, arp.target_mac), (1, [192, 0, 2, 7], [192, 0, 2, 7], [0; 6]));
        assert_eq!((&f[..6], &f[6..12], arp.sender_mac), (&[0xff; 6][..], &[2, 0, 0, 0, 0, 1][..], [2, 0, 0, 0, 0, 1]));
    }
}
