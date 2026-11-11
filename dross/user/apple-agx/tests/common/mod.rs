// SPDX-License-Identifier: GPL-2.0-or-later
#![allow(dead_code)]
use apple_agx::{bootstrap::*, uat::GpuVa};

pub fn region(address: u64, bytes: usize) -> Region {
    Region::new(GpuVa::new(address).unwrap(), bytes as u64).unwrap()
}
pub fn channel(index: u8, base: u64) -> ChannelRing {
    let id = ChannelId::new(index).unwrap();
    ChannelRing::new(
        id,
        region(
            base + 0x10000 + index as u64 * 0x1000,
            id.layout().state_bytes(),
        ),
        region(
            base + 0x400000 + index as u64 * 0x20000,
            id.layout().ring_bytes(),
        ),
    )
    .unwrap()
}
pub fn runtime(base: u64) -> RuntimePointers {
    RuntimePointers {
        channels: ChannelSet::new(core::array::from_fn(|index| channel(index as u8, base)))
            .unwrap(),
        stats_vertex: region(base + 0x1000000, VERTEX_STATS_BYTES),
        stats_fragment: region(base + 0x1100000, FRAGMENT_STATS_BYTES),
        stats_compute: region(base + 0x1200000, COMPUTE_STATS_ALLOCATION_BYTES),
        hw_cal_a: region(base + 0x1300000, HW_CAL_A_BYTES),
        fault_info: region(base + 0x1400000, 0x80),
        timestamp_scratch: region(base + 0x1500000, 0xc0),
        hw_cal_b: region(base + 0x1600000, HW_CAL_B_BYTES),
        firmware_log_payload: region(base + 0x1700000, FW_LOG_PAYLOAD_BYTES),
        scratch_1b8: region(base + 0x1800000, 0x1000),
        scratch_1c0: region(base + 0x1900000, 0x300),
        scratch_1c8: region(base + 0x1a00000, 0x1000),
        buffer_manager_gpu: region(0x420000000, 0x4000),
        buffer_manager_firmware: region(base + 0x1b00000, 0x4000),
    }
}
pub fn init_data(base: u64) -> InitData {
    InitData {
        preempt: region(base + 0x8000000, PREEMPT_BYTES),
        runtime_pointers: region(base + 0x8100000, RUNTIME_POINTERS_BYTES),
        globals: region(base + 0x8200000, GLOBALS_BYTES),
        firmware_status: region(base + 0x8300000, FW_STATUS_BYTES),
    }
}
pub fn hw_b() -> Vec<u8> {
    let mut bytes: Vec<u8> = (0..HW_CAL_B_BYTES)
        .map(|index| (index.wrapping_mul(37).wrapping_add(19)) as u8)
        .collect();
    bytes[HW_B_CHIP_ID..HW_B_CHIP_ID + 4].copy_from_slice(&0x8112u32.to_le_bytes());
    bytes
}
pub fn patch(base: u64) -> HwDataBPatch {
    HwDataBPatch {
        unknown_page: GpuVa::new(0x7fffff8000).unwrap(),
        timestamp_base: GpuVa::new(base + 0x3000000).unwrap(),
        ttbat_physical: 0x810000000,
        io_addresses: core::array::from_fn(|index| {
            GpuVa::new(
                base + 0x4000000 + index as u64 * 0x200000 + (IO_REGIONS[index].physical & 0x3fff),
            )
            .unwrap()
        }),
    }
}
