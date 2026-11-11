use apple_agx_service::{
    lifetime::{self, Id},
    sync::*,
    wire::{self, Point, SubmitSync},
};

fn id(n: u32) -> Id {
    Id::from_raw(n)
}
fn point(handle: u32, value: u64) -> Point {
    Point { handle, value }
}
fn output(handle: u32, value: u64, timeline: bool) -> SubmitSync {
    SubmitSync {
        timeline,
        point: point(handle, value),
    }
}
fn engine(names: &[u32]) -> Engine {
    let mut e = Engine::new().unwrap();
    for name in names {
        e.owner_insert(id(*name), false).unwrap();
    }
    e
}
fn publish(e: &mut Engine, outputs: &[SubmitSync], payload: &Snapshot) {
    let plan = e.owner_prepare_outputs(outputs, payload).unwrap();
    e.owner_commit_outputs(plan).unwrap();
}

#[test]
fn mesa_signaled_probe_and_actual_wait_expiration_have_distinct_results() {
    let mut e = Engine::new().unwrap();
    e.owner_insert(id(1), true).unwrap();
    let wait = e.begin_wait(false, &[point(1, 0)], WAIT_ALL, 0).unwrap();
    assert_eq!(
        e.poll_wait(wait, 0),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    assert_eq!(e.poll_wait(wait, 0), Err(Error::Stale));
    assert_eq!(e.query(&[1], false), Ok(vec![0]));
    e.reset(&[1]).unwrap();
    assert_eq!(
        e.begin_wait(false, &[point(1, 0)], 0, 0),
        Err(Error::Invalid)
    );
    let wait = e
        .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 5)
        .unwrap();
    assert_eq!(e.poll_wait(wait, 4), Ok(WaitStatus::Pending));
    assert_eq!(e.poll_wait(wait, 5), Ok(WaitStatus::Expired));
    assert_eq!(WaitStatus::Expired.expiration_errno(), Some(-62));
    assert_eq!(e.pending_waits(), 0);
}

#[test]
fn host_replace_reset_destroy_and_transfer_never_signal_old_hardware_payload() {
    let mut e = engine(&[1, 2]);
    let (fence, payload) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 0, false)], &payload);
    let wait = e.begin_wait(false, &[point(1, 0)], 0, 10).unwrap();
    e.transfer(point(1, 0), point(2, 0)).unwrap();
    e.signal(false, &[point(1, 0)]).unwrap();
    assert!(e.resolve(point(1, 0)).unwrap().is_signaled());
    assert!(!payload.is_signaled());
    assert!(!e.resolve(point(2, 0)).unwrap().is_signaled());
    e.reset(&[1]).unwrap();
    e.destroy(id(1)).unwrap();
    assert_eq!(e.poll_wait(wait, 1), Ok(WaitStatus::Pending));
    e.owner_complete_after_verified_completion(&fence).unwrap();
    assert_eq!(
        e.poll_wait(wait, 1),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    assert!(e.resolve(point(2, 0)).unwrap().is_signaled());
    assert_eq!(e.owner_insert(id(1), true), Err(Error::Invalid));
}

#[test]
fn wait_for_submit_captures_first_publication_before_a_later_reset_or_signal() {
    let mut e = engine(&[1]);
    let wait = e
        .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 10)
        .unwrap();
    let available = e
        .begin_wait(true, &[point(1, 0)], WAIT_AVAILABLE, 10)
        .unwrap();
    let (fence, payload) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 0, false)], &payload);
    e.reset(&[1]).unwrap();
    e.signal(false, &[point(1, 0)]).unwrap();
    assert_eq!(
        e.poll_wait(available, 1),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    assert_eq!(e.poll_wait(wait, 1), Ok(WaitStatus::Pending));
    e.owner_complete_after_verified_completion(&fence).unwrap();
    assert_eq!(
        e.poll_wait(wait, 1),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
}

#[test]
fn timeline_availability_and_completed_queries_preserve_all_prior_dependencies() {
    let mut e = engine(&[1]);
    let wait = e
        .begin_wait(true, &[point(1, 3)], WAIT_FOR_SUBMIT, 100)
        .unwrap();
    let available = e
        .begin_wait(true, &[point(1, 3)], WAIT_AVAILABLE, 100)
        .unwrap();
    let (a, pa) = e.owner_new_fence().unwrap();
    let (b, pb) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 4, true)], &pa);
    assert_eq!(
        e.poll_wait(available, 0),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    assert_eq!(
        e.begin_wait(true, &[point(1, 5)], 0, 0),
        Err(Error::Invalid)
    );
    publish(&mut e, &[output(1, 8, true)], &pb);
    assert_eq!(e.query(&[1], true), Ok(vec![8]));
    assert_eq!(e.query(&[1], false), Ok(vec![0]));
    e.owner_complete_after_verified_completion(&b).unwrap();
    assert_eq!(e.query(&[1], false), Ok(vec![0]));
    assert_eq!(e.poll_wait(wait, 1), Ok(WaitStatus::Pending));
    e.owner_complete_after_verified_completion(&a).unwrap();
    assert_eq!(e.query(&[1], false), Ok(vec![8]));
    assert_eq!(
        e.poll_wait(wait, 1),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    // A completed prefix is collected on the next append, without losing its value.
    let (c, pc) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 20, true)], &pc);
    assert_eq!(e.query(&[1], false), Ok(vec![8]));
    assert!(e.resolve(point(1, 7)).unwrap().is_signaled());
    assert!(!e.resolve(point(1, 9)).unwrap().is_signaled());
    e.owner_complete_after_verified_completion(&c).unwrap();
    assert_eq!(e.query(&[1], false), Ok(vec![20]));
}

#[test]
fn transfers_keep_resolved_timeline_shape_and_do_not_follow_future_replacements() {
    let mut e = engine(&[1, 2, 3]);
    let (a, pa) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 4, true)], &pa);
    e.transfer(point(1, 3), point(2, 0)).unwrap();
    e.transfer(point(1, 3), point(3, 9)).unwrap();
    assert_eq!(e.query(&[2, 3], true), Ok(vec![4, 9]));
    assert!(!e.resolve(point(2, 2)).unwrap().is_signaled());
    assert!(matches!(e.resolve(point(2, 5)), Err(Error::Invalid)));
    e.reset(&[1]).unwrap();
    e.signal(true, &[point(1, 100)]).unwrap();
    assert!(!e.resolve(point(2, 0)).unwrap().is_signaled());
    assert!(!e.resolve(point(3, 8)).unwrap().is_signaled());
    e.destroy(id(1)).unwrap();
    e.owner_complete_after_verified_completion(&a).unwrap();
    assert_eq!(e.query(&[2, 3], false), Ok(vec![4, 9]));
}

#[test]
fn resolving_a_point_skips_completed_contained_fences_without_dropping_earlier_dependencies() {
    let mut e = engine(&[1, 2, 3]);
    let (a, pa) = e.owner_new_fence().unwrap();
    let (b, pb) = e.owner_new_fence().unwrap();
    let (_c, pc) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 2, true)], &pa);
    publish(&mut e, &[output(1, 4, true)], &pb);
    publish(&mut e, &[output(1, 8, true)], &pc);
    e.owner_complete_after_verified_completion(&b).unwrap();
    // Point3's own point4 fence is complete, but point2 remains pending.
    // The resolved binary fence is the earlier chain, not a new point4 fence.
    e.transfer(point(1, 3), point(2, 0)).unwrap();
    assert_eq!(e.query(&[2], true), Ok(vec![2]));
    assert!(!e.resolve(point(2, 0)).unwrap().is_signaled());
    e.owner_complete_after_verified_completion(&a).unwrap();
    e.transfer(point(1, 3), point(3, 0)).unwrap();
    assert_eq!(e.query(&[3], true), Ok(vec![0]));
    assert!(e.resolve(point(3, 0)).unwrap().is_signaled());
    assert_eq!(e.query(&[1], false), Ok(vec![4]));
}

#[test]
fn completed_nodes_cannot_hide_pending_dependencies_across_context_or_binary_tails() {
    let mut e = engine(&[1, 2, 3, 4]);
    let (a, pa) = e.owner_new_fence().unwrap();
    let (_b, pb) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 8, true)], &pa);
    e.signal(true, &[point(1, 4)]).unwrap();
    publish(&mut e, &[output(1, 20, true)], &pb);
    e.transfer(point(1, 3), point(2, 0)).unwrap();
    assert_eq!(e.query(&[2], true), Ok(vec![8]));
    assert!(!e.resolve(point(2, 0)).unwrap().is_signaled());
    publish(&mut e, &[output(3, 0, false)], &pa);
    e.signal(true, &[point(3, 4)]).unwrap();
    publish(&mut e, &[output(3, 8, true)], &pb);
    e.transfer(point(3, 3), point(4, 0)).unwrap();
    assert_eq!(e.query(&[4], true), Ok(vec![0]));
    assert!(!e.resolve(point(4, 0)).unwrap().is_signaled());
    e.owner_complete_after_verified_completion(&a).unwrap();
    assert!(e.resolve(point(2, 0)).unwrap().is_signaled());
    assert!(e.resolve(point(4, 0)).unwrap().is_signaled());
    assert!(!e.resolve(point(1, 20)).unwrap().is_signaled());
    assert!(!e.resolve(point(3, 8)).unwrap().is_signaled());
}

#[test]
fn duplicate_backward_and_zero_timeline_points_cannot_erase_pending_dependencies() {
    let mut e = engine(&[1]);
    let (a, pa) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 8, true)], &pa);
    e.signal(true, &[point(1, 4), point(1, 8), point(1, 0)])
        .unwrap();
    assert_eq!(e.query(&[1], true), Ok(vec![8]));
    assert_eq!(e.query(&[1], false), Ok(vec![0]));
    assert!(!e.resolve(point(1, 3)).unwrap().is_signaled());
    e.owner_complete_after_verified_completion(&a).unwrap();
    assert_eq!(e.query(&[1], false), Ok(vec![8]));
    // Binary signal explicitly replaces public state, while old snapshots survive.
    let (b, pb) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 20, true)], &pb);
    let old = e.resolve(point(1, 20)).unwrap();
    e.signal(false, &[point(1, 0)]).unwrap();
    assert_eq!(e.query(&[1], true), Ok(vec![0]));
    assert!(!old.is_signaled());
    e.owner_complete_after_verified_completion(&b).unwrap();
    assert!(old.is_signaled());
}

#[test]
fn every_wait_input_is_validated_and_any_all_indices_are_real() {
    let mut e = engine(&[1, 2, 3]);
    e.signal(false, &[point(2, 0)]).unwrap();
    assert_eq!(
        e.begin_wait(false, &[point(2, 0), point(1, 0)], 0, 0),
        Err(Error::Invalid)
    );
    assert_eq!(
        e.begin_wait(false, &[point(2, 0), point(99, 0)], WAIT_FOR_SUBMIT, 0),
        Err(Error::Handle)
    );
    let any = e
        .begin_wait(false, &[point(1, 0), point(2, 0)], WAIT_FOR_SUBMIT, 1)
        .unwrap();
    assert_eq!(
        e.poll_wait(any, 1),
        Ok(WaitStatus::Ready { first_signaled: 1 })
    );
    let all = e
        .begin_wait(
            false,
            &[point(1, 0), point(2, 0)],
            WAIT_FOR_SUBMIT | WAIT_ALL,
            2,
        )
        .unwrap();
    assert_eq!(e.poll_wait(all, 1), Ok(WaitStatus::Pending));
    e.signal(false, &[point(1, 0)]).unwrap();
    assert_eq!(
        e.poll_wait(all, 2),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    assert_eq!(
        e.begin_wait(false, &[point(1, 1)], WAIT_FOR_SUBMIT, 0),
        Err(Error::Invalid)
    );
    assert_eq!(
        e.begin_wait(false, &[point(1, 0)], WAIT_AVAILABLE, 0),
        Err(Error::Invalid)
    );
    assert_eq!(
        e.begin_wait(true, &[point(1, 0)], 8, 0),
        Err(Error::Invalid)
    );
    assert_eq!(e.begin_wait(true, &[], 0, 0), Err(Error::Invalid));
    assert_eq!(e.signal(false, &[]), Err(Error::Invalid));
    assert_eq!(e.reset(&[]), Err(Error::Invalid));
    assert_eq!(e.query(&[], false), Err(Error::Invalid));
}

#[test]
fn prepared_outputs_reserve_destinations_and_unpublished_cancel_is_atomic() {
    let mut e = engine(&[1, 2]);
    let (_fence, payload) = e.owner_new_fence().unwrap();
    let waiter = e
        .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 2)
        .unwrap();
    let plan = e
        .owner_prepare_outputs(&[output(1, 0, false), output(2, 3, true)], &payload)
        .unwrap();
    assert_eq!(e.reset(&[1]), Err(Error::Busy));
    assert_eq!(e.signal(false, &[point(1, 0)]), Err(Error::Busy));
    assert_eq!(e.destroy(id(2)), Err(Error::Busy));
    assert!(matches!(e.resolve(point(1, 0)), Err(Error::Invalid)));
    e.owner_cancel_unpublished_outputs(plan).unwrap();
    assert_eq!(e.owner_commit_outputs(plan), Err(Error::Stale));
    assert_eq!(e.poll_wait(waiter, 1), Ok(WaitStatus::Pending));
    let before = e.metadata_bytes();
    assert_eq!(
        e.owner_prepare_outputs(&[output(1, 0, false), output(99, 2, true)], &payload),
        Err(Error::Handle)
    );
    assert_eq!(e.metadata_bytes(), before);
    e.signal(false, &[point(1, 0)]).unwrap();
    assert_eq!(
        e.poll_wait(waiter, 1),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
}

#[test]
fn realm_close_unknown_publication_and_quiescence_never_manufacture_completion() {
    let mut e = engine(&[1]);
    let (fence, payload) = e.owner_new_fence().unwrap();
    let waiter = e
        .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 0)
        .unwrap();
    let plan = e
        .owner_prepare_outputs(&[output(1, 0, false)], &payload)
        .unwrap();
    e.owner_quarantine_outputs(plan).unwrap();
    assert!(e.is_lost());
    assert_eq!(e.pending_outputs(), 1);
    assert_eq!(e.owner_cancel_unpublished_outputs(plan), Err(Error::Lost));
    assert_eq!(e.poll_wait(waiter, 0), Err(Error::Lost));
    assert!(!payload.is_signaled());
    assert_eq!(e.hardware_fences(), 1);
    e.owner_release_after_quiescence();
    assert_eq!(e.pending_outputs(), 0);
    assert!(!payload.is_signaled());
    drop(fence);
    assert_eq!(e.hardware_fences(), 1);
    drop(payload);
    assert_eq!(e.hardware_fences(), 0);
}

#[test]
fn private_tickets_and_hardware_completion_authority_cannot_cross_realms() {
    let mut a = engine(&[1]);
    let mut b = engine(&[1]);
    let (fence, payload) = a.owner_new_fence().unwrap();
    let wait = a
        .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 1)
        .unwrap();
    assert_eq!(b.poll_wait(wait, 0), Err(Error::Foreign));
    assert_eq!(
        b.owner_complete_after_verified_completion(&fence),
        Err(Error::Foreign)
    );
    assert_eq!(
        b.owner_prepare_outputs(&[output(1, 0, false)], &payload),
        Err(Error::Foreign)
    );
    let plan = a
        .owner_prepare_outputs(&[output(1, 0, false)], &payload)
        .unwrap();
    assert_eq!(b.owner_commit_outputs(plan), Err(Error::Foreign));
    a.owner_cancel_unpublished_outputs(plan).unwrap();
    a.abandon_wait(wait).unwrap();
    assert_eq!(a.abandon_wait(wait), Err(Error::Stale));
}

#[test]
fn finite_wait_fence_and_metadata_budgets_rollback_without_partial_publication() {
    let mut e = engine(&[1]);
    let baseline = e.metadata_bytes();
    let mut fences = Vec::new();
    for _ in 0..MAX_HARDWARE_FENCES {
        fences.push(e.owner_new_fence().unwrap());
    }
    let before = e.metadata_bytes();
    assert!(matches!(e.owner_new_fence(), Err(Error::Budget)));
    assert_eq!(e.metadata_bytes(), before);
    drop(fences);
    assert_eq!(e.metadata_bytes(), baseline);
    let wait = e
        .begin_wait(
            false,
            &vec![point(1, 0); MAX_WAIT_ENTRIES],
            WAIT_FOR_SUBMIT,
            1,
        )
        .unwrap();
    assert_eq!(
        e.begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 1),
        Err(Error::Budget)
    );
    e.abandon_wait(wait).unwrap();
    let waits: Vec<_> = (0..MAX_WAITS)
        .map(|_| {
            e.begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 1)
                .unwrap()
        })
        .collect();
    assert_eq!(
        e.begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 1),
        Err(Error::Budget)
    );
    for wait in waits {
        e.abandon_wait(wait).unwrap();
    }
    let (_fence, payload) = e.owner_new_fence().unwrap();
    let plans: Vec<_> = (0..lifetime::MAX_JOBS)
        .map(|_| e.owner_prepare_outputs(&[], &payload).unwrap())
        .collect();
    assert_eq!(e.owner_prepare_outputs(&[], &payload), Err(Error::Budget));
    for plan in plans {
        e.owner_cancel_unpublished_outputs(plan).unwrap();
    }
    publish(&mut e, &[output(1, 1, true)], &payload);
    let before = e.metadata_bytes();
    let outputs: Vec<_> = (2..4098).map(|p| output(1, p, true)).collect();
    assert_eq!(
        e.owner_prepare_outputs(&outputs, &payload),
        Err(Error::Budget)
    );
    assert_eq!(e.metadata_bytes(), before);
    assert_eq!(e.pending_outputs(), 0);
    assert_eq!(e.query(&[1], true), Ok(vec![1]));
    e.signal(false, &[point(1, 0)]).unwrap();
}

#[test]
fn completed_timeline_prefixes_do_not_accumulate_unbounded_metadata() {
    let mut e = engine(&[1]);
    e.signal(true, &[point(1, 1)]).unwrap();
    let bounded = e.metadata_bytes();
    for value in 2..10000 {
        e.signal(true, &[point(1, value)]).unwrap();
    }
    assert_eq!(e.metadata_bytes(), bounded);
    e.signal(true, &[point(1, u64::MAX)]).unwrap();
    assert_eq!(e.query(&[1], false), Ok(vec![u64::MAX]));
    assert!(e.resolve(point(1, u64::MAX)).unwrap().is_signaled());
    assert_eq!(e.metadata_bytes(), bounded);
}

#[test]
fn completed_contained_nodes_are_collected_even_with_an_earlier_pending_fence() {
    let mut e = engine(&[1]);
    let (fence, payload) = e.owner_new_fence().unwrap();
    publish(&mut e, &[output(1, 1, true)], &payload);
    e.signal(true, &[point(1, 2)]).unwrap();
    let bounded = e.metadata_bytes();
    for value in 3..10000 {
        e.signal(true, &[point(1, value)]).unwrap();
    }
    assert_eq!(e.metadata_bytes(), bounded);
    assert_eq!(e.query(&[1], false), Ok(vec![0]));
    assert!(!e.resolve(point(1, 5000)).unwrap().is_signaled());
    e.owner_complete_after_verified_completion(&fence).unwrap();
    assert_eq!(e.query(&[1], false), Ok(vec![9999]));
}

#[test]
fn failing_host_batches_and_missing_transfer_sources_do_not_publish_partial_state() {
    let mut e = engine(&[1, 2]);
    let wait = e
        .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, 1)
        .unwrap();
    assert_eq!(
        e.signal(false, &[point(1, 0), point(99, 0)]),
        Err(Error::Handle)
    );
    assert!(matches!(e.resolve(point(1, 0)), Err(Error::Invalid)));
    assert_eq!(e.poll_wait(wait, 0), Ok(WaitStatus::Pending));
    assert_eq!(e.transfer(point(2, 0), point(1, 0)), Err(Error::Invalid));
    e.signal(false, &[point(1, 0)]).unwrap();
    assert_eq!(e.reset(&[1, 99]), Err(Error::Handle));
    assert!(e.resolve(point(1, 0)).unwrap().is_signaled());
    assert_eq!(
        e.poll_wait(wait, 0),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
}

#[test]
fn pending_wait_releases_the_service_lock_so_another_thread_can_signal() {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    let e = Arc::new(Mutex::new(engine(&[1])));
    let other = e.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (signal_tx, signal_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let wait = other
            .lock()
            .unwrap()
            .begin_wait(false, &[point(1, 0)], WAIT_FOR_SUBMIT, i64::MAX)
            .unwrap();
        assert_eq!(
            other.lock().unwrap().poll_wait(wait, 0),
            Ok(WaitStatus::Pending)
        );
        ready_tx.send(()).unwrap();
        signal_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        other.lock().unwrap().poll_wait(wait, 1)
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    e.lock().unwrap().signal(false, &[point(1, 0)]).unwrap();
    signal_tx.send(()).unwrap();
    assert_eq!(
        worker.join().unwrap(),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
}

#[test]
fn host_sync_success_never_retires_the_separate_graphics_job_or_unfreezes_its_vm() {
    let limits = lifetime::Limits {
        vm_start: 1 << 32,
        vm_end: 1 << 39,
        kernel_min_bytes: 32 << 30,
        allocation_budget: 64 << 20,
        max_commands: 64,
        max_attachments: 64,
    };
    let mut c = lifetime::Client::new(limits).unwrap();
    let vm = c
        .owner_publish_vm((1 << 39) - (32 << 30), 1 << 39, ())
        .unwrap();
    let q = c.owner_publish_queue(vm, 1, 1 << 32, ()).unwrap();
    let sync = c.owner_publish_sync(()).unwrap();
    let mut e = Engine::new().unwrap();
    e.owner_insert(sync, false).unwrap();
    let request = wire::Request::Submit {
        queue: q.raw(),
        in_sync_count: 0,
        syncs: vec![],
        commands: vec![1, 0, 0, 0, 255, 255, 255, 255],
    };
    let job = c.prepare_submit(&request, vec![]).unwrap();
    c.owner_mark_submitted(job).unwrap();
    e.signal(false, &[point(sync.raw(), 0)]).unwrap();
    let wait = e
        .begin_wait(false, &[point(sync.raw(), 0)], WAIT_ALL, 0)
        .unwrap();
    assert_eq!(
        e.poll_wait(wait, 0),
        Ok(WaitStatus::Ready { first_signaled: 0 })
    );
    assert_eq!(c.active_jobs(), 1);
    assert_eq!(c.prepare_bind(vm, &[]), Err(lifetime::Error::Busy));
    c.owner_quarantine_job(job, true).unwrap();
    e.disconnect();
    e.owner_release_after_quiescence();
    assert_eq!(c.active_jobs(), 1);
    assert_eq!(c.job_state(job), Ok(lifetime::JobState::Faulted));
    assert_eq!(
        c.owner_retire_success(job),
        Err(lifetime::Error::WrongState)
    );
    drop(c.owner_release_after_quiescence());
}
