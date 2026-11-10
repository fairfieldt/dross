// SPDX-License-Identifier: GPL-2.0-or-later
use apple_agx::{
    Error,
    handoff::{self, FlushRecord, FlushSlot},
    mailbox::{self, QueueKind},
    uat::{self, ContextId, GpuVa, Leaf, MemoryAttr, PageRange, Protection, Root, Table},
};

#[test]
fn addresses_accept_only_raw_or_canonical_40_bit_forms() {
    for raw in [0, 0x4000, uat::HALF_SIZE - 1, uat::HALF_SIZE, uat::VA_MASK] {
        let address = GpuVa::new(raw).unwrap();
        assert_eq!(address.raw(), raw);
        assert_eq!(GpuVa::new(address.canonical()).unwrap(), address);
    }
    assert_eq!(
        GpuVa::new(uat::HALF_SIZE).unwrap().canonical(),
        0xffff_ff80_0000_0000
    );
    assert_eq!(GpuVa::new(uat::VA_MASK).unwrap().canonical(), u64::MAX);
    for alias in [1 << 40, 0x0000_ff80_0000_0000, 0xffff_ff00_0000_4000] {
        assert_eq!(GpuVa::new(alias), Err(Error::Address));
    }
}

#[test]
fn address_indices_cover_every_table_boundary() {
    let cases = [
        (0x3fff, [0, 0, 0, 0]),
        (0x4000, [0, 0, 0, 1]),
        (0x1ff_ffff, [0, 0, 0, 2047]),
        (0x200_0000, [0, 0, 1, 0]),
        (0xf_ffff_ffff, [0, 0, 2047, 2047]),
        (0x10_0000_0000, [0, 1, 0, 0]),
        (0x7f_ffff_ffff, [0, 7, 2047, 2047]),
        (0x80_0000_0000, [1, 0, 0, 0]),
        (0xff_ffff_ffff, [1, 7, 2047, 2047]),
    ];
    for (address, indices) in cases {
        assert_eq!(GpuVa::new(address).unwrap().indices(), indices);
    }
}

#[test]
fn context_ids_bound_both_ttbats_and_handoff_slots() {
    for slot in 0..64 {
        let context = ContextId::new(slot).unwrap();
        assert_eq!(context.number(), slot);
        assert!(context.root_offset(true) + 8 <= uat::CONTEXT_TABLE_BYTES);
        assert_eq!(context.root_offset(true) - context.root_offset(false), 8);
        let flush = FlushSlot::context(context);
        assert_eq!(flush.index(), slot as usize);
        assert!(flush.offset() + handoff::FLUSH_BYTES <= handoff::UNK2);
    }
    for slot in 64..=u8::MAX {
        assert_eq!(ContextId::new(slot), Err(Error::Context));
    }
    assert_eq!(ContextId::new(63).unwrap().root_offset(true), 0x3f8);
    assert_eq!(
        FlushSlot::context(ContextId::new(63).unwrap()).offset(),
        0x608
    );
    assert_eq!(FlushSlot::global().offset(), 0x620);
    assert_eq!(
        FlushSlot::global().offset() + handoff::FLUSH_BYTES,
        handoff::UNK2
    );
    assert_eq!(handoff::UNK3 + 8, handoff::REGION_BYTES);
}

#[test]
fn descriptors_reject_unaligned_or_truncated_physical_addresses() {
    let context = ContextId::new(63).unwrap();
    for address in [1, 0x3fff, 0x4001] {
        assert_eq!(Root::new(address, context), Err(Error::Alignment));
        assert_eq!(Table::new(address), Err(Error::Alignment));
        assert_eq!(
            Leaf::new(address, Protection::GpuReadWrite, MemoryAttr::Shared, true),
            Err(Error::Alignment)
        );
    }
    for address in [1 << 48, u64::MAX] {
        assert_eq!(Root::new(address, context), Err(Error::Address));
        assert_eq!(Table::new(address), Err(Error::Address));
        assert_eq!(
            Leaf::new(address, Protection::GpuReadWrite, MemoryAttr::Shared, true),
            Err(Error::Address)
        );
    }
    assert_eq!(Root::new(0, context), Err(Error::ZeroTable));
    assert_eq!(Table::new(0), Err(Error::ZeroTable));
    assert_eq!(Root::invalid().bits(), 0);
    assert_eq!(
        Root::new(0xffff_ffff_c000, context).unwrap().bits(),
        0x003f_ffff_ffff_c001
    );
    assert_eq!(
        Root::new(0xffff_ffff_c000, context).unwrap().physical(),
        0xffff_ffff_c000
    );
    assert_eq!(
        Table::new(0xffff_ffff_c000).unwrap().bits(),
        0xffff_ffff_c003
    );
    // Physical page zero has a valid encoding; RAM authority belongs to the caller.
    assert_eq!(
        Leaf::new(0, Protection::GpuReadWrite, MemoryAttr::Shared, true)
            .unwrap()
            .physical(),
        0
    );
}

#[test]
fn apple_permissions_match_pinned_reference_vectors() {
    // m1n1 cf37927d PTE() values, also checked at runtime by tools/check-m1n1.py.
    let cases = [
        (
            Protection::FirmwareRead,
            0x0080_0002_0400_0443,
            (false, false),
            (true, false),
        ),
        (
            Protection::FirmwareReadWrite,
            0x00c0_0002_0400_0443,
            (false, false),
            (true, true),
        ),
        (
            Protection::FirmwareReadWriteGpuRead,
            0x00e0_0002_0400_0443,
            (true, false),
            (true, true),
        ),
        (
            Protection::FirmwareGpuReadWrite,
            0x00e0_0002_0400_0403,
            (true, true),
            (true, true),
        ),
        (
            Protection::GpuRead,
            0x0080_0002_0400_0483,
            (true, false),
            (false, false),
        ),
        (
            Protection::GpuWrite,
            0x00a0_0002_0400_0483,
            (false, true),
            (false, false),
        ),
        (
            Protection::GpuReadWrite,
            0x00c0_0002_0400_0483,
            (true, true),
            (false, false),
        ),
    ];
    for (protection, encoded, gpu, firmware) in cases {
        let leaf = Leaf::new(0x204_000000, protection, MemoryAttr::Cached, false).unwrap();
        assert_eq!(leaf.bits(), encoded);
        assert_eq!(leaf.physical(), 0x204_000000);
        assert_eq!(protection.gpu_access(), gpu);
        assert_eq!(protection.firmware_access(), firmware);
    }
    assert_eq!(
        Leaf::new(0x4000, Protection::GpuRead, MemoryAttr::Device, true)
            .unwrap()
            .bits(),
        0x0080_0000_0000_4c87
    );
    assert_eq!(
        Leaf::new(0x4000, Protection::GpuRead, MemoryAttr::Shared, true)
            .unwrap()
            .bits(),
        0x0080_0000_0000_4c8b
    );
}

#[test]
fn page_ranges_preserve_complete_pages_and_do_not_wrap() {
    let at = |address| GpuVa::new(address).unwrap();
    assert_eq!(PageRange::new(at(0), 0), Err(Error::EmptyRange));
    assert_eq!(PageRange::new(at(1), 0x4000), Err(Error::Alignment));
    assert_eq!(PageRange::new(at(0), 0x4001), Err(Error::Alignment));
    assert_eq!(
        PageRange::new(at(uat::HALF_SIZE - 0x4000), 0x8000),
        Err(Error::CrossHalf)
    );
    assert_eq!(PageRange::new(at(0), 0x80_0000_4000), Err(Error::CrossHalf));
    assert_eq!(
        PageRange::new(at(0xff_ffff_c000), 0x8000),
        Err(Error::Address)
    );
    assert_eq!(
        PageRange::new(at(0x4000), 0xffff_ffff_ffff_c000),
        Err(Error::Address)
    );
    let final_page = PageRange::new(at(0xffff_ffff_ffff_c000), 0x4000).unwrap();
    assert_eq!(final_page.pages(), 1);
    assert_eq!(final_page.end_raw(), 1 << 40);
    let lower_half = PageRange::new(at(0), uat::HALF_SIZE).unwrap();
    assert_eq!(lower_half.end_raw(), uat::HALF_SIZE);
    let upper_half = PageRange::new(at(uat::HALF_SIZE), uat::HALF_SIZE).unwrap();
    assert_eq!(upper_half.end_raw(), 1 << 40);
}

#[test]
fn initdata_retains_all_44_canonical_pointer_bits() {
    let lower = mailbox::initdata(GpuVa::new(0x1234_4000).unwrap());
    assert_eq!(lower.endpoint(), 0x20);
    assert_eq!(lower.word(), 0x0081_0000_1234_4000);
    let upper = mailbox::initdata(GpuVa::new(0x80_0000_0000).unwrap());
    assert_eq!(upper.word(), 0x0081_0f80_0000_0000);
    assert_eq!(
        upper,
        mailbox::initdata(GpuVa::new(0xffff_ff80_0000_0000).unwrap())
    );
}

#[test]
fn mailbox_channels_are_typed_and_bounded() {
    for priority in 0..4 {
        for kind in [QueueKind::Tiler, QueueKind::Render, QueueKind::Compute] {
            let message = mailbox::queue_doorbell(priority, kind).unwrap();
            assert_eq!(message.endpoint(), 0x21);
            assert_eq!(message.word() >> 48, 0x83);
            assert!(message.word() & 0xffff < 0x10);
        }
    }
    assert_eq!(
        mailbox::queue_doorbell(3, QueueKind::Compute)
            .unwrap()
            .word(),
        0x0083_0000_0000_000e
    );
    for priority in 4..=u8::MAX {
        assert_eq!(
            mailbox::queue_doorbell(priority, QueueKind::Tiler),
            Err(Error::Priority)
        );
    }
    assert_eq!(mailbox::kick_firmware().word(), 0x0083_0000_0000_0010);
    assert_eq!(mailbox::device_control().word(), 0x0083_0000_0000_0011);
    assert_eq!(mailbox::firmware_control().word(), 0x0084_0000_0000_0000);
    assert!(mailbox::is_channel_event(0x20, 0x0042_0000_0000_0000));
    assert!(!mailbox::is_channel_event(0x21, 0x0042_0000_0000_0000));
    assert!(!mailbox::is_channel_event(0x20, 0x0042_0000_0000_0001));
}

#[test]
fn handoff_payloads_preserve_upper_address_and_unmap_tag() {
    let range = PageRange::new(GpuVa::new(0x80_1234_4000).unwrap(), 0x8000).unwrap();
    let flush = FlushRecord::cache_flush(range);
    assert_eq!(flush.state(), 1);
    assert_eq!(flush.address(), 0xffff_ff80_1234_4000);
    assert_eq!(flush.size(), 0x8000);
    let unmap = FlushRecord::unmap(range);
    assert_eq!(unmap.state(), 2);
    assert_eq!(unmap.address(), 0xdead_ff80_1234_4000);
    assert_eq!(unmap.size(), 0x8000);
    assert_eq!(
        unmap.to_le_bytes(),
        [
            2, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0x34, 0x12, 0x80, 0xff, 0xad, 0xde, 0, 0x80, 0, 0, 0,
            0, 0, 0,
        ]
    );
}
