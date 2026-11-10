// SPDX-License-Identifier: GPL-2.0-or-later
//! Host-only input to tools/check-m1n1.py. Every number is hexadecimal.
use apple_agx::{
    handoff::{self, FlushRecord, FlushSlot},
    mailbox::{self, QueueKind},
    uat::{self, ContextId, GpuVa, Leaf, MemoryAttr, PageRange, Protection, Root, Table},
};

fn access((read, write): (bool, bool)) -> String {
    format!(
        "{}{}",
        if read { 'R' } else { '-' },
        if write { 'W' } else { '-' }
    )
}

fn main() {
    for (name, value) in [
        ("PAGE_BITS", uat::PAGE_BITS as u64),
        ("PAGE_SIZE", uat::PAGE_SIZE),
        ("CONTEXTS", uat::CONTEXTS as u64),
        ("VA_MASK", uat::VA_MASK),
        ("PPL_MAGIC", handoff::PPL_MAGIC),
        ("MAGIC_AP", handoff::MAGIC_AP as u64),
        ("MAGIC_FW", handoff::MAGIC_FW as u64),
        ("LOCK_AP", handoff::LOCK_AP as u64),
        ("LOCK_FW", handoff::LOCK_FW as u64),
        ("TURN", handoff::TURN as u64),
        ("CUR_CTX", handoff::CURRENT_CONTEXT as u64),
        ("UNK2", handoff::UNK2 as u64),
        ("UNK3", handoff::UNK3 as u64),
        ("REGION_BYTES", handoff::REGION_BYTES as u64),
        ("FLUSH_SLOTS", handoff::FLUSH_SLOTS as u64),
    ] {
        println!("constant\t{name}\t{value:x}");
    }
    let addresses = [
        0,
        0x3fff,
        0x4000,
        0x1ff_ffff,
        0x200_0000,
        0xf_ffff_ffff,
        0x10_0000_0000,
        0x7f_ffff_ffff,
        0x80_0000_0000,
        0x80_1234_4000,
        0xff_ffff_c000,
        0xff_ffff_ffff,
        0xffff_ff80_0000_0000,
        u64::MAX,
    ];
    for address in addresses {
        let va = GpuVa::new(address).unwrap();
        let [a, b, c, d] = va.indices();
        println!(
            "va\t{address:x}\t{:x}\t{:x}\t{a:x}\t{b:x}\t{c:x}\t{d:x}",
            va.raw(),
            va.canonical()
        );
        let message = mailbox::initdata(va);
        println!(
            "initdata\t{address:x}\t{:x}\t{:x}",
            message.endpoint(),
            message.word()
        );
    }
    for context in 0..uat::CONTEXTS {
        let id = ContextId::new(context).unwrap();
        println!(
            "slot\t{context:x}\t{:x}\t{:x}\t{:x}",
            id.root_offset(false),
            id.root_offset(true),
            FlushSlot::context(id).offset()
        );
        for physical in [0x4000, 0x810_000000, 0xffff_ffff_c000] {
            println!(
                "root\t{physical:x}\t{context:x}\t{:x}",
                Root::new(physical, id).unwrap().bits()
            );
        }
    }
    println!("global-slot\t{:x}", FlushSlot::global().offset());
    for physical in [0x4000, 0x810_000000, 0xffff_ffff_c000] {
        println!(
            "table\t{physical:x}\t{:x}",
            Table::new(physical).unwrap().bits()
        );
    }
    for (name, protection) in [
        ("FirmwareRead", Protection::FirmwareRead),
        ("FirmwareReadWrite", Protection::FirmwareReadWrite),
        (
            "FirmwareReadWriteGpuRead",
            Protection::FirmwareReadWriteGpuRead,
        ),
        ("FirmwareGpuReadWrite", Protection::FirmwareGpuReadWrite),
        ("GpuRead", Protection::GpuRead),
        ("GpuWrite", Protection::GpuWrite),
        ("GpuReadWrite", Protection::GpuReadWrite),
    ] {
        for attr in [MemoryAttr::Cached, MemoryAttr::Device, MemoryAttr::Shared] {
            for non_global in [false, true] {
                for physical in [0, 0x4000, 0x810_000000, 0xffff_ffff_c000] {
                    let leaf = Leaf::new(physical, protection, attr, non_global).unwrap();
                    println!(
                        "leaf\t{physical:x}\t{name}\t{:x}\t{:x}\t{:x}\t{}\t{}",
                        attr as u8,
                        non_global as u8,
                        leaf.bits(),
                        access(protection.gpu_access()),
                        access(protection.firmware_access())
                    );
                }
            }
        }
    }
    for priority in 0..4 {
        for kind in [QueueKind::Tiler, QueueKind::Render, QueueKind::Compute] {
            let message = mailbox::queue_doorbell(priority, kind).unwrap();
            println!(
                "queue\t{priority:x}\t{:x}\t{:x}\t{:x}",
                kind as u8,
                message.endpoint(),
                message.word()
            );
        }
    }
    for (name, message) in [
        ("kick", mailbox::kick_firmware()),
        ("device-control", mailbox::device_control()),
        ("firmware-control", mailbox::firmware_control()),
    ] {
        println!(
            "message\t{name}\t{:x}\t{:x}",
            message.endpoint(),
            message.word()
        );
    }
    for (base, size) in [
        (0, 0x4000),
        (0x1234_4000, 0x8000),
        (0x80_1234_4000, 0xc000),
        (0xffff_ffff_ffff_c000, 0x4000),
    ] {
        let range = PageRange::new(GpuVa::new(base).unwrap(), size).unwrap();
        for (name, record) in [
            ("flush", FlushRecord::cache_flush(range)),
            ("unmap", FlushRecord::unmap(range)),
        ] {
            let bytes: String = record
                .to_le_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            println!(
                "handoff\t{name}\t{base:x}\t{size:x}\t{:x}\t{:x}\t{:x}\t{bytes}",
                record.state(),
                record.address(),
                record.size()
            );
        }
    }
}
