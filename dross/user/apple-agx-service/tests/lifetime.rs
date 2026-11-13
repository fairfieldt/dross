use apple_agx_service::{
    lifetime::*,
    wire::{Bind, GRANULE, Point, Request, SubmitSync},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
#[derive(Debug)]
struct Lease {
    label: &'static str,
    alive: Arc<AtomicUsize>,
}
impl Lease {
    fn new(label: &'static str, alive: &Arc<AtomicUsize>) -> Self {
        alive.fetch_add(1, Ordering::SeqCst);
        Self {
            label,
            alive: alive.clone(),
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::SeqCst);
    }
}
fn limits() -> Limits {
    Limits {
        vm_start: 1 << 32,
        vm_end: 1 << 39,
        kernel_min_bytes: 32 << 30,
        allocation_budget: 512 << 20,
        max_commands: 64,
        max_attachments: 64,
    }
}
fn command() -> Vec<u8> {
    vec![1, 0, 0, 0, 255, 255, 255, 255]
}
fn mapped(alive: &Arc<AtomicUsize>) -> (Client<Lease>, Id, Id, Id) {
    let mut c = Client::new(limits()).unwrap();
    let vm = c
        .owner_publish_vm((1 << 39) - (32 << 30), 1 << 39, Lease::new("vm", alive))
        .unwrap();
    let bo = c
        .owner_publish_bo(GRANULE * 2, 2, Some(vm), Lease::new("bo", alive))
        .unwrap();
    let q = c
        .owner_publish_queue(vm, 1, 1 << 32, Lease::new("queue", alive))
        .unwrap();
    let t = c
        .prepare_bind(
            vm,
            &[Bind {
                flags: 6,
                bo: bo.raw(),
                offset: 0,
                bytes: GRANULE * 2,
                address: 1 << 33,
            }],
        )
        .unwrap();
    c.owner_commit_mutation(t).unwrap();
    (c, vm, bo, q)
}
fn submit(q: Id, syncs: Vec<SubmitSync>) -> Request {
    Request::Submit {
        queue: q.raw(),
        in_sync_count: syncs.len() as u32,
        syncs,
        commands: command(),
    }
}
#[test]
fn bounded_take_keeps_unselected_accounting_and_exact_rollback_cannot_take_an_open_bo() {
    let alive = Arc::new(AtomicUsize::new(0));
    let mut client = Client::new(limits()).unwrap();
    let mut ids = Vec::new();
    for label in ["first", "second", "third"] {
        ids.push(
            client
                .owner_publish_bo(GRANULE, 0, None, Lease::new(label, &alive))
                .unwrap(),
        );
    }
    assert!(client.owner_take_closed_unreferenced_bo(ids[0]).is_none());
    for &id in &ids {
        client.close_bo(id).unwrap();
    }
    assert!(
        client
            .owner_take_closed_unreferenced_bos_up_to(0)
            .is_empty()
    );
    let selected = client.owner_take_closed_unreferenced_bos_up_to(1);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].label, "first");
    assert_eq!(client.allocation_bytes(), 2 * GRANULE);
    assert!(client.owner_resource(ids[1]).is_ok());
    let exact = client.owner_take_closed_unreferenced_bo(ids[2]).unwrap();
    assert_eq!(exact.label, "third");
    assert_eq!(client.allocation_bytes(), GRANULE);
    assert!(client.owner_resource(ids[1]).is_ok());
    assert!(client.owner_take_closed_unreferenced_bo(ids[2]).is_none());
    assert_eq!(alive.load(Ordering::SeqCst), 3);
    drop(selected);
    drop(exact);
    assert_eq!(alive.load(Ordering::SeqCst), 1);
    drop(client.owner_take_closed_unreferenced_bos());
    assert_eq!(client.allocation_bytes(), 0);
    assert_eq!(alive.load(Ordering::SeqCst), 0);
}
#[test]
fn active_and_unknown_work_freezes_every_vm_mapping_and_retains_bo_on_close() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, vm, bo, q) = mapped(&alive);
    let req = submit(q, vec![]);
    let job = c.prepare_submit(&req, vec![]).unwrap();
    assert_eq!(c.job_bo_count(job), Ok(1));
    assert_eq!(c.prepare_bind(vm, &[]), Err(Error::Busy));
    assert_eq!(c.prepare_vm_destroy(vm), Err(Error::Busy));
    c.owner_mark_submitted(job).unwrap();
    c.close_bo(bo).unwrap();
    assert_eq!(c.bo_size(bo), Err(Error::Handle));
    assert!(c.owner_take_closed_unreferenced_bos().is_empty());
    assert_eq!(c.prepare_queue_destroy(q), Err(Error::Busy));
    c.owner_quarantine_job(job, false).unwrap();
    assert_eq!(c.job_state(job), Ok(JobState::Unknown));
    assert_eq!(c.owner_retire_success(job), Err(Error::WrongState));
    assert_eq!(c.prepare_bind(vm, &[]), Err(Error::Lost));
    assert_eq!(alive.load(Ordering::SeqCst), 3);
    let retired = c.owner_release_after_quiescence();
    assert_eq!(c.active_jobs(), 0);
    assert_eq!(c.allocation_bytes(), 0);
    assert_eq!(alive.load(Ordering::SeqCst), 3);
    drop(retired);
    assert_eq!(alive.load(Ordering::SeqCst), 0);
}
#[test]
fn binding_reservation_blocks_new_work_and_invalid_batches_are_atomic() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, vm, bo, q) = mapped(&alive);
    let before = c.bindings(vm).unwrap().to_vec();
    let invalid = [
        Bind {
            flags: 1,
            bo: 0,
            offset: 0,
            bytes: GRANULE,
            address: 1 << 33,
        },
        Bind {
            flags: 6,
            bo: bo.raw(),
            offset: 0,
            bytes: GRANULE,
            address: ((1 << 39) - (32 << 30)),
        },
    ];
    assert_eq!(c.prepare_bind(vm, &invalid), Err(Error::Invalid));
    assert_eq!(c.bindings(vm).unwrap(), before);
    let ticket = c
        .prepare_bind(
            vm,
            &[Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                bytes: GRANULE,
                address: 1 << 33,
            }],
        )
        .unwrap();
    assert!(matches!(
        c.owner_mutation_view(ticket).unwrap(),
        MutationView::Bind { .. }
    ));
    assert_eq!(
        c.prepare_submit(&submit(q, vec![]), vec![]),
        Err(Error::Busy)
    );
    assert_eq!(c.bindings(vm).unwrap(), before);
    c.owner_cancel_unpublished_mutation(ticket).unwrap();
    assert_eq!(c.bindings(vm).unwrap(), before);
    assert!(matches!(c.owner_mutation_view(ticket), Err(Error::Stale)));
}
#[test]
fn concurrent_vm_binding_reservations_cannot_overbook_total_mapping_slots() {
    let alive = Arc::new(AtomicUsize::new(0));
    let mut c = Client::new(limits()).unwrap();
    let a = c
        .owner_publish_vm((1 << 39) - (32 << 30), 1 << 39, Lease::new("a", &alive))
        .unwrap();
    let b = c
        .owner_publish_vm((1 << 39) - (32 << 30), 1 << 39, Lease::new("b", &alive))
        .unwrap();
    let bo = c
        .owner_publish_bo(GRANULE, 0, None, Lease::new("bo", &alive))
        .unwrap();
    let binds: Vec<_> = (0..4096)
        .map(|i| Bind {
            flags: 6,
            bo: bo.raw(),
            offset: 0,
            bytes: GRANULE,
            address: (1 << 33) + i * GRANULE,
        })
        .collect();
    let reserve = c.prepare_bind(a, &binds).unwrap();
    assert_eq!(c.prepare_bind(b, &binds[..1]), Err(Error::Budget));
    c.owner_commit_mutation(reserve).unwrap();
    let unbind = c
        .prepare_bind(
            a,
            &[Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                address: 1 << 33,
                bytes: 4096 * GRANULE,
            }],
        )
        .unwrap();
    // A pending shrink cannot fund another VM before real backend commit.
    assert_eq!(c.prepare_bind(b, &binds[..1]), Err(Error::Budget));
    c.owner_commit_mutation(unbind).unwrap();
    let reserve = c.prepare_bind(b, &binds).unwrap();
    c.owner_commit_mutation(reserve).unwrap();
    assert_eq!(
        c.bindings(a).unwrap().len() + c.bindings(b).unwrap().len(),
        4096
    );
}
#[test]
fn verified_completion_only_then_backend_unbind_permits_reclamation() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, vm, bo, q) = mapped(&alive);
    let job = c.prepare_submit(&submit(q, vec![]), vec![]).unwrap();
    c.owner_mark_submitted(job).unwrap();
    c.owner_retire_success(job).unwrap();
    assert_eq!(c.active_jobs(), 0);
    c.close_bo(bo).unwrap();
    assert!(c.owner_take_closed_unreferenced_bos().is_empty());
    assert_eq!(
        c.prepare_submit(&submit(q, vec![]), vec![]),
        Err(Error::Busy)
    );
    let unbind = c
        .prepare_bind(
            vm,
            &[Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                bytes: GRANULE * 2,
                address: 1 << 33,
            }],
        )
        .unwrap();
    c.owner_commit_mutation(unbind).unwrap();
    let bos = c.owner_take_closed_unreferenced_bos();
    assert_eq!(bos.len(), 1);
    assert_eq!(bos[0].label, "bo");
    assert_eq!(c.allocation_bytes(), 0);
    drop(bos);
    let destroy = c.prepare_queue_destroy(q).unwrap();
    drop(c.owner_commit_mutation(destroy).unwrap());
    let destroy = c.prepare_vm_destroy(vm).unwrap();
    drop(c.owner_commit_mutation(destroy).unwrap());
    assert_eq!(alive.load(Ordering::SeqCst), 0);
}
#[test]
fn per_client_names_and_owner_tickets_cannot_cross_realms_or_reuse_names() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut a, avm, abo, aq) = mapped(&alive);
    let (mut b, bvm, _bbo, bq) = mapped(&alive);
    // Numeric collisions resolve only the receiving client's own records.
    assert_eq!(avm.raw(), bvm.raw());
    assert_eq!(a.owner_resource(avm).unwrap().label, "vm");
    let bt = b.prepare_bind(bvm, &[]).unwrap();
    assert!(matches!(a.owner_mutation_view(bt), Err(Error::Foreign)));
    b.owner_cancel_unpublished_mutation(bt).unwrap();
    let bj = b.prepare_submit(&submit(bq, vec![]), vec![]).unwrap();
    assert_eq!(a.owner_mark_submitted(bj), Err(Error::Foreign));
    b.owner_reject_unpublished_submit(bj).unwrap();
    a.close_bo(abo).unwrap();
    let next = a
        .owner_publish_bo(GRANULE, 0, None, Lease::new("new", &alive))
        .unwrap();
    assert_ne!(next.raw(), abo.raw());
    assert_eq!(a.bo_size(abo), Err(Error::Handle));
    assert_eq!(
        a.prepare_bind(
            avm,
            &[Bind {
                flags: 6,
                bo: aq.raw(),
                offset: 0,
                bytes: GRANULE,
                address: 1 << 33
            }]
        ),
        Err(Error::Handle)
    );
}

#[test]
fn owner_queue_and_vm_read_views_follow_typed_client_metadata() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut a, avm, abo, aq) = mapped(&alive);
    let (b, bvm, _, bq) = mapped(&alive);
    assert_eq!(a.queue_vm(aq), Ok(avm));
    assert_eq!(b.queue_vm(bq), Ok(bvm));
    assert_eq!(a.queue_vm(abo), Err(Error::Handle));
    let views: Vec<_> = a.owner_vm_bindings().collect();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].0, avm);
    assert_eq!(views[0].1[0].bo, abo);
    let ticket = a.prepare_queue_destroy(aq).unwrap();
    drop(a.owner_commit_mutation(ticket).unwrap());
    assert_eq!(a.queue_vm(aq), Err(Error::Handle));
}
#[test]
fn sync_payload_replacement_and_host_signal_do_not_retire_hardware_work() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, vm, _bo, q) = mapped(&alive);
    let sync = c.owner_publish_sync(Lease::new("sync", &alive)).unwrap();
    let p = Point {
        handle: sync.raw(),
        value: 2,
    };
    let snapshot = c
        .owner_capture_sync_payload(p, Lease::new("payload2", &alive))
        .unwrap();
    let transfer = c
        .owner_capture_transfer(
            p,
            Point {
                handle: sync.raw(),
                value: 3,
            },
            Lease::new("transfer-snapshot", &alive),
        )
        .unwrap();
    let job = c
        .prepare_submit(
            &submit(
                q,
                vec![SubmitSync {
                    timeline: true,
                    point: p,
                }],
            ),
            vec![snapshot],
        )
        .unwrap();
    c.owner_mark_submitted(job).unwrap();
    c.owner_note_sync_replaced(sync).unwrap();
    assert_eq!(c.active_jobs(), 1);
    assert_eq!(c.prepare_bind(vm, &[]), Err(Error::Busy));
    c.close_sync(sync).unwrap();
    assert_eq!(transfer.payload().label, "transfer-snapshot");
    assert_eq!(transfer.revision, 0);
    assert_eq!(c.owner_retire_success(job), Ok(()));
    drop(transfer);
    assert_eq!(
        c.owner_capture_sync_payload(p, Lease::new("unused", &alive))
            .err(),
        Some(Error::Handle)
    );
}
#[test]
fn owner_budget_is_distinct_from_transport_and_publication_failure_returns_lease() {
    let alive = Arc::new(AtomicUsize::new(0));
    let mut c = Client::new(limits()).unwrap();
    let large = c
        .owner_publish_bo(256 << 20, 0, None, Lease::new("256MiB composed BO", &alive))
        .unwrap();
    assert_eq!(c.bo_size(large), Ok(256 << 20));
    let mut small = limits();
    small.allocation_budget = GRANULE;
    let mut c = Client::new(small).unwrap();
    let failure = c
        .owner_publish_bo(2 * GRANULE, 0, None, Lease::new("rollback me", &alive))
        .unwrap_err();
    assert_eq!(failure.error, Error::Budget);
    assert_eq!(failure.resource.label, "rollback me");
    assert_eq!(c.allocation_bytes(), 0);
    drop(failure);
}
#[test]
fn fault_disconnect_and_unknown_mapping_publication_keep_custody_until_owner_quiescence() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, vm, _bo, q) = mapped(&alive);
    let ticket = c.prepare_bind(vm, &[]).unwrap();
    c.owner_quarantine_mutation(ticket).unwrap();
    assert_eq!(
        c.prepare_submit(&submit(q, vec![]), vec![]),
        Err(Error::Lost)
    );
    assert!(c.owner_take_closed_unreferenced_bos().is_empty());
    let held = c.owner_release_after_quiescence();
    drop(held);
    assert_eq!(alive.load(Ordering::SeqCst), 0);
    let (mut c, _vm, _bo, q) = mapped(&alive);
    let job = c.prepare_submit(&submit(q, vec![]), vec![]).unwrap();
    c.owner_mark_submitted(job).unwrap();
    c.owner_quarantine_job(job, true).unwrap();
    assert_eq!(c.job_state(job), Ok(JobState::Faulted));
    assert_eq!(c.owner_reject_unpublished_submit(job), Err(Error::Lost));
    c.disconnect();
    assert_eq!(c.active_jobs(), 1);
    drop(c.owner_release_after_quiescence());
    assert_eq!(alive.load(Ordering::SeqCst), 0);
}
#[test]
fn queue_and_timestamp_teardown_tickets_exclude_new_submissions() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, _vm, bo, q) = mapped(&alive);
    let object = c
        .owner_publish_timestamp(bo, 0, GRANULE, Lease::new("timestamp", &alive))
        .unwrap();
    let ticket = c.prepare_object_unbind(object).unwrap();
    assert_eq!(
        c.prepare_submit(&submit(q, vec![]), vec![]),
        Err(Error::Busy)
    );
    c.owner_cancel_unpublished_mutation(ticket).unwrap();
    let ticket = c.prepare_queue_destroy(q).unwrap();
    assert_eq!(
        c.prepare_submit(&submit(q, vec![]), vec![]),
        Err(Error::Busy)
    );
    c.owner_cancel_unpublished_mutation(ticket).unwrap();
}
#[test]
fn foreign_sync_payloads_cannot_enter_another_client_job() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut a, _avm, _abo, aq) = mapped(&alive);
    let (mut b, _bvm, _bbo, _bq) = mapped(&alive);
    let sa = a.owner_publish_sync(Lease::new("a sync", &alive)).unwrap();
    let sb = b.owner_publish_sync(Lease::new("b sync", &alive)).unwrap();
    assert_eq!(sa.raw(), sb.raw());
    let point = Point {
        handle: sa.raw(),
        value: 9,
    };
    let foreign = b
        .owner_capture_sync_payload(point, Lease::new("b payload", &alive))
        .unwrap();
    assert_eq!(
        a.prepare_submit(
            &submit(
                aq,
                vec![SubmitSync {
                    timeline: true,
                    point
                }]
            ),
            vec![foreign]
        ),
        Err(Error::Foreign)
    );
    assert_eq!(a.active_jobs(), 0);
}
#[test]
fn prepared_command_snapshot_is_immutable_and_unpublished_rollback_unblocks_vm() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, vm, _bo, q) = mapped(&alive);
    let mut request = submit(q, vec![]);
    let job = c.prepare_submit(&request, vec![]).unwrap();
    if let Request::Submit { commands, .. } = &mut request {
        commands[0] = 99;
    }
    assert_eq!(c.job_commands(job).unwrap(), command());
    assert!(c.pending_bytes() > command().len());
    c.owner_reject_unpublished_submit(job).unwrap();
    assert_eq!(c.pending_bytes(), 0);
    assert_eq!(c.active_jobs(), 0);
    let t = c.prepare_bind(vm, &[]).unwrap();
    c.owner_cancel_unpublished_mutation(t).unwrap();
}
#[test]
fn retained_snapshot_budget_is_bounded_and_rejection_does_not_publish_work() {
    let alive = Arc::new(AtomicUsize::new(0));
    let (mut c, _vm, _bo, q) = mapped(&alive);
    let mut commands = Vec::new();
    for _ in 0..16 {
        commands.extend_from_slice(&[1, 0, 0xdc, 0xff, 255, 255, 255, 255]);
        commands.resize(commands.len() + 65500, 0);
    }
    let request = Request::Submit {
        queue: q.raw(),
        in_sync_count: 0,
        syncs: vec![],
        commands,
    };
    let mut jobs = Vec::new();
    loop {
        match c.prepare_submit(&request, vec![]) {
            Ok(job) => jobs.push(job),
            Err(Error::Budget) => break,
            other => panic!("unexpected preparation {other:?}"),
        }
    }
    assert!(!jobs.is_empty() && jobs.len() < MAX_JOBS);
    assert!(c.pending_bytes() <= MAX_PENDING_BYTES);
    let count = c.active_jobs();
    assert_eq!(c.prepare_submit(&request, vec![]), Err(Error::Budget));
    assert_eq!(c.active_jobs(), count);
    for job in jobs {
        c.owner_reject_unpublished_submit(job).unwrap();
    }
    assert_eq!(c.pending_bytes(), 0);
    assert_eq!(c.active_jobs(), 0);
}
