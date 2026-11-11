// SPDX-License-Identifier: GPL-2.0-or-later
//! Offline vectors consumed by tools/check-queue.py. No hardware access.
use apple_agx::{
    bootstrap::Region,
    compute, event,
    mailbox::QueueKind,
    queue,
    uat::{ContextId, GpuVa},
};
fn region(address: u64, bytes: usize) -> Region {
    Region::new(GpuVa::new(address).unwrap(), bytes as u64).unwrap()
}
fn emit(kind: &str, case: usize, bytes: &[u8]) {
    print!("{kind}\t{case}\t");
    for byte in bytes {
        print!("{byte:02x}");
    }
    println!();
}
fn main() {
    for case in 0..2 {
        let private = 0xffffffa000000000 + case as u64 * 0x1000000;
        let shared = 0xffffffa800000000 + case as u64 * 0x1000000;
        let command = region(
            0xffffffa600004000 + case as u64 * 0x1000000,
            compute::COMMAND_BYTES,
        );
        let lower = 0x1500000000 + case as u64 * 0x1000000;
        let slot = event::Slot::new((case * 127) as u32).unwrap();
        let generation = if case == 0 { 19 } else { 0x1122337f };
        let counter = if case == 0 { 3 } else { 0x1122334455667788 };
        let sequence = if case == 0 { 7 } else { 0xfedcba9876543210 };
        let priority = queue::Priority::new(if case == 0 { 2 } else { 3 }).unwrap();
        println!(
            "inputs\t{case}\t{private:x},{shared:x},{:x},{lower:x},{:x},{generation:x},{counter:x},{sequence:x},{:x}",
            command.address().canonical(),
            slot.number(),
            priority.index()
        );
        let layout = queue::RingLayout::new(if case == 0 { 256 } else { 0x500 }).unwrap();
        emit("ring-state", case, &layout.initial_state());
        emit("context", case, &queue::gpu_context());
        let list = region(shared + 0xc000, queue::NOTIFIER_LIST_BYTES);
        emit("notifier-list", case, &queue::notifier_list(list).unwrap());
        emit(
            "notifier",
            case,
            &queue::notifier(region(shared + 0x14000, 8), generation).unwrap(),
        );
        let info = region(private + 0xc000, queue::QUEUE_INFO_BYTES);
        emit(
            "queue-info",
            case,
            &queue::QueueInfo {
                layout,
                kind: QueueKind::Compute,
                priority,
                state: region(shared + 0x4000, queue::RING_STATE_BYTES),
                ring: region(shared + 0x8000, layout.ring_bytes() as usize),
                notifier_list: list,
                gpu_scratch: region(private + 0x18000, queue::QUEUE_SCRATCH_BYTES),
                gpu_context: region(shared + 0x10000, queue::CONTEXT_BYTES),
                uuid: generation,
            }
            .encode()
            .unwrap(),
        );
        emit(
            "run-queue",
            case,
            &queue::RunQueue {
                kind: QueueKind::Compute,
                queue: info,
                layout,
                write_pointer: if case == 0 { 1 } else { 0x4ff },
                event: slot,
                is_new: case == 0,
            }
            .encode()
            .unwrap(),
        );
        let outputs = [region(lower + 0x40000, 129)];
        let job = compute::Job {
            command,
            microsequence: region(private + 0x4000, compute::MICROSEQUENCE_BYTES),
            vm_slot: ContextId::new(if case == 0 { 1 } else { 63 }).unwrap(),
            notifier: region(private + 0x8000, queue::NOTIFIER_BYTES),
            queue: info,
            stats: region(private + 0x10000, compute::STATS_BYTES),
            preempt: region(lower, compute::PREEMPT_BYTES),
            cdm: region(lower + 0x20000, 0x100),
            cdm_end: GpuVa::new(lower + 0x2002c).unwrap(),
            usc_exec_base: GpuVa::new(0x1100000000).unwrap(),
            shared_stamp: event::stamp_region(
                region(shared + 0x18000, event::STAMP_ARRAY_BYTES),
                slot,
            )
            .unwrap(),
            firmware_stamp: event::stamp_region(
                region(private + 0x14000, event::STAMP_ARRAY_BYTES),
                slot,
            )
            .unwrap(),
            expected_stamp: slot.initial_stamp().next(),
            event_slot: slot,
            event_sequence: sequence,
            generation,
            counter,
            timestamps: region(shared + 0x1c000, 16),
            attachments: &outputs,
        };
        let encoded = job.encode().unwrap();
        emit("command", case, &encoded.command);
        emit("microsequence", case, &encoded.microsequence);
    }
    emit("shared-stamps", 0, &event::initial_shared_stamps());
    println!(
        "globals-pending\t0\t{:x}",
        queue::GLOBALS_PENDING_SUBMISSIONS
    );
}
