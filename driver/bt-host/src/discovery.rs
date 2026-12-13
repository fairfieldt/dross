//! Device discovery: the nearby devices a user chooses from when pairing.
//!
//! Unlike the passive scan's [`crate::ScanSummary`], this returns other devices' addresses and
//! names. It is for a caller the system has trusted with Bluetooth control (a settings screen,
//! a pairing flow); checks that only need to know the radio hears something use the summary.
//!
//! LE devices come from advertising reports (Vol 4 Part E §7.7.65.2) with their advertising data
//! (Core Specification Supplement Part A); BR/EDR devices from inquiry results (§7.7.2, §7.7.33,
//! §7.7.38), whose extended inquiry response uses the same data format.

use alloc::string::String;
use alloc::vec::Vec;

use crate::addr::Address;
use crate::hci::{AdvertisingReports, event_code};

/// Devices kept per discovery; later ones are dropped and counted.
pub const MAX_DEVICES: usize = 256;
const MAX_SERVICES: usize = 16;
const MAX_NAME: usize = 248;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transport {
    Le,
    Classic,
}

/// One nearby device.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Device {
    pub transport: Transport,
    pub address: Address,
    /// LE address type as HCI reports it (0 public, 1 random, 2 and 3 resolved identities); 0 for BR/EDR.
    pub address_type: u8,
    /// Complete local name if seen, else the shortened one.
    pub name: Option<String>,
    name_complete: bool,
    /// Strongest signal seen, dBm.
    pub rssi: Option<i8>,
    /// GAP Appearance (LE), e.g. 0x03C1 keyboard, 0x03C2 mouse.
    pub appearance: Option<u16>,
    /// Class of Device (BR/EDR).
    pub class_of_device: Option<u32>,
    /// LE: advertised as connectable. BR/EDR: always true.
    pub connectable: bool,
    /// 16-bit service UUIDs advertised, e.g. 0x1812 HID over GATT, 0x1124 HID.
    pub services: Vec<u16>,
    /// BR/EDR: Page_Scan_Repetition_Mode and Clock_Offset (bits 14..0) from the inquiry result,
    /// for paging the device sooner (Remote_Name_Request, Create_Connection). 0 for LE.
    pub page_scan_repetition: u8,
    pub clock_offset: u16,
}

impl Device {
    /// Advertises the Human Interface Device service or an input appearance or class.
    pub fn is_input(&self) -> bool {
        self.services.iter().any(|&u| u == 0x1812 || u == 0x1124)
            || self.appearance.is_some_and(|a| a >> 6 == 0x0F)
            || self.class_of_device.is_some_and(|c| (c >> 8) & 0x1F == 0x05)
    }

    /// Takes name, appearance and services from advertising or extended inquiry data
    /// (length, type, value triples; a zero length ends the significant part).
    fn absorb(&mut self, mut data: &[u8]) {
        while let [length, rest @ ..] = data {
            let length = *length as usize;
            if length == 0 || length > rest.len() {
                break;
            }
            let (kind, value) = (rest[0], &rest[1..length]);
            match kind {
                0x08 | 0x09 if !self.name_complete || kind == 0x09 => {
                    let value = &value[..value.len().min(MAX_NAME)];
                    let end = value.iter().position(|&b| b == 0).unwrap_or(value.len());
                    if end > 0 {
                        self.name = Some(String::from_utf8_lossy(&value[..end]).into_owned());
                        self.name_complete = kind == 0x09;
                    }
                }
                0x19 if value.len() == 2 => self.appearance = Some(u16::from_le_bytes([value[0], value[1]])),
                0x02 | 0x03 => {
                    for pair in value.chunks_exact(2) {
                        let uuid = u16::from_le_bytes([pair[0], pair[1]]);
                        if !self.services.contains(&uuid) && self.services.len() < MAX_SERVICES {
                            self.services.push(uuid);
                        }
                    }
                }
                _ => {}
            }
            data = &rest[length..];
        }
    }
}

/// Lower edge of the first 5 dB bin of [`RssiHistogram`], dBm.
pub const RSSI_BIN_LOW: i8 = -100;
/// Upper edge of the last 5 dB bin (exclusive), dBm.
pub const RSSI_BIN_HIGH: i8 = -20;
/// Width of each bin between [`RSSI_BIN_LOW`] and [`RSSI_BIN_HIGH`], dB.
pub const RSSI_BIN_DB: i8 = 5;
/// 16 bins of 5 dB, one below and one above them.
pub const RSSI_BINS: usize = 18;

/// RSSI over advertising reports, in fixed bins, with the exact minimum and maximum.
///
/// `bins[0]` counts -127 to -101 dBm, `bins[1]` to `bins[16]` count -100 to -96, -95 to -91,
/// ..., -25 to -21 dBm (bin `i` holds `-105 + 5 i` to `-101 + 5 i`), and `bins[17]` counts -20 to
/// +20 dBm. Only values in the range HCI allows (-127 to +20 dBm, Vol 4 Part E §7.7.65.2) are
/// added; 127 (not available) and anything else outside it are counted by the caller instead.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RssiHistogram {
    pub bins: [u32; RSSI_BINS],
    /// Weakest and strongest values added; `None` while empty.
    pub min: Option<i8>,
    pub max: Option<i8>,
}

impl RssiHistogram {
    /// False, and nothing counted, for a value outside -127 to +20 dBm.
    pub fn add(&mut self, rssi: i8) -> bool {
        if !(-127..=20).contains(&rssi) {
            return false;
        }
        let bin = &mut self.bins[Self::bin_of(rssi)];
        *bin = bin.saturating_add(1);
        self.min = Some(self.min.map_or(rssi, |m| m.min(rssi)));
        self.max = Some(self.max.map_or(rssi, |m| m.max(rssi)));
        true
    }

    /// The bin a value in -127 to +20 dBm falls in.
    pub fn bin_of(rssi: i8) -> usize {
        if rssi < RSSI_BIN_LOW {
            0
        } else if rssi >= RSSI_BIN_HIGH {
            RSSI_BINS - 1
        } else {
            1 + ((rssi - RSSI_BIN_LOW) / RSSI_BIN_DB) as usize
        }
    }

    /// The values bin `i` holds, both ends included.
    pub fn bin_range(i: usize) -> (i8, i8) {
        match i {
            0 => (-127, RSSI_BIN_LOW - 1),
            _ if i >= RSSI_BINS - 1 => (RSSI_BIN_HIGH, 20),
            _ => {
                let low = RSSI_BIN_LOW + (i as i8 - 1) * RSSI_BIN_DB;
                (low, low + RSSI_BIN_DB - 1)
            }
        }
    }

    /// Values added.
    pub fn count(&self) -> u32 {
        self.bins.iter().fold(0u32, |n, &c| n.saturating_add(c))
    }

    /// The bin holding the median: the lower middle value when the count is even.
    pub fn median_bin(&self) -> Option<usize> {
        let target = self.count().checked_sub(1)? / 2;
        let mut seen = 0u32;
        self.bins.iter().position(|&c| {
            seen = seen.saturating_add(c);
            seen > target
        })
    }

    /// The median to 5 dB: the lower edge of its bin, raised to the minimum where that is higher
    /// (always for the bin below -100 dBm). Never outside `min..=max`.
    pub fn median(&self) -> Option<i8> {
        let low = Self::bin_range(self.median_bin()?).0;
        Some(low.max(self.min?))
    }
}

#[derive(Default)]
pub(crate) struct Table {
    devices: Vec<Device>,
    pub(crate) dropped: u32,
    /// LE advertising reports taken, including those of devices beyond [`MAX_DEVICES`].
    pub(crate) reports: u32,
    /// RSSI over those reports that carried one.
    pub(crate) rssi: RssiHistogram,
    /// Reports whose RSSI was 127 (not available) or out of range.
    pub(crate) rssi_unavailable: u32,
}

impl Table {
    fn entry(&mut self, transport: Transport, address_type: u8, address: [u8; 6]) -> Option<&mut Device> {
        let found = self
            .devices
            .iter()
            .position(|d| d.transport == transport && d.address_type == address_type && d.address.0 == address);
        let at = match found {
            Some(at) => at,
            None if self.devices.len() < MAX_DEVICES => {
                self.devices.push(Device {
                    transport,
                    address: Address(address),
                    address_type,
                    name: None,
                    name_complete: false,
                    rssi: None,
                    appearance: None,
                    class_of_device: None,
                    connectable: transport == Transport::Classic,
                    services: Vec::new(),
                    page_scan_repetition: 0,
                    clock_offset: 0,
                });
                self.devices.len() - 1
            }
            None => {
                self.dropped = self.dropped.saturating_add(1);
                return None;
            }
        };
        self.devices.get_mut(at)
    }

    fn signal(device: &mut Device, rssi: i8) {
        if (-127..=20).contains(&rssi) {
            device.rssi = Some(device.rssi.map_or(rssi, |r| r.max(rssi)));
        }
    }

    pub(crate) fn add_le(&mut self, reports: &AdvertisingReports<'_>) {
        for r in reports.iter() {
            self.reports = self.reports.saturating_add(1);
            if !self.rssi.add(r.rssi) {
                self.rssi_unavailable = self.rssi_unavailable.saturating_add(1);
            }
            if let Some(device) = self.entry(Transport::Le, r.address_type, r.address) {
                device.connectable |= r.event_type <= 1;
                Self::signal(device, r.rssi);
                device.absorb(r.data);
            }
        }
    }

    /// One inquiry event's parameters. Returns false if the layout is wrong; nothing is taken then.
    pub(crate) fn add_inquiry(&mut self, code: u8, params: &[u8]) -> bool {
        // Bytes per response: BD_ADDR 6, repetition mode 1, reserved 2 or 1, class 3, clock offset 2,
        // then RSSI 1 where present and 240 bytes of extended inquiry response.
        let size = match code {
            event_code::INQUIRY_RESULT => 14,
            event_code::INQUIRY_RESULT_WITH_RSSI => 14,
            event_code::EXTENDED_INQUIRY_RESULT => 254,
            _ => return false,
        };
        let Some((&count, body)) = params.split_first() else { return false };
        if count == 0 || body.len() != count as usize * size || (size == 254 && count != 1) {
            return false;
        }
        for r in body.chunks_exact(size) {
            let address: [u8; 6] = r[..6].try_into().unwrap_or([0; 6]);
            let at = if code == event_code::INQUIRY_RESULT { 9 } else { 8 };
            let (class, clock) = (&r[at..at + 3], u16::from_le_bytes([r[at + 3], r[at + 4]]));
            if let Some(device) = self.entry(Transport::Classic, 0, address) {
                device.class_of_device = Some(u32::from_le_bytes([class[0], class[1], class[2], 0]));
                device.page_scan_repetition = r[6].min(2);
                device.clock_offset = clock & 0x7FFF;
                if code != event_code::INQUIRY_RESULT {
                    Self::signal(device, r[13] as i8);
                }
                if size == 254 {
                    device.absorb(&r[14..]);
                }
            }
        }
        true
    }

    /// The next BR/EDR device without a name to ask for one, input devices first, skipping the
    /// `asked` already chosen; `None` when there is none.
    pub(crate) fn next_unnamed(&self, asked: &[Address]) -> Option<(Address, u8, u16)> {
        let unnamed = |d: &&Device| d.transport == Transport::Classic && d.name.is_none() && !asked.contains(&d.address);
        let input = self.devices.iter().filter(unnamed).find(|d| d.is_input());
        input
            .or_else(|| self.devices.iter().find(unnamed))
            .map(|d| (d.address, d.page_scan_repetition, d.clock_offset))
    }

    /// A Remote Name Request Complete's name for a BR/EDR device found by this discovery. False if
    /// there is no such device.
    pub(crate) fn set_name(&mut self, address: Address, name: &[u8]) -> bool {
        let Some(device) = self.devices.iter_mut().find(|d| d.transport == Transport::Classic && d.address == address)
        else {
            return false;
        };
        if !name.is_empty() {
            device.name = Some(String::from_utf8_lossy(&name[..name.len().min(MAX_NAME)]).into_owned());
            device.name_complete = true;
        }
        true
    }

    pub(crate) fn finish(self) -> Vec<Device> {
        self.devices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn fresh() -> Device {
        let mut t = Table::default();
        t.entry(Transport::Le, 1, [1, 2, 3, 4, 5, 6]).unwrap().clone()
    }

    #[test]
    fn names_appearance_and_services_are_read_from_advertising_data() {
        let mut d = fresh();
        d.absorb(&[2, 0x01, 0x06, 3, 0x19, 0xC1, 0x03, 5, 0x03, 0x12, 0x18, 0x0F, 0x18, 4, 0x08, b'K', b'e', b'y']);
        assert_eq!(d.name.as_deref(), Some("Key"));
        assert_eq!(d.appearance, Some(0x03C1));
        assert_eq!(d.services, [0x1812, 0x180F]);
        assert!(d.is_input());
        // A complete name replaces a shortened one, and is not replaced by a later shortened one.
        d.absorb(&[9, 0x09, b'K', b'e', b'y', b'b', b'o', b'a', b'r', b'd']);
        d.absorb(&[3, 0x08, b'K', b'e']);
        assert_eq!(d.name.as_deref(), Some("Keyboard"));
    }

    #[test]
    fn malformed_data_stops_without_reading_past_it() {
        let mut d = fresh();
        d.absorb(&[4, 0x09, b'A', b'B']);
        assert_eq!(d.name, None);
        d.absorb(&[3, 0x09, b'A', b'B', 0, 0, 5, 0x09, b'X']);
        assert_eq!(d.name.as_deref(), Some("AB"));
        d.absorb(&[2, 0x19, 0xC2, 3, 0x02, 0x24]);
        assert_eq!((d.appearance, d.services.len()), (None, 0));
        d.absorb(&[4, 0x09, 0xFF, b'a', 0xFE]);
        assert_eq!(d.name.as_deref(), Some("\u{FFFD}a\u{FFFD}"));
        assert!(!d.is_input());
    }

    #[test]
    fn inquiry_results_of_each_kind_are_taken_and_bad_lengths_refused() {
        let mut t = Table::default();
        let mut standard = vec![2u8];
        for n in [1u8, 2] {
            standard.extend([n, 0, 0, 0, 0, 0xAA, 1, 0, 0, 0x40, 0x05, 0x00, 0, 0]);
        }
        assert!(t.add_inquiry(0x02, &standard));
        let mut rssi = vec![1u8];
        rssi.extend([1, 0, 0, 0, 0, 0xAA, 1, 0, 0x40, 0x05, 0x00, 0, 0, 0xC4]);
        assert!(t.add_inquiry(0x22, &rssi));
        let mut extended = vec![1u8];
        extended.extend([3, 0, 0, 0, 0, 0xAA, 1, 0, 0x0C, 0x02, 0x5A, 0, 0, 0xD0]);
        let mut eir = vec![6u8, 0x09, b'P', b'h', b'o', b'n', b'e', 3, 0x03, 0x24, 0x11];
        eir.resize(240, 0);
        extended.extend(eir);
        assert!(t.add_inquiry(0x2F, &extended));
        assert!(!t.add_inquiry(0x22, &rssi[..14]));
        assert!(!t.add_inquiry(0x2F, &extended[..200]));
        assert!(!t.add_inquiry(0x02, &[0]));
        assert!(!t.add_inquiry(0x05, &standard));
        let devices = t.finish();
        assert_eq!(devices.len(), 3);
        assert_eq!((devices[0].class_of_device, devices[0].rssi), (Some(0x000540), Some(-60)));
        assert!(devices[0].is_input() && devices[0].connectable);
        assert_eq!((devices[2].name.as_deref(), devices[2].rssi), (Some("Phone"), Some(-48)));
        assert_eq!(devices[2].services, [0x1124]);
        assert_eq!(devices[2].class_of_device, Some(0x5A020C));
    }

    #[test]
    fn the_table_is_bounded() {
        let mut t = Table::default();
        for n in 0..300u16 {
            let b = n.to_le_bytes();
            let _ = t.entry(Transport::Le, 0, [b[0], b[1], 0, 0, 0, 0]);
        }
        assert_eq!(t.dropped, 300 - MAX_DEVICES as u32);
        assert_eq!(t.finish().len(), MAX_DEVICES);
    }

    /// One LE Advertising Report event: (address, RSSI) per report, no data.
    fn reports(t: &mut Table, list: &[([u8; 6], i8)]) {
        let mut p = vec![0x3E, 0, 0x02, list.len() as u8];
        for (address, rssi) in list {
            p.extend_from_slice(&[0, 1]);
            p.extend_from_slice(address);
            p.extend_from_slice(&[0, *rssi as u8]);
        }
        p[1] = (p.len() - 2) as u8;
        match crate::hci::Event::parse(&p) {
            Ok(crate::hci::Event::LeAdvertisingReport(r)) => t.add_le(&r),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rssi_bins_cover_the_range_without_gaps() {
        assert_eq!(RSSI_BINS, 2 + ((RSSI_BIN_HIGH - RSSI_BIN_LOW) / RSSI_BIN_DB) as usize);
        let mut next = -127i16;
        for i in 0..RSSI_BINS {
            let (low, high) = RssiHistogram::bin_range(i);
            assert_eq!(low as i16, next, "bin {i}");
            for v in low..=high {
                assert_eq!(RssiHistogram::bin_of(v), i, "{v} dBm");
            }
            next = high as i16 + 1;
        }
        assert_eq!(next, 21);
        assert_eq!(RssiHistogram::bin_range(1), (-100, -96));
        assert_eq!(RssiHistogram::bin_range(16), (-25, -21));
        let mut h = RssiHistogram::default();
        for v in [127, 21, -128] {
            assert!(!h.add(v));
        }
        assert_eq!((h.count(), h.min, h.max, h.median()), (0, None, None, None));
    }

    #[test]
    fn the_median_is_its_bins_lower_edge_within_min_and_max() {
        let of = |values: &[i8]| {
            let mut h = RssiHistogram::default();
            values.iter().for_each(|&v| assert!(h.add(v)));
            (h.min, h.median(), h.max)
        };
        // -47 is in -50 to -46.
        assert_eq!(of(&[-70, -47, -40]), (Some(-70), Some(-50), Some(-40)));
        // Even count: the lower middle value, -88, in -90 to -86.
        assert_eq!(of(&[-55, -88, -90, -70]), (Some(-90), Some(-90), Some(-55)));
        // Raised to the minimum: one value, and the bin below -100 dBm.
        assert_eq!(of(&[-47]), (Some(-47), Some(-47), Some(-47)));
        assert_eq!(of(&[-120, -110, -30]), (Some(-120), Some(-120), Some(-30)));
        assert_eq!(of(&[-10, 5, 20]), (Some(-10), Some(-10), Some(20)));
    }

    #[test]
    fn the_table_counts_every_report_and_its_rssi() {
        let mut t = Table::default();
        let (a, b, c) = ([1, 0, 0, 0, 0, 0xC0], [2, 0, 0, 0, 0, 0xC0], [3, 0, 0, 0, 0, 0xC0]);
        reports(&mut t, &[(a, -40), (b, -70)]);
        reports(&mut t, &[(a, -47)]);
        // 127: not available.
        reports(&mut t, &[(c, 127)]);
        assert_eq!((t.reports, t.rssi_unavailable, t.rssi.count()), (4, 1, 3));
        assert_eq!((t.rssi.min, t.rssi.median(), t.rssi.max), (Some(-70), Some(-50), Some(-40)));
        assert_eq!(t.rssi.bins[RssiHistogram::bin_of(-47)], 1);

        // Reports of devices the full table drops are still counted.
        let mut t = Table::default();
        for n in 0..MAX_DEVICES as u16 {
            let b = n.to_le_bytes();
            let _ = t.entry(Transport::Le, 1, [b[0], b[1], 9, 9, 9, 0xC0]);
        }
        reports(&mut t, &[([7; 6], -99), ([8; 6], 127)]);
        assert_eq!((t.dropped, t.reports, t.rssi_unavailable, t.rssi.count()), (2, 2, 1, 1));
        assert_eq!(t.rssi.bins[1], 1);
        assert_eq!(t.finish().len(), MAX_DEVICES);
    }
}
