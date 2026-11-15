// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use apple_agx_service::lifetime::{Id, Mapping};

fn compute_plan() -> Plan {
    let mut bytes = alloc::vec![0;72];
    bytes[0..2].copy_from_slice(&1u16.to_le_bytes());
    bytes[2..4].copy_from_slice(&64u16.to_le_bytes());
    bytes[4..8].fill(0xff);
    bytes[16..24].copy_from_slice(&0x10000u64.to_le_bytes());
    bytes[24..32].copy_from_slice(&0x10004u64.to_le_bytes());
    Plan::prepare(
        &bytes,
        &[Mapping {
            bo: Id::from_raw(1),
            address: 0x10000,
            offset: 0,
            bytes: 0x4000,
            flags: 2,
        }],
        0x1100000000,
    )
    .unwrap()
}
#[test]
fn completion_requires_actual_event_exact_stamp_and_consumed_entries() {
    assert_eq!(
        stage_complete(false, 0x100, 0x100, 0x100, 1, 1, 1, 1),
        Ok(false)
    );
    assert_eq!(stage_complete(true, 0, 0x100, 0x100, 1, 1, 1, 1), Ok(false));
    assert_eq!(
        stage_complete(true, 0x1ff, 0x100, 0x100, 1, 1, 1, 1),
        Ok(false)
    );
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x100, 0, 1, 1, 1),
        Ok(false)
    );
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x100, 1, 0, 1, 1),
        Ok(true)
    );
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x100, 1, RING_ENTRIES, 1, 1),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x100, 1, 1, RING_ENTRIES, 1),
        Err(Error::InvalidArgs)
    );
    // A target past the latest stamp the pipe issued is malformed.
    assert_eq!(
        stage_complete(true, 0x200, 0x200, 0x100, 1, 1, 1, 1),
        Err(Error::InvalidArgs)
    );
}
#[test]
fn later_jobs_on_the_pipe_do_not_hide_an_earlier_completion() {
    // A later job is published (write 5) and may already have finished.
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x300, 1, 1, 5, 1),
        Ok(true)
    );
    assert_eq!(
        stage_complete(true, 0x300, 0x100, 0x300, 5, 1, 5, 1),
        Ok(true)
    );
    // Not yet: the read pointer has not reached this target's tail, or its stamp.
    assert_eq!(
        stage_complete(true, 0x300, 0x100, 0x300, 0, 1, 5, 1),
        Ok(false)
    );
    assert_eq!(
        stage_complete(true, 0x000, 0x100, 0x300, 5, 1, 5, 1),
        Ok(false)
    );
    // A stamp beyond anything issued is not completion.
    assert_eq!(
        stage_complete(true, 0x400, 0x100, 0x300, 5, 1, 5, 1),
        Ok(false)
    );
    // Across the ring's end: tail 2 after a wrap, write 4, read 3.
    let last = RING_ENTRIES - 1;
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x200, 3, 1, 4, 2),
        Ok(true)
    );
    assert_eq!(
        stage_complete(true, 0x100, 0x100, 0x200, last, 1, 4, 2),
        Ok(false)
    );
    // Stamps wrap too.
    assert_eq!(
        stage_complete(true, 0x0000_0100, 0xffff_ff00, 0x0000_0200, 3, 1, 4, 2),
        Ok(true)
    );
}
#[test]
fn source_soft_fault_auxiliary_is_not_a_completion_or_fault() {
    let flags = event::Flags::from_words([1, 0, 0, 0]);
    let auxiliary = event::Event::Flag {
        firing: flags,
        auxiliary: 1,
    };
    assert_eq!(event_error(auxiliary), None);
    assert_eq!(stage_complete(true, 0, 0x100, 0x100, 1, 1, 1, 1), Ok(false));
    assert_eq!(
        event_error(event::Event::Fault { payload: [0; 0x34] }),
        Some(Error::InvalidArgs)
    );
    assert_eq!(
        event_error(event::Event::Timeout {
            counter: 0,
            opaque: 0,
            slot: None
        }),
        Some(Error::TimedOut)
    );
}
#[test]
fn source_priority_reverses_drm_order_without_a_realtime_default() {
    assert_eq!(priority(0).unwrap().index(), 3);
    assert_eq!(priority(1).unwrap().index(), 2);
    assert_eq!(priority(2).unwrap().index(), 1);
    assert_eq!(priority(3).unwrap().index(), 0);
    assert_eq!(priority(4), Err(Error::InvalidArgs));
}
#[test]
fn host_plan_timestamp_shape_and_notify_steps_are_exact() {
    let plan = compute_plan();
    assert_eq!(command_steps(plan.commands()[0].operation()), 1);
    assert!(encode::validate_times(&plan, &[ResolvedCommandTimes::Compute([None; 2])]).is_ok());
    assert_eq!(encode::validate_times(&plan, &[]), Err(Error::InvalidArgs));
    assert_eq!(
        encode::validate_times(
            &plan,
            &[ResolvedCommandTimes::Render {
                vertex: [None; 2],
                fragment: [None; 2]
            }]
        ),
        Err(Error::WrongType)
    );
}
#[test]
fn serialized_compute_then_render_cannot_mask_the_predecessor_event() {
    fn target(pipe: usize) -> StageTarget {
        StageTarget {
            pipe,
            target: event::Slot::new(pipe as u32)
                .unwrap()
                .initial_stamp()
                .next(),
            wptr: 1,
            seen: false,
            mark: 0,
            last_index: 0,
        }
    }
    let compute = CommandImage {
        rings: Vec::new(),
        targets: alloc::vec![target(2)],
    };
    let render = CommandImage {
        rings: Vec::new(),
        targets: alloc::vec![target(0), target(1)],
    };
    let first = notifier_target(0, &compute).unwrap();
    assert_eq!(first, 1);
    // Firmware has completed one notification; the first event is available
    // even though the second image has not been exposed yet. Counting the
    // entire three-notification plan here would suppress this event.
    let processed = 1;
    assert!(processed >= first);
    let second = notifier_target(first, &render).unwrap();
    assert_eq!(second, 3);
    assert!(processed < second);
    assert_eq!(notifier_target(u64::MAX, &compute), Err(Error::OutOfRange));
    assert_eq!(
        notifier_target(
            0,
            &CommandImage {
                rings: Vec::new(),
                targets: Vec::new()
            }
        ),
        Err(Error::InvalidArgs)
    );
}

#[test]
fn completed_metadata_is_pooled_within_bounds_and_the_rest_is_unmapped() {
    let mut spare = Vec::new();
    let mut job = Metadata::default();
    for id in 0..SPARE_COUNT as u64 + 3 {
        job.buffers.push(OwnerBuffer::detached(id, 0x4000));
        job.keys.push((OwnerRole::FirmwarePrivate, 0x100));
    }
    job.recycle(&mut spare);
    assert_eq!(spare.len(), SPARE_COUNT);
    assert_eq!(job.buffers.len(), 3);
    assert!(job.keys.is_empty());
    assert!(
        spare
            .iter()
            .all(|s| s.role == OwnerRole::FirmwarePrivate && s.bytes == 0x100)
    );
    let mut spare = Vec::new();
    let mut large = Metadata::default();
    for id in 0..3 {
        large
            .buffers
            .push(OwnerBuffer::detached(id, SPARE_BYTES / 2));
        large.keys.push((OwnerRole::GpuShared, SPARE_BYTES / 2));
    }
    large.recycle(&mut spare);
    assert_eq!(spare.len(), 2);
    assert_eq!(large.buffers, [OwnerBuffer::detached(2, SPARE_BYTES / 2)]);
}

fn image(pipes: &[usize]) -> CommandImage {
    CommandImage {
        rings: Vec::new(),
        targets: pipes
            .iter()
            .map(|&pipe| StageTarget {
                pipe,
                target: event::StampValue::from_raw(0),
                wptr: 0,
                seen: false,
                mark: 0,
                last_index: 0,
            })
            .collect(),
    }
}
#[test]
fn only_jobs_of_several_compute_commands_are_exposed_together() {
    assert!(encode::batchable(&[image(&[2]), image(&[2])]));
    assert!(!encode::batchable(&[image(&[2])]));
    assert!(!encode::batchable(&[image(&[2]), image(&[0, 1])]));
    assert!(!encode::batchable(&[image(&[0, 1]), image(&[0, 1])]));
    assert!(!encode::batchable(&[]));
}

fn flight(queue: usize, compute: bool) -> InFlight {
    on(queue, compute, 1)
}
fn on(queue: usize, compute: bool, slot: u8) -> InFlight {
    InFlight {
        ticket: queue as u64,
        queue,
        compute,
        deadline: u64::MAX,
        slot,
    }
}
#[test]
fn an_operation_on_one_vm_waits_only_for_that_vms_jobs_and_holds_back_only_them() {
    // A faulted realm's queue retirement in VM 3 while VM 1 renders steadily (hallow 9bf999d21: the browser's
    // Submits failed behind Quake's retirement when every operation waited for, and held back, every job).
    let rendering = [on(10, false, 1), on(11, true, 1)];
    assert!(!conflicts(&rendering, Some(3)));
    assert!(!holds_back(Some(3), 1));
    // The same VM's jobs still finish first, and its new ones wait.
    assert!(conflicts(&[on(12, false, 3)], Some(3)));
    assert!(holds_back(Some(3), 3));
    // The owner's own mappings, which any job may read, wait for every job and hold back every VM.
    assert!(conflicts(&rendering, None));
    assert!(holds_back(None, 1));
    assert!(!conflicts(&[], None));
}
#[test]
fn jobs_overlap_across_queues_and_only_compute_overlaps_on_one_queue() {
    assert!(admits(&[], 1, false));
    assert!(admits(&[flight(1, false)], 2, false));
    assert!(admits(&[flight(1, true)], 1, true));
    assert!(!admits(&[flight(1, true)], 1, false));
    assert!(!admits(&[flight(1, false)], 1, true));
    assert!(!admits(&[flight(1, false)], 1, false));
    let full: Vec<_> = (0..MAX_IN_FLIGHT).map(|q| flight(q + 10, true)).collect();
    assert!(!admits(&full, 1, true));
}
