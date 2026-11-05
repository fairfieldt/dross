// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! 3081 firmware container parser (rtw88/fw.h and mac.c).
use crate::{Error, Result};
pub const HEADER_SIZE: usize = 64;
pub const CHECKSUM_SIZE: usize = 8;
pub const CHUNK_SIZE: usize = 4096;

/// The immutable 13-byte hardware feature report requested through C2HEVT
/// before download (rtw88/main.c and efuse.h). Zero fields mean unspecified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardwareCapabilities {
    pub hci: u8,
    pub bandwidth: u8,
    pub streams: u8,
    pub antennas: u8,
    pub protocol: u8,
}
impl HardwareCapabilities {
    pub fn parse(report: &[u8]) -> Result<Self> {
        if report.len() != 13 {
            return Err(Error::Truncated);
        }
        let value = u32::from_le_bytes(report[4..8].try_into().unwrap());
        Ok(Self {
            hci: (value & 15) as u8,
            bandwidth: ((value >> 16) & 7) as u8,
            streams: ((value >> 19) & 3) as u8,
            antennas: ((value >> 21) & 7) as u8,
            protocol: ((value >> 26) & 3) as u8,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    Data,
    Instruction,
    Extended,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub memory: Memory,
    pub address: u32,
    /// Includes the eight-byte device checksum suffix, as required by DDMA.
    pub bytes: &'a [u8],
}
#[derive(Debug)]
pub struct Firmware<'a> {
    pub signature: u16,
    pub version: u16,
    pub subversion: u8,
    pub subindex: u8,
    pub h2c_version: u16,
    pub features: u32,
    pub segments: [Option<Segment<'a>>; 3],
}
fn le16(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}
fn le32(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
impl<'a> Firmware<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if data.len() < HEADER_SIZE {
            return Err(Error::Truncated);
        }
        let sizes = [le32(data, 0x24), le32(data, 0x30), if data[0x18] & 0x10 != 0 { le32(data, 0x34) } else { 0 }];
        let addresses = [le32(data, 0x20), le32(data, 0x3c), le32(data, 0x38)];
        let memories = [Memory::Data, Memory::Instruction, Memory::Extended];
        let mut segments = [None; 3];
        let mut offset = HEADER_SIZE;
        for i in 0..3 {
            if i == 2 && sizes[i] == 0 {
                continue;
            }
            let size = (sizes[i] as usize).checked_add(CHECKSUM_SIZE).ok_or(Error::InvalidFirmware)?;
            let end = offset.checked_add(size).ok_or(Error::InvalidFirmware)?;
            let bytes = data.get(offset..end).ok_or(Error::Truncated)?;
            let address = addresses[i] & !(1 << 31);
            // DDMA destinations are internal 3081 RAM, never host IOVAs. Limit
            // the whole segment to the chip's 24-bit internal address space.
            if address.checked_add(size as u32).is_none_or(|end| end > 0x0100_0000) {
                return Err(Error::InvalidAddress(address));
            }
            segments[i] = Some(Segment { memory: memories[i], address, bytes });
            offset = end;
        }
        if offset != data.len() {
            return Err(Error::InvalidFirmware);
        }
        Ok(Self {
            signature: le16(data, 0),
            version: le16(data, 4),
            subversion: data[6],
            subindex: data[7],
            h2c_version: le16(data, 0x1c),
            features: le32(data, 0x0c),
            segments,
        })
    }
    /// Native memory objects report page-rounded sizes. Derive the exact
    /// container length from its checked header and allow only one final page
    /// of zero padding. The strict host/file parser continues to reject tails.
    pub fn parse_padded(data: &'a [u8]) -> Result<Self> {
        if data.len() < HEADER_SIZE {
            return Err(Error::Truncated);
        }
        let dmem = le32(data, 0x24) as usize;
        let imem = le32(data, 0x30) as usize;
        let emem = if data[0x18] & 0x10 != 0 { le32(data, 0x34) as usize } else { 0 };
        let mut length = HEADER_SIZE;
        for size in [dmem, imem] {
            length =
                length.checked_add(size).and_then(|n| n.checked_add(CHECKSUM_SIZE)).ok_or(Error::InvalidFirmware)?;
        }
        if emem != 0 {
            length =
                length.checked_add(emem).and_then(|n| n.checked_add(CHECKSUM_SIZE)).ok_or(Error::InvalidFirmware)?;
        }
        let exact = data.get(..length).ok_or(Error::Truncated)?;
        let padding = &data[length..];
        if padding.len() >= 4096 || padding.iter().any(|&byte| byte != 0) {
            return Err(Error::InvalidFirmware);
        }
        Self::parse(exact)
    }
    pub fn chunks(&self) -> usize {
        self.segments.iter().flatten().map(|s| s.bytes.len().div_ceil(CHUNK_SIZE)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hardware_feature_report_keeps_board_antenna_limit() {
        let mut report = [0; 13];
        report[4..8].copy_from_slice(&0x0c37_0001u32.to_le_bytes());
        assert_eq!(
            HardwareCapabilities::parse(&report).unwrap(),
            HardwareCapabilities { hci: 1, bandwidth: 7, streams: 2, antennas: 1, protocol: 3 }
        );
        assert!(HardwareCapabilities::parse(&report[..12]).is_err());
    }
    fn image(extra: bool) -> std::vec::Vec<u8> {
        let mut b = std::vec![0;64+12+16+if extra { 10 } else { 0 }];
        b[4..6].copy_from_slice(&9u16.to_le_bytes());
        b[6] = 9;
        b[7] = 15;
        b[0x20..0x24].copy_from_slice(&0x8020_0000u32.to_le_bytes());
        b[0x24..0x28].copy_from_slice(&4u32.to_le_bytes());
        b[0x30..0x34].copy_from_slice(&8u32.to_le_bytes());
        b[0x3c..0x40].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        if extra {
            b[0x18] = 0x10;
            b[0x34..0x38].copy_from_slice(&2u32.to_le_bytes());
            b[0x38..0x3c].copy_from_slice(&0x8010_0000u32.to_le_bytes());
        }
        b
    }
    #[test]
    fn exact_segments_include_device_checksums() {
        let b = image(true);
        let f = Firmware::parse(&b).unwrap();
        assert_eq!((f.version, f.subversion, f.subindex), (9, 9, 15));
        assert_eq!(f.segments[0].unwrap().address, 0x20_0000);
        assert_eq!(f.segments.map(|s| s.unwrap().bytes.len()), [12, 16, 10]);
        assert_eq!(f.chunks(), 3);
    }
    #[test]
    fn optional_emem_is_omitted() {
        let b = image(false);
        assert!(Firmware::parse(&b).unwrap().segments[2].is_none());
    }
    #[test]
    fn rejects_every_truncation_and_trailing_data() {
        let mut b = image(true);
        for len in 0..b.len() {
            assert!(Firmware::parse(&b[..len]).is_err(), "{len}");
        }
        b.push(0);
        assert!(Firmware::parse(&b).is_err());
    }
    #[test]
    fn native_padding_is_bounded_zero_only_and_strict_parser_stays_exact() {
        let mut b = image(true);
        let exact = b.len();
        b.resize(exact.next_multiple_of(4096), 0);
        assert!(Firmware::parse(&b).is_err());
        assert!(Firmware::parse_padded(&b).is_ok());
        b[exact] = 1;
        assert!(Firmware::parse_padded(&b).is_err());
        b[exact] = 0;
        b.resize(exact + 4096, 0);
        assert!(Firmware::parse_padded(&b).is_err());
    }
    #[test]
    fn sizes_cannot_wrap_and_destination_cannot_escape_internal_ram() {
        let mut b = image(false);
        b[0x24..0x28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Firmware::parse(&b).is_err());
        let mut b = image(false);
        b[0x20..0x24].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
        assert!(matches!(Firmware::parse(&b), Err(Error::InvalidAddress(_))));
    }
}

/// The PCIe beacon DMA path deposits a complete descriptor + payload into TX
/// packet RAM. Firmware DDMA then copies only the payload into internal RAM.
/// Implementations must retain their DMA backing until the device is stopped.
pub trait DownloadIo: crate::Io {
    fn reserved_page(&mut self, bytes: &[u8], deadline: u64) -> Result<()>;
}

fn cpu(io: &mut impl crate::Io, enabled: bool) {
    if enabled {
        io.update8(0x001d, 1, 1);
        io.update8(3, 4, 4);
    } else {
        io.update8(3, 4, 0);
        io.update8(0x001d, 1, 0);
    }
}
fn coex_read(io: &mut impl crate::Io, deadline: u64) -> Result<u32> {
    crate::poll32(io, 0x1700, 1 << 29, 1 << 29, 10_000, deadline)?;
    io.write32(0x1700, 0x800f_0038);
    Ok(io.read32(0x1708))
}
fn coex_restore(io: &mut impl crate::Io, value: u32, deadline: u64) -> Result<()> {
    crate::poll32(io, 0x1700, 1 << 29, 1 << 29, 10_000, deadline)?;
    io.write32(0x1704, value);
    io.write32(0x1700, 0xc00f_0038);
    Ok(())
}

/// Upload and boot a validated RTL8822C 3081 firmware image. This leaves BB/RF
/// in reset; it does not install a channel, transmit over the air, or associate.
/// Caller owns MAC power and DMA teardown on both success and error.
pub fn download(io: &mut impl DownloadIo, firmware: &Firmware<'_>, deadline: u64) -> Result<()> {
    if firmware.signature != 0x8822 {
        return Err(Error::InvalidSignature(firmware.signature));
    }
    let coex = coex_read(io, deadline)?;
    cpu(io, false);
    // Save the exact registers changed by mac.c's download path.
    let saved_map = io.read8(0x010d);
    let saved_cr = io.read8(0x0100);
    let saved_pages = io.read16(0x0230);
    let saved_rqpn = io.read32(0x022c) | (1 << 31);
    let saved_beacon = io.read8(0x0550);
    io.write8(0x010d, 0xc0); // high queue -> high DMA priority (3)
    io.write8(0x0100, 5); // HCI TXDMA and TXDMA only
    io.write32(0x1330, 1 << 31);
    io.write16(0x0230, 0x200);
    io.write32(0x022c, saved_rqpn);
    io.write8(0x0550, (saved_beacon & !8) | 0x10);
    io.update8(0x1082, 1, 0);
    io.update8(0x0009, 0x40, 0);
    io.update8(0x1082, 1, 1);
    io.update8(0x0009, 0x40, 0x40);
    let control = (io.read16(0x0080) & 0x3800) | 1;
    io.write16(0x0080, control);
    let result = (|| {
        for segment in firmware.segments.iter().flatten() {
            if io.now_us() >= deadline {
                return Err(Error::Deadline);
            }
            io.update32(0x1208, 1 << 25, 1 << 25); // reset accumulated checksum
            for (index, bytes) in segment.bytes.chunks(CHUNK_SIZE).enumerate() {
                if io.now_us() >= deadline {
                    return Err(Error::Deadline);
                }
                io.reserved_page(bytes, deadline)?;
                crate::poll32(io, 0x1208, 1 << 31, 0, 10_000, deadline)?;
                io.write32(0x1200, 0x1878_0030); // TX packet RAM, after 48-byte TXDESC
                io.write32(0x1204, segment.address + (index * CHUNK_SIZE) as u32);
                let control = (1 << 31) | (1 << 29) | if index != 0 { 1 << 24 } else { 0 } | bytes.len() as u32;
                io.write32(0x1208, control);
                crate::poll32(io, 0x1208, 1 << 31, 0, 10_000, deadline)?;
            }
            if io.read32(0x1208) & (1 << 27) != 0 {
                return Err(Error::Checksum);
            }
            // EMEM is below DMEM and uses IMEM's status bits, like Linux.
            let mask = if segment.address < 0x20_0000 { 0x18 } else { 0x60 };
            io.update8(0x0080, mask, mask);
        }
        Ok(())
    })();
    // Unlike the Linux failure branch, restore saved scheduling state even
    // when transport or checksum verification failed.
    io.write8(0x010d, saved_map);
    io.write8(0x0100, saved_cr);
    io.write32(0x1330, 1 << 31);
    io.write16(0x0230, saved_pages);
    io.write32(0x022c, saved_rqpn);
    io.write8(0x0550, saved_beacon);
    if let Err(error) = result {
        io.update8(0x0080, 1, 0);
        cpu(io, true);
        let _ = coex_restore(io, coex, deadline);
        return Err(error);
    }
    io.write32(0x0210, 4); // write-one-to-clear TXDMA page overflow
    let control = io.read16(0x0080);
    if control & 0x50 != 0x50 {
        return Err(Error::Checksum);
    }
    io.write16(0x0080, (control | 0x4000) & !1);
    cpu(io, true);
    coex_restore(io, coex, deadline)?;
    crate::poll32(io, 0x0080, 0xcfff, 0xc078, 10_000, deadline)
}

/// Construct the two 8-byte PCI TX buffer descriptors and 48-byte packet
/// descriptor used by the firmware's reserved-page upload. All IOVAs must fit
/// the chip's 32-bit DMA address fields.
pub fn beacon_descriptors(payload: &[u8], packet_iova: u64) -> Result<([u8; 16], [u8; 48])> {
    if payload.is_empty() || payload.len() > CHUNK_SIZE {
        return Err(Error::InvalidFirmware);
    }
    let address = u32::try_from(packet_iova).map_err(|_| Error::InvalidAddress(u32::MAX))?;
    let end = address.checked_add(48 + payload.len() as u32).ok_or(Error::InvalidAddress(address))?;
    let _ = end;
    let mut packet = [0u8; 48];
    let broadcast = payload.get(4).is_some_and(|b| b & 1 != 0);
    let first = payload.len() as u32 | (48 << 16) | (1 << 26) | (1 << 31) | if broadcast { 1 << 24 } else { 0 };
    packet[..4].copy_from_slice(&first.to_le_bytes());
    packet[4..8].copy_from_slice(&((16u32 << 8) | (8 << 16)).to_le_bytes());
    packet[12..16].copy_from_slice(&0x500u32.to_le_bytes());
    packet[32..36].copy_from_slice(&0x8000u32.to_le_bytes());
    let mut buffer = [0u8; 16];
    buffer[..2].copy_from_slice(&48u16.to_le_bytes());
    buffer[2..4].copy_from_slice(&((payload.len() + 48).div_ceil(128) as u16 | 0x8000).to_le_bytes());
    buffer[4..8].copy_from_slice(&address.to_le_bytes());
    buffer[8..10].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    buffer[12..16].copy_from_slice(&(address + 48).to_le_bytes());
    Ok((buffer, packet))
}

#[cfg(test)]
mod descriptor_tests {
    use super::*;
    #[test]
    fn firmware_beacon_uses_32bit_two_element_scatter_gather() {
        let (b, p) = beacon_descriptors(&[0x55; 4096], 0x10_0000).unwrap();
        assert_eq!(le16(&b, 0), 48);
        assert_eq!(le16(&b, 2), 0x8021);
        assert_eq!(le32(&b, 4), 0x10_0000);
        assert_eq!(le16(&b, 8), 4096);
        assert_eq!(le32(&b, 12), 0x10_0030);
        assert_eq!(le32(&p, 0), 0x8530_1000);
        assert_eq!(le32(&p, 4), 0x0008_1000);
        assert!(beacon_descriptors(&[], 0x100000).is_err());
        assert!(beacon_descriptors(&[0; 4097], 0x100000).is_err());
        assert!(beacon_descriptors(&[0; 1], 1 << 32).is_err());
        assert!(beacon_descriptors(&[0; 1], u32::MAX as u64 - 16).is_err());
    }
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use crate::{Io, test_io::Mock};
    use std::vec::Vec;
    struct Device {
        io: Mock,
        uploads: Vec<Vec<u8>>,
        transfers: Vec<(u32, u32, u32)>,
        fail_page: bool,
        bad_checksum: bool,
        stuck_ddma: bool,
    }
    impl Default for Device {
        fn default() -> Self {
            let mut io = Mock::default();
            io.write8(0x10d, 0x12);
            io.write8(0x100, 0x34);
            io.write16(0x230, 0x5678);
            io.write32(0x22c, 0x12345678);
            io.write8(0x550, 0x9a);
            io.write32(0x1708, 0xaabbccdd);
            Self {
                io,
                uploads: Vec::new(),
                transfers: Vec::new(),
                fail_page: false,
                bad_checksum: false,
                stuck_ddma: false,
            }
        }
    }
    impl Io for Device {
        fn read8(&self, r: u16) -> u8 {
            self.io.read8(r)
        }
        fn read16(&self, r: u16) -> u16 {
            self.io.read16(r)
        }
        fn read32(&self, r: u16) -> u32 {
            if r == 0x1700 {
                return 1 << 29;
            }
            if r == 0x1208 {
                let v = self.io.read32(r);
                return (v & !(1 << 31))
                    | if self.bad_checksum { 1 << 27 } else { 0 }
                    | if self.stuck_ddma { 1 << 31 } else { 0 };
            }
            if r == 0x80 && self.io.read8(3) & 4 != 0 && self.io.read16(0x80) & 0x4000 != 0 {
                return 0xc078;
            }
            self.io.read32(r)
        }
        fn write8(&mut self, r: u16, v: u8) {
            self.io.write8(r, v)
        }
        fn write16(&mut self, r: u16, v: u16) {
            self.io.write16(r, v)
        }
        fn write32(&mut self, r: u16, v: u32) {
            if r == 0x1208 && v & (1 << 31) != 0 {
                self.transfers.push((self.io.read32(0x1200), self.io.read32(0x1204), v));
            }
            self.io.write32(r, v)
        }
        fn now_us(&self) -> u64 {
            self.io.now_us()
        }
        fn delay_us(&mut self, us: u32) {
            self.io.delay_us(us)
        }
    }
    impl DownloadIo for Device {
        fn reserved_page(&mut self, bytes: &[u8], _: u64) -> Result<()> {
            if self.fail_page {
                return Err(Error::Deadline);
            }
            self.uploads.push(bytes.to_vec());
            Ok(())
        }
    }
    fn image() -> Firmware<'static> {
        static DATA: [u8; 4104] = [0x33; 4104];
        static INSTRUCTIONS: [u8; 16] = [0x44; 16];
        Firmware {
            signature: 0x8822,
            version: 9,
            subversion: 9,
            subindex: 15,
            h2c_version: 15,
            features: 0x1e7,
            segments: [
                Some(Segment { memory: Memory::Data, address: 0x200000, bytes: &DATA }),
                Some(Segment { memory: Memory::Instruction, address: 0x30000, bytes: &INSTRUCTIONS }),
                None,
            ],
        }
    }
    fn restored(d: &Device) {
        assert_eq!(d.read8(0x10d), 0x12);
        assert_eq!(d.read8(0x100), 0x34);
        assert_eq!(d.read16(0x230), 0x5678);
        assert_eq!(d.read32(0x22c), 0x92345678);
        assert_eq!(d.read8(0x550), 0x9a);
        assert_eq!(d.read32(0x1704), 0xaabbccdd);
    }
    #[test]
    fn firmware_transfers_are_chunked_and_checksum_continuation_is_per_segment() {
        let mut d = Device::default();
        download(&mut d, &image(), 1_000_000).unwrap();
        assert_eq!(d.uploads.iter().map(Vec::len).collect::<Vec<_>>(), [4096, 8, 16]);
        assert_eq!(d.transfers.len(), 3);
        assert_eq!(d.transfers[0], (0x18780030, 0x200000, 0xa0001000));
        assert_eq!(d.transfers[1], (0x18780030, 0x201000, 0xa1000008));
        assert_eq!(d.transfers[2], (0x18780030, 0x30000, 0xa0000010));
        assert_eq!(d.read32(0x80), 0xc078);
        restored(&d);
    }
    #[test]
    fn failed_page_or_checksum_restores_scheduler_and_coexistence_registers() {
        for checksum in [false, true] {
            let mut d = Device { fail_page: !checksum, bad_checksum: checksum, ..Default::default() };
            let result = download(&mut d, &image(), 1_000_000);
            assert_eq!(result, Err(if checksum { Error::Checksum } else { Error::Deadline }));
            restored(&d);
            assert_eq!(d.read8(0x80) & 1, 0);
        }
    }
    #[test]
    fn stuck_ddma_cannot_extend_the_total_deadline() {
        let mut d = Device { stuck_ddma: true, ..Default::default() };
        assert!(download(&mut d, &image(), 100).is_err());
        assert!(d.now_us() <= 100);
        restored(&d);
    }
}
