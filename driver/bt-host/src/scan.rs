//! Passive scan statistics that keep no other device's address or data.
//!
//! Each report's address is compared with the known peer in place and then reduced to a 32-bit
//! SipHash digest under a key from the caller's random bytes. About 2^16 addresses share each
//! digest, so a digest does not identify a device even with the key; it only lets the scan count
//! distinct advertisers. Digests and key are overwritten when the scan ends. Two advertisers can
//! share a digest (probability about n^2 / 2^33 for n advertisers), which undercounts by one.

use alloc::vec::Vec;

use crate::addr::Peer;
use crate::hci::AdvertisingReports;
use crate::siphash::siphash24;

/// Distinct advertisers tracked; more are reported as "at least" this many.
pub(crate) const MAX_DISTINCT: usize = 1024;
/// RSSI range (Vol 4 Part E §7.7.65.2: -127 to +20 dBm; 127 means not available).
const RSSI_MIN: i8 = -127;
const RSSI_MAX: i8 = 20;
const RSSI_SLOTS: usize = (RSSI_MAX as i16 - RSSI_MIN as i16 + 1) as usize;

/// Minimum, median and maximum RSSI in dBm over the reports that carried one. The median is the
/// lower middle value when the count is even.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rssi {
    pub min: i8,
    pub median: i8,
    pub max: i8,
}

/// What a scan saw, as counts. Holds no address, name or advertising data of any device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScanSummary {
    /// Advertising reports accepted.
    pub reports: u32,
    /// Distinct advertisers (address type and address).
    pub distinct: u32,
    /// True if `distinct` reached its limit and more were not counted.
    pub distinct_capped: bool,
    /// RSSI over reports with one; `None` if no report carried one.
    pub rssi: Option<Rssi>,
    /// Reports whose RSSI was 127 (not available) or out of range.
    pub rssi_unavailable: u32,
    /// Advertising report events rejected whole because their layout was wrong.
    pub rejected_events: u32,
    /// The known peer, if one was given, sent at least one report.
    pub peer_seen: bool,
    pub peer_reports: u32,
    /// Strongest RSSI from the known peer.
    pub peer_rssi_max: Option<i8>,
    /// Milliseconds from scan enable complete to scan disable complete.
    pub elapsed_ms: u64,
}

pub(crate) struct ScanStats {
    key: [u64; 2],
    digests: Vec<u32>,
    capped: bool,
    reports: u32,
    rejected_events: u32,
    histogram: [u32; RSSI_SLOTS],
    rssi_unavailable: u32,
    peer: Option<Peer>,
    peer_reports: u32,
    peer_rssi_max: Option<i8>,
}

impl ScanStats {
    pub(crate) fn new(key: [u8; 16], peer: Option<Peer>) -> Self {
        let k0 = u64::from_le_bytes(key[..8].try_into().unwrap_or([0; 8]));
        let k1 = u64::from_le_bytes(key[8..].try_into().unwrap_or([0; 8]));
        ScanStats {
            key: [k0, k1],
            // Full size up front, so no digest is left behind in a freed allocation.
            digests: Vec::with_capacity(MAX_DISTINCT),
            capped: false,
            reports: 0,
            rejected_events: 0,
            histogram: [0; RSSI_SLOTS],
            rssi_unavailable: 0,
            peer,
            peer_reports: 0,
            peer_rssi_max: None,
        }
    }

    pub(crate) fn reject_event(&mut self) {
        self.rejected_events = self.rejected_events.saturating_add(1);
    }

    pub(crate) fn add(&mut self, reports: &AdvertisingReports<'_>) {
        for r in reports.iter() {
            self.reports = self.reports.saturating_add(1);
            let rssi = (RSSI_MIN..=RSSI_MAX).contains(&r.rssi).then_some(r.rssi);
            match rssi {
                Some(v) => self.histogram[(v as i16 - RSSI_MIN as i16) as usize] += 1,
                None => self.rssi_unavailable = self.rssi_unavailable.saturating_add(1),
            }
            if self.peer.is_some_and(|p| p.matches(r.address_type, &r.address)) {
                self.peer_reports = self.peer_reports.saturating_add(1);
                if let Some(v) = rssi {
                    self.peer_rssi_max = Some(self.peer_rssi_max.map_or(v, |m| m.max(v)));
                }
            }
            let mut input = [0u8; 7];
            input[0] = r.address_type & 0x01;
            input[1..].copy_from_slice(&r.address);
            let digest = siphash24(self.key[0], self.key[1], &input) as u32;
            if let Err(at) = self.digests.binary_search(&digest) {
                if self.digests.len() < MAX_DISTINCT {
                    self.digests.insert(at, digest);
                } else {
                    self.capped = true;
                }
            }
        }
    }

    fn rssi(&self) -> Option<Rssi> {
        let n: u32 = self.histogram.iter().sum();
        if n == 0 {
            return None;
        }
        let at = |i: usize| (i as i16 + RSSI_MIN as i16) as i8;
        let min = self.histogram.iter().position(|&c| c > 0).map(at)?;
        let max = self.histogram.iter().rposition(|&c| c > 0).map(at)?;
        let target = (n - 1) / 2;
        let mut seen = 0;
        let mut median = min;
        for (i, &c) in self.histogram.iter().enumerate() {
            seen += c;
            if seen > target {
                median = at(i);
                break;
            }
        }
        Some(Rssi { min, median, max })
    }

    pub(crate) fn finish(mut self, elapsed_ms: u64) -> ScanSummary {
        let s = ScanSummary {
            reports: self.reports,
            distinct: self.digests.len() as u32,
            distinct_capped: self.capped,
            rssi: self.rssi(),
            rssi_unavailable: self.rssi_unavailable,
            rejected_events: self.rejected_events,
            peer_seen: self.peer_reports > 0,
            peer_reports: self.peer_reports,
            peer_rssi_max: self.peer_rssi_max,
            elapsed_ms,
        };
        self.wipe();
        s
    }

    fn wipe(&mut self) {
        for d in self.digests.iter_mut() {
            // SAFETY: `d` is a valid, aligned reference into the vector.
            unsafe { core::ptr::write_volatile(d, 0) };
        }
        for k in self.key.iter_mut() {
            // SAFETY: as above.
            unsafe { core::ptr::write_volatile(k, 0) };
        }
        self.digests.clear();
    }
}

impl Drop for ScanStats {
    fn drop(&mut self) {
        self.wipe();
    }
}
