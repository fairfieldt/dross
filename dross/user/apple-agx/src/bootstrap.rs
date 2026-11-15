// SPDX-License-Identifier: GPL-2.0-or-later
//! Passive T8112/G14 firmware ABI 13.5 objects, derived from Asahi Linux Contributors' m1n1
//! cf37927d and Aurora fc0a0695. See BOOTSTRAP.md for source hashes and ownership requirements.
use crate::{
    Error,
    handoff::FlushSlot,
    mailbox::QueueKind,
    uat::{GpuVa, HALF_SIZE, PAGE_SIZE, PageRange, VA_BITS},
};

pub const INIT_DATA_BYTES: usize = 0xbc;
pub const RUNTIME_POINTERS_BYTES: usize = 0x6bc0;
pub const FW_STATUS_BYTES: usize = 0x80;
pub const PREEMPT_BYTES: usize = 0x4000;
pub const HW_CAL_A_BYTES: usize = 0x421c;
pub const HW_CAL_B_BYTES: usize = 0x1884;
pub const GLOBALS_BYTES: usize = 0x12394;
/// Compiled GlobalsG14V13_5 field. 0xb requests shader load/store soft faults.
pub const GLOBALS_FAULT_CONTROL: usize = 0x10fd8;
/// Compiled GlobalsG14V13_5 fields (results/apple-m2/m2-gpu/recovery-offsets/globals-offsets.txt, the probe of
/// tools/check-bootstrap.py): the stamps the firmware was waiting on when it halted, 0x100 of {info, value}, and
/// what it recorded of the last fault.
pub const GLOBALS_PENDING_STAMPS: usize = 0x111a8;
pub const PENDING_STAMPS: usize = 0x100;
pub const GLOBALS_FAULT_INFO: usize = 0x11a2c;
pub const FAULT_INFO_BYTES: usize = 0x18;
/// A pending stamp's event slot, if its entry is live (V>=13.5: valid in bit 0, slot in bits 4..11).
pub fn pending_stamp_slot(info: u32) -> Option<u32> {
    (info & 1 != 0).then_some((info >> 4) & 0x7f)
}
/// FwStatus flags after its 16-byte FWCtl ring (Aurora fw/initdata.rs FwStatusFlags): the firmware sets `halted`
/// when it stops on a fault or timeout, and runs again once the owner clears it and sets `resume`.
pub const FW_STATUS_HALT_COUNT: usize = 0x10;
pub const FW_STATUS_HALTED: usize = 0x20;
pub const FW_STATUS_RESUME: usize = 0x30;
pub const VERTEX_STATS_BYTES: usize = 0x690;
pub const FRAGMENT_STATS_BYTES: usize = 0x748;
/// Aurora's deliberately overallocated opaque compute statistics buffer, not an asserted wire size.
pub const COMPUTE_STATS_ALLOCATION_BYTES: usize = 0x3000;
pub const FW_LOG_PAYLOAD_BYTES: usize = 6 * 0x100 * 0xd8;
pub const CHANNEL_COUNT: usize = 17;
pub const CHANNEL_INFO_BYTES: usize = 16;
pub const HW_B_UNKNOWN_PAGE: usize = 0x20;
pub const HW_B_TIMESTAMP_BASE: usize = 0x28;
pub const HW_B_IO_MAPPINGS: usize = 0x640;
pub const HW_B_SRAM_POINTER: usize = 0x960;
pub const HW_B_CHIP_ID: usize = 0x968;
pub const HW_B_TTBAT_PHYSICAL: usize = 0xa78;
pub const IO_MAPPING_BYTES: usize = 0x20;
pub const IO_MAPPING_COUNT: usize = 25;

fn exact(bytes: &[u8], size: usize) -> Result<(), Error> {
    if bytes.len() == size {
        Ok(())
    } else {
        Err(Error::Length)
    }
}
fn u32_at(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn u64_at(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// A non-null GPU span, not evidence of a mapping, ownership, initialization or backing allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    address: GpuVa,
    size: u64,
}
impl Region {
    pub fn new(address: GpuVa, size: u64) -> Result<Self, Error> {
        if address.raw() == 0 {
            return Err(Error::Address);
        }
        if size == 0 {
            return Err(Error::EmptyRange);
        }
        let end = address.raw().checked_add(size).ok_or(Error::Address)?;
        if end > 1 << VA_BITS {
            return Err(Error::Address);
        }
        if address.raw() / HALF_SIZE != (end - 1) / HALF_SIZE {
            return Err(Error::CrossHalf);
        }
        Ok(Self { address, size })
    }
    pub const fn address(self) -> GpuVa {
        self.address
    }
    pub const fn size(self) -> u64 {
        self.size
    }
    pub fn require(self, minimum: usize, alignment: u64) -> Result<(), Error> {
        if self.size < minimum as u64 {
            return Err(Error::Length);
        }
        if alignment == 0
            || !alignment.is_power_of_two()
            || self.address.raw() & (alignment - 1) != 0
        {
            return Err(Error::Alignment);
        }
        Ok(())
    }
    pub const fn overlaps(self, other: Self) -> bool {
        self.address.raw() < other.address.raw() + other.size
            && other.address.raw() < self.address.raw() + self.size
    }
}

/// Channel descriptor order in RuntimePointers; FWCtl (17) is stored separately in FwStatus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelId(u8);
impl ChannelId {
    pub const DEVICE_CONTROL: Self = Self(12);
    pub const EVENT: Self = Self(13);
    pub const FW_LOG: Self = Self(14);
    pub const KTRACE: Self = Self(15);
    pub const STATS: Self = Self(16);
    pub const FW_CONTROL: Self = Self(17);
    pub fn new(index: u8) -> Result<Self, Error> {
        if index < 18 {
            Ok(Self(index))
        } else {
            Err(Error::Channel)
        }
    }
    pub fn queue(priority: u8, kind: QueueKind) -> Result<Self, Error> {
        if priority >= 4 {
            return Err(Error::Priority);
        }
        Ok(Self(priority * 3 + kind as u8))
    }
    pub const fn index(self) -> usize {
        self.0 as usize
    }
    pub const fn layout(self) -> ChannelLayout {
        match self.0 {
            0..=12 => ChannelLayout {
                item_bytes: 0x40,
                entries: 0x100,
                subchannels: 1,
                state_stride: 0x30,
                write_pointer: 0x20,
            },
            13 => ChannelLayout {
                item_bytes: 0x38,
                entries: 0x100,
                subchannels: 1,
                state_stride: 0x30,
                write_pointer: 0x20,
            },
            // Aurora's notification rings; 0xd8 payloads live in a separate region.
            14 => ChannelLayout {
                item_bytes: 0x38,
                entries: 0x100,
                subchannels: 6,
                state_stride: 0x30,
                write_pointer: 0x20,
            },
            15 => ChannelLayout {
                item_bytes: 0x38,
                entries: 0x200,
                subchannels: 1,
                state_stride: 0x30,
                write_pointer: 0x20,
            },
            16 => ChannelLayout {
                item_bytes: 0x40,
                entries: 0x100,
                subchannels: 1,
                state_stride: 0x30,
                write_pointer: 0x20,
            },
            _ => ChannelLayout {
                item_bytes: 0x14,
                entries: 0x100,
                subchannels: 1,
                state_stride: 0x20,
                write_pointer: 0x10,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelLayout {
    item_bytes: usize,
    entries: u32,
    subchannels: u8,
    state_stride: usize,
    /// Read pointer is at offset zero in each state; both pointers are u32 slot indices.
    write_pointer: usize,
}
impl ChannelLayout {
    pub const fn item_bytes(self) -> usize {
        self.item_bytes
    }
    pub const fn entries(self) -> u32 {
        self.entries
    }
    pub const fn subchannels(self) -> u8 {
        self.subchannels
    }
    pub const fn state_stride(self) -> usize {
        self.state_stride
    }
    pub const fn write_pointer(self) -> usize {
        self.write_pointer
    }
    pub const fn state_bytes(self) -> usize {
        self.state_stride * self.subchannels as usize
    }
    pub const fn ring_bytes(self) -> usize {
        self.item_bytes * self.entries as usize * self.subchannels as usize
    }
    pub fn entry_offset(self, subchannel: u8, index: u32) -> Result<usize, Error> {
        if subchannel >= self.subchannels || index >= self.entries {
            return Err(Error::Index);
        }
        Ok((subchannel as usize * self.entries as usize + index as usize) * self.item_bytes)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelRing {
    id: ChannelId,
    state: Region,
    ring: Region,
}
impl ChannelRing {
    pub fn new(id: ChannelId, state: Region, ring: Region) -> Result<Self, Error> {
        state.require(id.layout().state_bytes(), 4)?;
        ring.require(id.layout().ring_bytes(), 4)?;
        if state.overlaps(ring) {
            return Err(Error::Overlap);
        }
        Ok(Self { id, state, ring })
    }
    pub const fn id(self) -> ChannelId {
        self.id
    }
    pub const fn state(self) -> Region {
        self.state
    }
    pub const fn ring(self) -> Region {
        self.ring
    }
    pub fn descriptor(self) -> [u8; CHANNEL_INFO_BYTES] {
        let mut out = [0; CHANNEL_INFO_BYTES];
        u64_at(&mut out, 0, self.state.address.canonical());
        u64_at(&mut out, 8, self.ring.address.canonical());
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelSet([ChannelRing; CHANNEL_COUNT]);
impl ChannelSet {
    pub fn new(channels: [ChannelRing; CHANNEL_COUNT]) -> Result<Self, Error> {
        for (index, channel) in channels.iter().enumerate() {
            if channel.id.index() != index {
                return Err(Error::Channel);
            }
            for previous in &channels[..index] {
                for a in [channel.state, channel.ring] {
                    for b in [previous.state, previous.ring] {
                        if a.overlaps(b) {
                            return Err(Error::Overlap);
                        }
                    }
                }
            }
        }
        Ok(Self(channels))
    }
    pub const fn channels(&self) -> &[ChannelRing; CHANNEL_COUNT] {
        &self.0
    }
}

/// All runtime pointers must be supplied explicitly. Buffers must be initialized by the owner.
#[derive(Clone, Copy, Debug)]
pub struct RuntimePointers {
    pub channels: ChannelSet,
    pub stats_vertex: Region,
    pub stats_fragment: Region,
    pub stats_compute: Region,
    pub hw_cal_a: Region,
    pub fault_info: Region,
    pub timestamp_scratch: Region,
    pub hw_cal_b: Region,
    pub firmware_log_payload: Region,
    pub scratch_1b8: Region,
    pub scratch_1c0: Region,
    pub scratch_1c8: Region,
    pub buffer_manager_gpu: Region,
    pub buffer_manager_firmware: Region,
}
impl RuntimePointers {
    /// Writes a new unpublished object. Does not modify `out` if validation fails.
    pub fn encode_into(&self, out: &mut [u8]) -> Result<(), Error> {
        exact(out, RUNTIME_POINTERS_BYTES)?;
        let pointers = [
            (0x170, self.stats_vertex, VERTEX_STATS_BYTES),
            (0x178, self.stats_fragment, FRAGMENT_STATS_BYTES),
            (0x180, self.stats_compute, COMPUTE_STATS_ALLOCATION_BYTES),
            (0x188, self.hw_cal_a, HW_CAL_A_BYTES),
            (0x190, self.fault_info, 0x80),
            (0x198, self.timestamp_scratch, 0xc0),
            (0x1a0, self.hw_cal_b, HW_CAL_B_BYTES),
            (0x1b0, self.firmware_log_payload, FW_LOG_PAYLOAD_BYTES),
            (0x1b8, self.scratch_1b8, 0x1000),
            (0x1c0, self.scratch_1c0, 0x300),
            (0x1c8, self.scratch_1c8, 0x1000),
            (0x214, self.buffer_manager_gpu, 0x4000),
            (0x21c, self.buffer_manager_firmware, 0x4000),
        ];
        for (_, pointer, minimum) in pointers {
            pointer.require(minimum, 4)?;
        }
        if self.buffer_manager_gpu.address.raw() & (PAGE_SIZE - 1)
            != self.buffer_manager_firmware.address.raw() & (PAGE_SIZE - 1)
        {
            return Err(Error::Alignment);
        }
        let log_channel = self.channels.0[ChannelId::FW_LOG.index()];
        if self.firmware_log_payload.overlaps(log_channel.ring)
            || self.firmware_log_payload.overlaps(log_channel.state)
        {
            return Err(Error::Overlap);
        }
        out.fill(0);
        for (index, channel) in self.channels.0.iter().enumerate() {
            out[index * CHANNEL_INFO_BYTES..(index + 1) * CHANNEL_INFO_BYTES]
                .copy_from_slice(&channel.descriptor());
        }
        for (offset, pointer, _) in pointers {
            u64_at(out, offset, pointer.address.canonical());
        }
        u64_at(out, 0x1a8, self.hw_cal_b.address.canonical());
        u32_at(out, 0x6b38, 0xff);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InitData {
    pub preempt: Region,
    pub runtime_pointers: Region,
    pub globals: Region,
    pub firmware_status: Region,
}
impl InitData {
    pub fn encode(self) -> Result<[u8; INIT_DATA_BYTES], Error> {
        self.preempt.require(PREEMPT_BYTES, 4)?;
        self.runtime_pointers.require(RUNTIME_POINTERS_BYTES, 4)?;
        self.globals.require(GLOBALS_BYTES, 4)?;
        self.firmware_status.require(FW_STATUS_BYTES, 4)?;
        let mut out = [0; INIT_DATA_BYTES];
        for (i, word) in [0x6ba0u16, 0x1f28, 0x601, 0xb0].iter().enumerate() {
            out[i * 2..i * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        for (offset, pointer) in [
            (8, self.preempt),
            (0x18, self.runtime_pointers),
            (0x20, self.globals),
            (0x28, self.firmware_status),
        ] {
            u64_at(&mut out, offset, pointer.address.canonical());
        }
        out[0x30..0x34].copy_from_slice(&[0, 0x40, 14, 3]);
        for (index, (shift, entries)) in [(36u8, 8u16), (25, 2048), (14, 2048)].iter().enumerate() {
            let offset = 0x34 + index * 0x20;
            out[offset..offset + 4].copy_from_slice(&[8, 14, 14, *shift]);
            out[offset + 4..offset + 6].copy_from_slice(&entries.to_le_bytes());
            out[offset + 6..offset + 8].copy_from_slice(&0x4000u16.to_le_bytes());
            u64_at(&mut out, offset + 8, 1);
            u64_at(&mut out, offset + 16, 0xffffffc000);
            u64_at(&mut out, offset + 24, ((*entries as u64) - 1) << shift);
        }
        u32_at(&mut out, 0xa8, 1);
        Ok(out)
    }
}

pub fn firmware_status(channel: ChannelRing) -> Result<[u8; FW_STATUS_BYTES], Error> {
    if channel.id != ChannelId::FW_CONTROL {
        return Err(Error::Channel);
    }
    let mut out = [0; FW_STATUS_BYTES];
    out[..CHANNEL_INFO_BYTES].copy_from_slice(&channel.descriptor());
    Ok(out)
}

/// Fully known initial fragment statistics fields; other fields start at zero.
pub fn initialize_fragment_stats(out: &mut [u8]) -> Result<(), Error> {
    exact(out, FRAGMENT_STATS_BYTES)?;
    out.fill(0);
    u32_at(out, 0x108, u32::MAX);
    u32_at(out, 0x120, u32::MAX);
    Ok(())
}

pub const fn device_control_initialize() -> [u8; 0x40] {
    let mut bytes = [0; 0x40];
    bytes[0] = 0x1a;
    bytes
}
pub const fn device_control_update_idle_timestamp() -> [u8; 0x40] {
    let mut bytes = [0; 0x40];
    bytes[0] = 0x23;
    bytes
}

/// Aurora's FWCtl cache-flush payload. The handoff record and completion protocol are separate.
pub fn firmware_cache_flush(slot: FlushSlot, range: PageRange) -> Result<[u8; 0x14], Error> {
    let pages = u16::try_from(range.pages()).map_err(|_| Error::Length)?;
    let mut bytes = [0; 0x14];
    u64_at(&mut bytes, 0, range.start().canonical());
    u32_at(&mut bytes, 0xc, slot.index() as u32);
    bytes[0x10..0x12].copy_from_slice(&pages.to_le_bytes());
    bytes[0x12..0x14].copy_from_slice(&2u16.to_le_bytes());
    Ok(bytes)
}

/// T8112 firmware IO requests from pinned Aurora hw/t8112.rs, not MMIO grants.
#[derive(Clone, Copy, Debug)]
pub struct IoRegion {
    pub slot: usize,
    pub physical: u64,
    pub bytes: u32,
    pub writable: bool,
}
pub const IO_REGIONS: [IoRegion; 12] = [
    IoRegion {
        slot: 0,
        physical: 0x204d00000,
        bytes: 0x14000,
        writable: true,
    },
    IoRegion {
        slot: 1,
        physical: 0x20e100000,
        bytes: 0x4000,
        writable: false,
    },
    IoRegion {
        slot: 2,
        physical: 0x23b0c4000,
        bytes: 0x4000,
        writable: true,
    },
    IoRegion {
        slot: 3,
        physical: 0x204000000,
        bytes: 0x20000,
        writable: true,
    },
    IoRegion {
        slot: 7,
        physical: 0x23b2c0000,
        bytes: 0x1000,
        writable: false,
    },
    IoRegion {
        slot: 9,
        physical: 0x204d80000,
        bytes: 0x8000,
        writable: true,
    },
    IoRegion {
        slot: 10,
        physical: 0x204d61000,
        bytes: 0x1000,
        writable: true,
    },
    IoRegion {
        slot: 11,
        physical: 0x200000000,
        bytes: 0xd6400,
        writable: true,
    },
    IoRegion {
        slot: 16,
        physical: 0x204e00000,
        bytes: 0x10000,
        writable: true,
    },
    IoRegion {
        slot: 17,
        physical: 0x27d050000,
        bytes: 0x4000,
        writable: true,
    },
    IoRegion {
        slot: 18,
        physical: 0x23b3d0000,
        bytes: 0x1000,
        writable: true,
    },
    IoRegion {
        slot: 19,
        physical: 0x23b3c0000,
        bytes: 0x1000,
        writable: false,
    },
];

/// Explicit runtime replacements in an owned copy of kboot's calibrated HWDataB.
#[derive(Clone, Copy, Debug)]
pub struct HwDataBPatch {
    pub unknown_page: GpuVa,
    pub timestamp_base: GpuVa,
    pub ttbat_physical: u64,
    /// Addresses of the 12 IO_REGIONS in that order, including each physical page offset.
    pub io_addresses: [GpuVa; 12],
}

/// Checks layout lengths and HWDataB's chip field, not personalized calibration contents.
pub fn check_calibration(a: &[u8], b: &[u8], globals: &[u8]) -> Result<(), Error> {
    exact(a, HW_CAL_A_BYTES)?;
    exact(b, HW_CAL_B_BYTES)?;
    exact(globals, GLOBALS_BYTES)?;
    if u32::from_le_bytes(b[HW_B_CHIP_ID..HW_B_CHIP_ID + 4].try_into().unwrap()) != 0x8112 {
        return Err(Error::Chip);
    }
    Ok(())
}
impl HwDataBPatch {
    pub fn apply(self, out: &mut [u8]) -> Result<(), Error> {
        exact(out, HW_CAL_B_BYTES)?;
        if u32::from_le_bytes(out[HW_B_CHIP_ID..HW_B_CHIP_ID + 4].try_into().unwrap()) != 0x8112 {
            return Err(Error::Chip);
        }
        for address in [self.unknown_page, self.timestamp_base] {
            if address.raw() == 0 {
                return Err(Error::Address);
            }
            if address.raw() & (PAGE_SIZE - 1) != 0 {
                return Err(Error::Alignment);
            }
        }
        if self.ttbat_physical == 0 || self.ttbat_physical >= 1 << 40 {
            return Err(Error::Address);
        }
        if self.ttbat_physical & (PAGE_SIZE - 1) != 0 {
            return Err(Error::Alignment);
        }
        for (index, (region, address)) in IO_REGIONS.iter().zip(self.io_addresses).enumerate() {
            if address.raw() & (PAGE_SIZE - 1) != region.physical & (PAGE_SIZE - 1) {
                return Err(Error::Alignment);
            }
            Region::new(address, region.bytes as u64)?;
            let start = address.raw() & !(PAGE_SIZE - 1);
            let end = (address.raw() + region.bytes as u64 + PAGE_SIZE - 1) & !(PAGE_SIZE - 1);
            for (previous, previous_address) in IO_REGIONS[..index]
                .iter()
                .zip(self.io_addresses[..index].iter())
            {
                let previous_start = previous_address.raw() & !(PAGE_SIZE - 1);
                let previous_end = (previous_address.raw() + previous.bytes as u64 + PAGE_SIZE - 1)
                    & !(PAGE_SIZE - 1);
                if start < previous_end && previous_start < end {
                    return Err(Error::Overlap);
                }
            }
        }
        u64_at(out, HW_B_UNKNOWN_PAGE, self.unknown_page.canonical());
        u64_at(out, HW_B_TIMESTAMP_BASE, self.timestamp_base.canonical());
        u64_at(out, HW_B_TTBAT_PHYSICAL, self.ttbat_physical);
        out[HW_B_IO_MAPPINGS..HW_B_IO_MAPPINGS + IO_MAPPING_BYTES * IO_MAPPING_COUNT].fill(0);
        for (region, address) in IO_REGIONS.iter().zip(self.io_addresses) {
            let offset = HW_B_IO_MAPPINGS + region.slot * IO_MAPPING_BYTES;
            u64_at(out, offset, region.physical);
            u64_at(out, offset + 8, address.canonical());
            u32_at(out, offset + 16, region.bytes);
            u32_at(out, offset + 20, region.bytes);
            u64_at(out, offset + 24, region.writable as u64);
        }
        // T8112 has no separately mapped SGX SRAM in either reference configuration.
        u64_at(out, HW_B_SRAM_POINTER, 0);
        Ok(())
    }
}
