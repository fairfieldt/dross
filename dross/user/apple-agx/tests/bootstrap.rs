// SPDX-License-Identifier: GPL-2.0-or-later
mod common;
use apple_agx::{
    Error,
    bootstrap::*,
    handoff::FlushSlot,
    mailbox::QueueKind,
    uat::{GpuVa, PageRange},
};
use common::*;

#[test]
fn regions_reject_null_wrap_and_half_crossing() {
    assert_eq!(Region::new(GpuVa::new(0).unwrap(), 4), Err(Error::Address));
    assert_eq!(
        Region::new(GpuVa::new(4).unwrap(), 0),
        Err(Error::EmptyRange)
    );
    assert_eq!(
        Region::new(GpuVa::new(0x7ffffffffc).unwrap(), 8),
        Err(Error::CrossHalf)
    );
    assert_eq!(
        Region::new(GpuVa::new(u64::MAX - 3).unwrap(), 8),
        Err(Error::Address)
    );
    assert!(Region::new(GpuVa::new(u64::MAX - 3).unwrap(), 4).is_ok());
    let span = region(0x4004, 0x100);
    assert_eq!(span.require(0x101, 4), Err(Error::Length));
    for alignment in [0, 3, 8] {
        assert_eq!(span.require(0x100, alignment), Err(Error::Alignment));
    }
}

#[test]
fn channel_slots_and_ring_indices_are_bounded() {
    for priority in 0..4 {
        for (kind, position) in [
            (QueueKind::Tiler, 0),
            (QueueKind::Render, 1),
            (QueueKind::Compute, 2),
        ] {
            assert_eq!(
                ChannelId::queue(priority, kind).unwrap().index(),
                priority as usize * 3 + position
            );
        }
    }
    assert_eq!(ChannelId::queue(4, QueueKind::Tiler), Err(Error::Priority));
    for index in 18..=u8::MAX {
        assert_eq!(ChannelId::new(index), Err(Error::Channel));
    }
    for index in 0..18 {
        let layout = ChannelId::new(index).unwrap().layout();
        let last = layout
            .entry_offset(layout.subchannels() - 1, layout.entries() - 1)
            .unwrap();
        assert_eq!(last + layout.item_bytes(), layout.ring_bytes());
        assert_eq!(
            layout.entry_offset(layout.subchannels(), 0),
            Err(Error::Index)
        );
        assert_eq!(layout.entry_offset(0, layout.entries()), Err(Error::Index));
    }
    let log = ChannelId::FW_LOG.layout();
    assert_eq!(log.ring_bytes(), 0x15000);
    assert_eq!(log.state_bytes(), 0x120);
    assert_eq!(FW_LOG_PAYLOAD_BYTES, 0x51000);
    assert_eq!(ChannelId::FW_CONTROL.layout().write_pointer(), 0x10);
    assert_eq!(ChannelId::DEVICE_CONTROL.layout().write_pointer(), 0x20);
}

#[test]
fn channel_descriptors_reject_aliasing_and_wrong_order() {
    let ordinary = channel(0, 0x1000000000);
    assert_eq!(
        ChannelRing::new(
            ChannelId::new(0).unwrap(),
            ordinary.state(),
            ordinary.state()
        ),
        Err(Error::Length)
    );
    assert_eq!(
        ChannelRing::new(
            ChannelId::new(0).unwrap(),
            region(0x10000, 0x4000),
            region(0x10000, 0x4000)
        ),
        Err(Error::Overlap)
    );
    let mut channels = core::array::from_fn(|index| channel(index as u8, 0x1000000000));
    channels.swap(0, 1);
    assert_eq!(ChannelSet::new(channels), Err(Error::Channel));
    channels.swap(0, 1);
    channels[1] = ChannelRing::new(
        ChannelId::new(1).unwrap(),
        channels[0].state(),
        channels[1].ring(),
    )
    .unwrap();
    assert_eq!(ChannelSet::new(channels), Err(Error::Overlap));
    assert_eq!(firmware_status(ordinary), Err(Error::Channel));
}

#[test]
fn runtime_validation_is_atomic_and_retains_required_pointers() {
    let mut runtime = runtime(0xffff_ff80_0000_0000);
    let mut out = vec![0xa5; RUNTIME_POINTERS_BYTES];
    runtime.stats_compute = region(0x4000, 0x100);
    assert_eq!(runtime.encode_into(&mut out), Err(Error::Length));
    assert!(out.iter().all(|byte| *byte == 0xa5));
    runtime.stats_compute = region(0x4000, COMPUTE_STATS_ALLOCATION_BYTES);
    runtime.firmware_log_payload = runtime.channels.channels()[14].ring();
    assert_eq!(runtime.encode_into(&mut out), Err(Error::Length));
    runtime = common::runtime(0xffff_ff80_0000_0000);
    runtime.encode_into(&mut out).unwrap();
    let read = |offset| u64::from_le_bytes(out[offset..offset + 8].try_into().unwrap());
    assert_eq!(read(0x188), runtime.hw_cal_a.address().canonical());
    assert_eq!(read(0x1a0), read(0x1a8));
    assert_eq!(
        read(0x1b0),
        runtime.firmware_log_payload.address().canonical()
    );
    assert_eq!(read(0x214), 0x420000000);
    assert_eq!(&out[0x6b38..0x6b3c], &0xffu32.to_le_bytes());
    assert!(out[0x224..0x6b38].iter().all(|byte| *byte == 0));
}

#[test]
fn initdata_has_version_and_t8112_physical_geometry() {
    let source = init_data(0xffff_ff80_0000_0000);
    let out = source.encode().unwrap();
    assert_eq!(&out[..8], &[0xa0, 0x6b, 0x28, 0x1f, 1, 6, 0xb0, 0]);
    assert_eq!(
        u64::from_le_bytes(out[8..16].try_into().unwrap()),
        source.preempt.address().canonical()
    );
    assert_eq!(&out[0x30..0x34], &[0, 0x40, 14, 3]);
    assert_eq!(
        u64::from_le_bytes(out[0x44..0x4c].try_into().unwrap()),
        0xffffffc000
    );
    assert_eq!(&out[0xa8..0xac], &1u32.to_le_bytes());
    let mut invalid = source;
    invalid.globals = region(0x4000, GLOBALS_BYTES - 1);
    assert_eq!(invalid.encode(), Err(Error::Length));
}

#[test]
fn calibrated_blob_lengths_and_chip_are_checked() {
    let a = vec![0; HW_CAL_A_BYTES];
    let b = hw_b();
    let globals = vec![0; GLOBALS_BYTES];
    check_calibration(&a, &b, &globals).unwrap();
    assert_eq!(
        check_calibration(&a[..a.len() - 1], &b, &globals),
        Err(Error::Length)
    );
    assert_eq!(
        check_calibration(&a, &b, &globals[..globals.len() - 1]),
        Err(Error::Length)
    );
    let mut other_chip = b;
    other_chip[HW_B_CHIP_ID..HW_B_CHIP_ID + 4].copy_from_slice(&0x8103u32.to_le_bytes());
    assert_eq!(
        check_calibration(&a, &other_chip, &globals),
        Err(Error::Chip)
    );
}

#[test]
fn calibration_patches_only_the_explicit_runtime_fields() {
    let source = hw_b();
    let mut out = source.clone();
    patch(0xffff_ff80_0000_0000).apply(&mut out).unwrap();
    for index in 0..out.len() {
        let patched = (HW_B_UNKNOWN_PAGE..HW_B_TIMESTAMP_BASE + 8).contains(&index)
            || (HW_B_IO_MAPPINGS..HW_B_SRAM_POINTER + 8).contains(&index)
            || (HW_B_TTBAT_PHYSICAL..HW_B_TTBAT_PHYSICAL + 8).contains(&index);
        if !patched {
            assert_eq!(
                out[index], source[index],
                "unrelated calibration byte {index:x}"
            );
        }
    }
    assert_eq!(&out[HW_B_SRAM_POINTER..HW_B_SRAM_POINTER + 8], &[0; 8]);
    let mut invalid = patch(0x1000000000);
    invalid.io_addresses[10] = GpuVa::new(0x4001).unwrap();
    out = source.clone();
    assert_eq!(invalid.apply(&mut out), Err(Error::Alignment));
    assert_eq!(out, source);
    invalid = patch(0x1000000000);
    invalid.ttbat_physical = 1 << 40;
    assert_eq!(invalid.apply(&mut out), Err(Error::Address));
    assert_eq!(out, source);
    invalid = patch(0x1000000000);
    invalid.io_addresses[1] = invalid.io_addresses[0];
    assert_eq!(invalid.apply(&mut out), Err(Error::Overlap));
    assert_eq!(out, source);
}

#[test]
fn status_and_initial_fragment_statistics_match_initial_state() {
    let out = firmware_status(channel(17, 0x1000000000)).unwrap();
    assert!(out[16..].iter().all(|byte| *byte == 0));
    let mut stats = vec![0xa5; FRAGMENT_STATS_BYTES];
    initialize_fragment_stats(&mut stats).unwrap();
    for (index, byte) in stats.iter().enumerate() {
        assert_eq!(
            *byte,
            if (0x108..0x10c).contains(&index) || (0x120..0x124).contains(&index) {
                0xff
            } else {
                0
            }
        );
    }
    assert_eq!(device_control_initialize()[0], 0x1a);
    assert_eq!(device_control_update_idle_timestamp()[0], 0x23);
}

#[test]
fn firmware_flush_page_count_cannot_truncate() {
    let start = GpuVa::new(0xffff_ff80_0000_4000).unwrap();
    let maximum = PageRange::new(start, 0xffff * 0x4000).unwrap();
    let packet = firmware_cache_flush(FlushSlot::global(), maximum).unwrap();
    assert_eq!(&packet[..8], &start.canonical().to_le_bytes());
    assert_eq!(&packet[0xc..0x10], &64u32.to_le_bytes());
    assert_eq!(&packet[0x10..], &[0xff, 0xff, 2, 0]);
    let too_many = PageRange::new(start, 0x10000 * 0x4000).unwrap();
    assert_eq!(
        firmware_cache_flush(FlushSlot::global(), too_many),
        Err(Error::Length)
    );
}
