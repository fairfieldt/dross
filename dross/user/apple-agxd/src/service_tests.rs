// SPDX-License-Identifier: GPL-2.0-or-later
//! Explicit CPU test backend. No implementation here is a native GPU backend.
use super::*;
use apple_agx_service::wire::Point;
use core::sync::atomic::AtomicBool;

struct Pin {
    pinned: AtomicBool,
    aliases: AtomicUsize,
    byte: u8,
}
struct Resource {
    realm: RealmId,
    kind: ObjectKind,
    serial: u64,
    bytes: u64,
    pin: Arc<Pin>,
}
struct Memory {
    handle: Handle,
    pin: Arc<Pin>,
}
impl MemoryLease for Memory {
    fn handle(&self) -> Handle {
        self.handle
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        self.pin.aliases.fetch_sub(1, Ordering::AcqRel);
    }
}
enum Action {
    Bind(Id, Vec<Mapping>),
    DestroyVm(Id),
    DestroyQueue,
    UnbindObject,
}
struct Mutation {
    realm: RealmId,
    action: Action,
    live: Arc<AtomicBool>,
}
struct Submission {
    realm: RealmId,
    serial: u64,
    live: Arc<AtomicBool>,
    published: bool,
}
struct Proof {
    realm: RealmId,
    serial: u64,
}
struct TestBackend {
    ready: bool,
    quiescent: bool,
    next: u64,
    next_memory: u32,
    pins: Vec<Arc<Pin>>,
    mutations: Vec<Arc<AtomicBool>>,
    submissions: Vec<Arc<AtomicBool>>,
    log: Vec<&'static str>,
    actual: Vec<(RealmId, Id, Vec<Mapping>)>,
    mapping_counts: Vec<usize>,
    create_decision: Option<Decision>,
    mutation_decision: Option<Decision>,
    submit_decision: Option<Decision>,
    create_prepare_error: Option<Errno>,
    mutation_prepare_error: Option<Errno>,
    submit_prepare_error: Option<Errno>,
    fail_release_resource: bool,
    fail_retire: bool,
    complete: bool,
    fault: bool,
    observed_fence: Option<Snapshot>,
    mutation_progress: MutationProgress,
    // Deterministic virtual duration of one independently bounded callback.
    // Zero for ordinary fixtures; no sleeps or native hardware timing claim.
    callback_ns: u64,
    elapsed_ns: u64,
}
impl TestBackend {
    fn new() -> Self {
        Self {
            ready: true,
            quiescent: false,
            next: 0,
            next_memory: 20000,
            pins: Vec::new(),
            mutations: Vec::new(),
            submissions: Vec::new(),
            log: Vec::new(),
            actual: Vec::new(),
            mapping_counts: Vec::new(),
            create_decision: None,
            mutation_decision: None,
            submit_decision: None,
            create_prepare_error: None,
            mutation_prepare_error: None,
            submit_prepare_error: None,
            fail_release_resource: false,
            fail_retire: false,
            complete: false,
            fault: false,
            observed_fence: None,
            mutation_progress: MutationProgress::Complete,
            callback_ns: 0,
            elapsed_ns: 0,
        }
    }
    fn resource(&mut self, realm: RealmId, kind: ObjectKind, bytes: u64) -> Resource {
        self.next += 1;
        let pin = Arc::new(Pin {
            pinned: AtomicBool::new(true),
            aliases: AtomicUsize::new(0),
            byte: 0x7b,
        });
        self.pins.push(pin.clone());
        Resource {
            realm,
            kind,
            serial: self.next,
            bytes,
            pin,
        }
    }
    fn all_unpinned(&self) -> bool {
        self.pins.iter().all(|p| !p.pinned.load(Ordering::Acquire))
    }
    fn charge_callback(&mut self) {
        self.elapsed_ns += self.callback_ns;
    }
}
impl Backend for TestBackend {
    type Resource = Resource;
    type Mutation = Mutation;
    type Submission = Submission;
    type CompletionProof = Proof;
    type BoMemory = Memory;
    fn contract(&mut self) -> Result<Contract, Errno> {
        if !self.ready {
            return Err(-95);
        }
        Ok(Contract {
            hello: Hello {
                uapi_sha256: wire::MESA_UAPI_SHA256,
                features: wire::REQUIRED_MESA_FEATURES,
                major: 1,
                minor: 2,
                patch: 3,
                name: "asahi".into(),
                date: "cpu fixture".into(),
                description: "explicit test backend".into(),
                compatible: "test,cpu-only".into(),
            },
            limits: lifetime::Limits {
                vm_start: 1 << 32,
                vm_end: 1 << 39,
                kernel_min_bytes: 32 << 30,
                allocation_budget: 1 << 30,
                max_commands: 64,
                max_attachments: 64,
            },
        })
    }
    fn parameters(&mut self, bytes: u32) -> Result<(u32, Vec<u8>), Errno> {
        Ok((8, alloc::vec![0x61; bytes.min(8) as usize]))
    }
    fn capability(&mut self, capability: u64) -> Result<u64, Errno> {
        if matches!(capability, 0x13 | 0x14) {
            Ok(1)
        } else {
            Err(-95)
        }
    }
    fn gpu_time(&mut self) -> Result<u64, Errno> {
        Ok(0xabcdef1234)
    }
    fn prepare_create(
        &mut self,
        realm: RealmId,
        create: Create<'_, Resource>,
    ) -> Result<Resource, PrepareFailure<Resource>> {
        self.log.push("prepare-create");
        let (kind, bytes) = match create {
            Create::Vm { .. } => (ObjectKind::Vm, 0),
            Create::Bo { bytes, vm, .. } | Create::BoImport { bytes, vm, .. } => {
                if let Some((_, resource)) = vm {
                    assert_eq!(resource.realm, realm);
                    assert_eq!(resource.kind, ObjectKind::Vm);
                }
                (ObjectKind::Bo, bytes)
            }
            Create::Queue { resource, .. } => {
                assert_eq!(resource.kind, ObjectKind::Vm);
                assert_eq!(resource.realm, realm);
                (ObjectKind::Queue, 0)
            }
            Create::Timestamp { resource, .. } => {
                assert_eq!(resource.kind, ObjectKind::Bo);
                assert_eq!(resource.realm, realm);
                (ObjectKind::Timestamp, 0)
            }
        };
        let resource = self.resource(realm, kind, bytes);
        if let Some(errno) = self.create_prepare_error.take() {
            return Err(PrepareFailure {
                errno,
                retained: Some(resource),
            });
        }
        Ok(resource)
    }
    fn commit_create(
        &mut self,
        realm: RealmId,
        _: Id,
        kind: ObjectKind,
        resource: &Resource,
    ) -> Decision {
        assert_eq!(resource.realm, realm);
        assert_eq!(resource.kind, kind);
        self.log.push("commit-create");
        self.create_decision.take().unwrap_or(Decision::Committed)
    }
    fn release_unpublished_resource(
        &mut self,
        realm: RealmId,
        resource: &Resource,
    ) -> Result<(), Errno> {
        assert_eq!(resource.realm, realm);
        self.log.push("release-unpublished-resource");
        if self.fail_release_resource {
            return Err(-5);
        }
        assert!(resource.pin.pinned.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn release_quiescent_resource(
        &mut self,
        realm: RealmId,
        resource: &Resource,
    ) -> Result<(), Errno> {
        assert_eq!(resource.realm, realm);
        self.log.push("release-quiescent-resource");
        self.charge_callback();
        if self.fail_release_resource {
            return Err(-5);
        }
        assert!(resource.pin.pinned.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn bo_memory(&mut self, realm: RealmId, resource: &Resource) -> Result<Memory, Errno> {
        assert_eq!(resource.realm, realm);
        assert_eq!(resource.kind, ObjectKind::Bo);
        assert!(resource.pin.pinned.load(Ordering::Acquire));
        self.log.push("bo-memory");
        self.next_memory += 1;
        resource.pin.aliases.fetch_add(1, Ordering::AcqRel);
        Ok(Memory {
            handle: Handle(self.next_memory),
            pin: resource.pin.clone(),
        })
    }
    fn prepare_mutation(
        &mut self,
        resources: Resources<'_, Resource>,
        mutation: MutationView<'_>,
    ) -> Result<Mutation, PrepareFailure<Mutation>> {
        self.log.push("prepare-mutation");
        self.charge_callback();
        let action = match mutation {
            MutationView::Bind { vm, bindings } => {
                resources.vm(vm).unwrap();
                for binding in bindings {
                    resources.retained(binding.bo).unwrap();
                }
                Action::Bind(vm, bindings.to_vec())
            }
            MutationView::DestroyVm { vm } => {
                resources.vm(vm).unwrap();
                Action::DestroyVm(vm)
            }
            MutationView::DestroyQueue { queue } => {
                resources.queue(queue).unwrap();
                Action::DestroyQueue
            }
            MutationView::UnbindObject { object } => {
                resources.timestamp(object).unwrap();
                Action::UnbindObject
            }
        };
        let live = Arc::new(AtomicBool::new(true));
        self.mutations.push(live.clone());
        let mutation = Mutation {
            realm: resources.realm(),
            action,
            live,
        };
        if let Some(errno) = self.mutation_prepare_error.take() {
            return Err(PrepareFailure {
                errno,
                retained: Some(mutation),
            });
        }
        Ok(mutation)
    }
    fn commit_mutation(&mut self, realm: RealmId, mutation: &mut Mutation) -> Decision {
        assert_eq!(realm, mutation.realm);
        self.log.push("commit-mutation");
        self.charge_callback();
        let decision = self.mutation_decision.take().unwrap_or(Decision::Committed);
        if !matches!(decision, Decision::RejectedUnpublished(_)) {
            match &mutation.action {
                Action::Bind(vm, bindings) => {
                    self.actual.retain(|(r, id, _)| *r != realm || id != vm);
                    self.actual.push((realm, *vm, bindings.clone()));
                }
                Action::DestroyVm(vm) => self.actual.retain(|(r, id, _)| *r != realm || id != vm),
                _ => {}
            }
        }
        decision
    }
    fn finish_committed_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Mutation,
    ) -> MutationProgress {
        assert_eq!(realm, mutation.realm);
        self.log.push("finish-mutation");
        self.charge_callback();
        if self.mutation_progress == MutationProgress::Complete {
            assert!(mutation.live.swap(false, Ordering::AcqRel));
        }
        self.mutation_progress
    }
    fn release_unpublished_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Mutation,
    ) -> Result<(), Errno> {
        assert_eq!(realm, mutation.realm);
        self.log.push("release-unpublished-mutation");
        self.charge_callback();
        assert!(mutation.live.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn release_quiescent_mutation(
        &mut self,
        realm: RealmId,
        mutation: &mut Mutation,
    ) -> Result<(), Errno> {
        assert!(self.quiescent);
        assert_eq!(realm, mutation.realm);
        self.log.push("release-quiescent-mutation");
        assert!(mutation.live.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn prepare_submission(
        &mut self,
        resources: Resources<'_, Resource>,
        request: &Request,
        _: &[Snapshot],
    ) -> Result<Submission, PrepareFailure<Submission>> {
        assert_eq!(
            resources.client.active_jobs(),
            1 + self
                .submissions
                .iter()
                .filter(|s| s.load(Ordering::Acquire))
                .count()
        );
        let Request::Submit { queue, .. } = request else {
            panic!("not submit");
        };
        let (queue, vm) = resources.queue(Id::from_raw(*queue)).unwrap();
        assert_eq!(queue.realm, resources.realm());
        resources.vm(vm).unwrap();
        self.mapping_counts
            .push(resources.bindings(vm).unwrap().len());
        self.log.push("prepare-submission");
        self.next += 1;
        let live = Arc::new(AtomicBool::new(true));
        self.submissions.push(live.clone());
        let submission = Submission {
            realm: resources.realm(),
            serial: self.next,
            live,
            published: false,
        };
        if let Some(errno) = self.submit_prepare_error.take() {
            return Err(PrepareFailure {
                errno,
                retained: Some(submission),
            });
        }
        Ok(submission)
    }
    fn publish_submission(&mut self, realm: RealmId, submission: &mut Submission) -> Decision {
        assert_eq!(realm, submission.realm);
        self.log.push("publish-submission");
        let decision = self.submit_decision.take().unwrap_or(Decision::Committed);
        if !matches!(decision, Decision::RejectedUnpublished(_)) {
            submission.published = true;
        }
        decision
    }
    fn release_unpublished_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> Result<(), Errno> {
        assert_eq!(realm, submission.realm);
        assert!(!submission.published);
        self.log.push("release-unpublished-submission");
        assert!(submission.live.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn poll_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> Completion<Proof> {
        assert_eq!(realm, submission.realm);
        assert!(submission.published);
        self.log.push("poll-submission");
        if self.fault {
            Completion::Fault(-5)
        } else if self.complete {
            Completion::Verified(Proof {
                realm,
                serial: submission.serial,
            })
        } else {
            Completion::Pending
        }
    }
    fn retire_completed_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
        proof: Proof,
    ) -> Result<(), Errno> {
        assert_eq!(realm, submission.realm);
        assert_eq!(proof.realm, realm);
        assert_eq!(proof.serial, submission.serial);
        if let Some(fence) = &self.observed_fence {
            assert!(
                !fence.is_signaled(),
                "backend proof must precede fence signal"
            );
        }
        self.log.push("retire-completed");
        if self.fail_retire {
            return Err(-5);
        }
        assert!(submission.live.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn release_quiescent_submission(
        &mut self,
        realm: RealmId,
        submission: &mut Submission,
    ) -> Result<(), Errno> {
        assert!(self.quiescent);
        assert_eq!(realm, submission.realm);
        self.log.push("release-quiescent-submission");
        assert!(submission.live.swap(false, Ordering::AcqRel));
        Ok(())
    }
    fn verify_connection_quiescence(&mut self, realm: RealmId) -> Result<(), Errno> {
        self.log.push("verify-quiescence");
        if !self.quiescent {
            return Err(-16);
        }
        self.actual.retain(|(r, _, _)| *r != realm);
        Ok(())
    }
}

fn enqueue(c: &mut Connection<TestBackend>, id: u64, request: Request, now: u64) -> ReplyToken {
    c.enqueue(
        Call::direct(RequestPacket {
            request_id: id,
            request,
        }),
        now,
    )
    .ok()
    .unwrap()
}
fn answer(
    c: &mut Connection<TestBackend>,
    b: &mut TestBackend,
    id: u64,
    request: Request,
    now: u64,
) -> Answer<Memory> {
    enqueue(c, id, request, now);
    c.poll(b, now);
    let a = c.take_answer().expect("expected immediate answer");
    assert_eq!(a.packet.request_id, id);
    c.finish_reply(a.token, true).unwrap();
    a
}
fn request(
    c: &mut Connection<TestBackend>,
    b: &mut TestBackend,
    id: u64,
    request: Request,
    now: u64,
) -> Reply {
    answer(c, b, id, request, now).packet.result.unwrap()
}
fn setup() -> (
    Connection<TestBackend>,
    TestBackend,
    Arc<Admission>,
    u32,
    u32,
    u32,
) {
    let mut b = TestBackend::new();
    let admission = Admission::new();
    let mut c = Connection::new(&mut b, admission.clone()).ok().unwrap();
    let Reply::VmCreated(vm) = request(
        &mut c,
        &mut b,
        1,
        Request::VmCreate {
            kernel_start: (1 << 39) - (32 << 30),
            kernel_end: 1 << 39,
        },
        0,
    ) else {
        panic!()
    };
    let Reply::BoCreated { bo, .. } = request(
        &mut c,
        &mut b,
        2,
        Request::BoCreate {
            size: wire::GRANULE,
            flags: 0,
            vm: 0,
        },
        0,
    ) else {
        panic!()
    };
    let Reply::QueueCreated(queue) = request(
        &mut c,
        &mut b,
        3,
        Request::QueueCreate {
            vm,
            priority: 1,
            usc_base: 1 << 32,
        },
        0,
    ) else {
        panic!()
    };
    assert_eq!(
        request(
            &mut c,
            &mut b,
            4,
            Request::VmBind {
                vm,
                binds: alloc::vec![Bind {
                    flags: 6,
                    bo,
                    offset: 0,
                    bytes: wire::GRANULE,
                    address: 1 << 33
                }]
            },
            0
        ),
        Reply::Empty
    );
    (c, b, admission, vm, bo, queue)
}
fn sync(c: &mut Connection<TestBackend>, b: &mut TestBackend, id: u64) -> u32 {
    let Reply::SyncCreated(sync) = request(c, b, id, Request::SyncCreate { signaled: false }, 0)
    else {
        panic!()
    };
    sync
}
fn submit(queue: u32, output: u32) -> Request {
    Request::Submit {
        queue,
        in_sync_count: 0,
        syncs: alloc::vec![wire::SubmitSync {
            timeline: true,
            point: Point {
                handle: output,
                value: 1
            }
        }],
        commands: alloc::vec![1, 0, 0, 0, 255, 255, 255, 255],
    }
}

fn fifo_submit(queue: u32, input: Option<u32>, output: u32) -> Request {
    let mut syncs = Vec::new();
    if let Some(input) = input {
        syncs.push(wire::SubmitSync {
            timeline: true,
            point: Point {
                handle: input,
                value: 1,
            },
        });
    }
    syncs.push(wire::SubmitSync {
        timeline: true,
        point: Point {
            handle: output,
            value: 1,
        },
    });
    Request::Submit {
        queue,
        in_sync_count: u32::from(input.is_some()),
        syncs,
        // A compute command waiting on the preceding compute submission.
        commands: alloc::vec![1, 0, 0, 0, 255, 255, 0, 0],
    }
}

fn take_result(c: &mut Connection<TestBackend>) -> (u64, Result<Reply, Errno>) {
    let answer = c.take_answer().expect("expected reply");
    c.finish_reply(answer.token, true).unwrap();
    (answer.packet.request_id, answer.packet.result)
}

#[test]
fn reply_error_observation_preserves_real_status_and_unpublished_rollback() {
    let (mut c, mut b, pool, _, _, _) = setup();
    let before = c.client.allocation_bytes();
    let bo = || Request::BoCreate {
        size: wire::GRANULE,
        flags: 0,
        vm: 0,
    };
    for id in 20..23 {
        b.create_prepare_error = Some(NO_MEMORY);
        assert_eq!(
            answer(&mut c, &mut b, id, bo(), 0).packet.result,
            Err(NO_MEMORY)
        );
        assert_eq!(c.reply_errors.last, Some((Op::BoCreate, NO_MEMORY)));
        assert_eq!(c.reply_errors.reports, 1);
        assert_eq!(c.client.allocation_bytes(), before);
        assert!(!b.pins.last().unwrap().pinned.load(Ordering::Acquire));
        assert!(!c.is_lost());
    }
    b.create_prepare_error = Some(INVALID);
    assert_eq!(
        answer(&mut c, &mut b, 23, bo(), 0).packet.result,
        Err(INVALID)
    );
    assert_eq!(c.reply_errors.last, Some((Op::BoCreate, INVALID)));
    assert_eq!(c.reply_errors.reports, 2);
    assert_eq!(
        answer(&mut c, &mut b, 24, Request::GetCap { capability: 1 }, 0)
            .packet
            .result,
        Err(-95)
    );
    assert_eq!(c.reply_errors.last, Some((Op::GetCap, -95)));
    assert_eq!(c.reply_errors.reports, 3);
    assert_eq!(
        request(&mut c, &mut b, 25, Request::GetTime, 0),
        Reply::Time(0xabcdef1234)
    );
    assert_eq!(c.reply_errors.last, Some((Op::GetCap, -95)));
    assert_eq!(c.reply_errors.reports, 3);

    // Observe the actual normalized outgoing status, not an invalid backend
    // status or any client-controlled request field.
    b.create_prepare_error = Some(7);
    assert_eq!(answer(&mut c, &mut b, 26, bo(), 0).packet.result, Err(-5));
    assert_eq!(c.reply_errors.last, Some((Op::BoCreate, -5)));
    assert_eq!(c.reply_errors.reports, 4);
    assert_eq!(c.client.allocation_bytes(), before);
    assert!(!c.is_lost());

    let mut other = Connection::new(&mut b, pool).ok().unwrap();
    assert_eq!(
        answer(&mut other, &mut b, 1, Request::GetCap { capability: 1 }, 0)
            .packet
            .result,
        Err(-95)
    );
    assert_eq!(other.reply_errors.last, Some((Op::GetCap, -95)));
    assert_eq!(other.reply_errors.reports, 1);
    assert_eq!(c.reply_errors.reports, 4);
}

#[test]
fn reply_error_observation_has_a_fixed_per_realm_report_bound() {
    let mut errors = ReplyErrors::default();
    for index in 0..u32::from(MAX_ERROR_REPORTS) * 4 {
        let op = if index % 2 == 0 {
            Op::BoCreate
        } else {
            Op::QueueCreate
        };
        let errno = -(index as i32 + 1);
        assert_eq!(
            errors.observe(op, errno),
            index < u32::from(MAX_ERROR_REPORTS)
        );
        assert!(!errors.observe(op, errno));
        assert_eq!(errors.last, Some((op, errno)));
        assert_eq!(
            errors.reports,
            (index + 1).min(u32::from(MAX_ERROR_REPORTS)) as u8
        );
    }
    assert_eq!(errors.reports, MAX_ERROR_REPORTS);
    assert!(ReplyErrors::default().observe(Op::BoCreate, NO_MEMORY));
}

#[test]
fn same_queue_fifo_waits_for_older_input_after_swap_remove_but_other_work_progresses() {
    let (mut c, mut b, pool, vm, _, queue) = setup();
    let Reply::QueueCreated(other) = request(
        &mut c,
        &mut b,
        5,
        Request::QueueCreate {
            vm,
            priority: 1,
            usc_base: 1 << 32,
        },
        0,
    ) else {
        panic!()
    };
    let input = sync(&mut c, &mut b, 6);
    let old_out = sync(&mut c, &mut b, 7);
    let young_out = sync(&mut c, &mut b, 8);
    let other_out = sync(&mut c, &mut b, 9);
    request(&mut c, &mut b, 88, submit(queue, input), 0);
    enqueue(&mut c, 91, submit(other, other_out), 0);
    let older = enqueue(&mut c, 90, fifo_submit(queue, Some(input), old_out), 0);
    let younger = enqueue(&mut c, 10, fifo_submit(queue, None, young_out), 0);
    assert!(
        older.sequence < younger.sequence,
        "request IDs are unordered"
    );
    enqueue(&mut c, 92, Request::GetTime, 0);
    c.poll(&mut b, 0);
    assert_eq!(take_result(&mut c), (92, Ok(Reply::Time(0xabcdef1234))));
    assert_eq!(take_result(&mut c), (91, Ok(Reply::Empty)));
    assert!(c.take_answer().is_none());
    assert_eq!(
        b.log.iter().filter(|&&s| s == "publish-submission").count(),
        2,
        "the unrelated queue publishes while this queue waits"
    );

    let mut other_backend = TestBackend::new();
    let mut other_realm = Connection::new(&mut other_backend, pool).ok().unwrap();
    assert_eq!(
        request(&mut other_realm, &mut other_backend, 1, Request::GetTime, 1),
        Reply::Time(0xabcdef1234)
    );
    b.complete = true;
    // The first completed job swaps the youngest into index zero, ahead of
    // its prepared predecessor. Publication must still use accepted order.
    assert_eq!(c.jobs.last().unwrap().data.id(), 10);
    c.poll(&mut b, 1);
    assert_eq!(take_result(&mut c), (90, Ok(Reply::Empty)));
    assert_eq!(take_result(&mut c), (10, Ok(Reply::Empty)));
    assert!(c.take_answer().is_none());
    assert_eq!(c.active_jobs(), 0);
}

#[test]
fn same_queue_fifo_keeps_original_sequence_across_pending_busy_retry() {
    let (mut c, mut b, _, _, _, queue) = setup();
    let old_out = sync(&mut c, &mut b, 5);
    let young_out = sync(&mut c, &mut b, 6);
    b.submit_prepare_error = Some(-16);
    let older = enqueue(&mut c, 90, fifo_submit(queue, None, old_out), 0);
    let younger = enqueue(&mut c, 10, fifo_submit(queue, None, young_out), 0);
    c.poll(&mut b, 0);
    assert!(c.take_answer().is_none());
    assert_eq!(c.pending.len(), 1);
    assert_eq!(c.pending[0].token, older);
    assert_eq!(c.jobs.len(), 1);
    assert_eq!(c.jobs[0].data.id(), 10);
    assert!(older.sequence < younger.sequence);
    assert!(
        !c.jobs[0].published,
        "an older accepted pending call gates publication"
    );
    b.complete = true;
    c.poll(&mut b, 1);
    assert_eq!(take_result(&mut c), (90, Ok(Reply::Empty)));
    c.poll(&mut b, 2);
    assert_eq!(take_result(&mut c), (10, Ok(Reply::Empty)));
    assert_eq!(c.active_jobs(), 0);
    assert_eq!(c.pending_calls(), 0);
}

#[test]
fn same_queue_fifo_releases_a_timed_out_unpublished_predecessor() {
    let (mut c, mut b, _, _, _, queue) = setup();
    let input = sync(&mut c, &mut b, 5);
    let old_out = sync(&mut c, &mut b, 6);
    let young_out = sync(&mut c, &mut b, 7);
    request(&mut c, &mut b, 88, submit(queue, input), 0);
    enqueue(&mut c, 90, fifo_submit(queue, Some(input), old_out), 0);
    c.poll(&mut b, 0);
    enqueue(
        &mut c,
        10,
        fifo_submit(queue, None, young_out),
        DRAIN_NS / 2,
    );
    c.poll(&mut b, DRAIN_NS / 2);
    assert!(c.take_answer().is_none());
    c.poll(&mut b, DRAIN_NS);
    assert_eq!(take_result(&mut c), (90, Err(TIMED_OUT)));
    assert_eq!(take_result(&mut c), (10, Ok(Reply::Empty)));
    assert!(c.take_answer().is_none());
    assert_eq!(c.active_jobs(), 2);
    assert_eq!(c.sync.pending_outputs(), 0);
    assert!(matches!(
        c.sync.resolve(Point {
            handle: old_out,
            value: 1,
        }),
        Err(sync::Error::Invalid)
    ));
    assert_eq!(
        b.log.iter().filter(|&&s| s == "publish-submission").count(),
        2,
        "only the earlier input producer and younger command reach the backend"
    );
    b.complete = true;
    c.poll(&mut b, DRAIN_NS + 1);
    assert_eq!(c.active_jobs(), 0);
}

#[test]
fn same_queue_fifo_releases_a_rejected_unpublished_predecessor() {
    for during_prepare in [false, true] {
        let (mut c, mut b, _, _, _, queue) = setup();
        let old_out = sync(&mut c, &mut b, 5);
        let young_out = sync(&mut c, &mut b, 6);
        if during_prepare {
            b.submit_prepare_error = Some(INVALID);
        } else {
            b.submit_decision = Some(Decision::RejectedUnpublished(INVALID));
        }
        enqueue(&mut c, 90, fifo_submit(queue, None, old_out), 0);
        enqueue(&mut c, 10, fifo_submit(queue, None, young_out), 0);
        c.poll(&mut b, 0);
        assert_eq!(take_result(&mut c), (90, Err(INVALID)));
        assert_eq!(take_result(&mut c), (10, Ok(Reply::Empty)));
        assert!(c.take_answer().is_none());
        assert!(!c.is_lost());
        assert_eq!(c.active_jobs(), 1);
        assert_eq!(c.pending_calls(), 0);
        assert!(matches!(
            c.sync.resolve(Point {
                handle: old_out,
                value: 1,
            }),
            Err(sync::Error::Invalid)
        ));
        b.complete = true;
        c.poll(&mut b, 1);
        assert_eq!(c.active_jobs(), 0);
    }
}

#[test]
fn admission_and_identity_require_backend_contract_and_cpu_sync_can_progress_unordered() {
    let mut b = TestBackend::new();
    b.ready = false;
    let admission = Admission::new();
    assert!(matches!(
        Connection::new(&mut b, admission.clone()),
        Err(-95)
    ));
    assert_eq!(admission.clients(), 0);
    b.ready = true;
    let mut c = Connection::new(&mut b, admission.clone()).ok().unwrap();
    let Reply::Hello(hello) = request(&mut c, &mut b, 1, Request::Hello, 0) else {
        panic!()
    };
    assert_eq!(hello.compatible, "test,cpu-only");
    assert_eq!(
        request(&mut c, &mut b, 2, Request::GetTime, 0),
        Reply::Time(0xabcdef1234)
    );
    assert_eq!(
        request(&mut c, &mut b, 3, Request::GetParams { size: 4 }, 0),
        Reply::Params {
            reported_size: 8,
            bytes: alloc::vec![0x61; 4]
        }
    );
    let s = sync(&mut c, &mut b, 4);
    enqueue(
        &mut c,
        90,
        Request::SyncWait {
            timeline: false,
            points: alloc::vec![Point {
                handle: s,
                value: 0
            }],
            flags: sync::WAIT_FOR_SUBMIT,
            absolute_timeout_ns: 100,
        },
        0,
    );
    c.poll(&mut b, 0);
    assert!(c.take_answer().is_none());
    assert_eq!(
        request(
            &mut c,
            &mut b,
            5,
            Request::SyncSignal {
                timeline: false,
                points: alloc::vec![Point {
                    handle: s,
                    value: 0
                }]
            },
            1
        ),
        Reply::Empty
    );
    c.poll(&mut b, 1);
    let a = c.take_answer().unwrap();
    assert_eq!(a.packet.request_id, 90);
    assert_eq!(a.packet.result, Ok(Reply::Wait { first_signaled: 0 }));
    c.finish_reply(a.token, true).unwrap();
    assert!(b.log.is_empty(), "CPU sync is not a hardware success stub");
}

#[test]
fn create_rejection_rolls_back_but_unknown_creation_waits_for_verified_quiescence() {
    for unknown in [false, true] {
        let mut b = TestBackend::new();
        let pool = Admission::new();
        let mut c = Connection::new(&mut b, pool.clone()).ok().unwrap();
        b.create_decision = Some(if unknown {
            Decision::Unknown(-5)
        } else {
            Decision::RejectedUnpublished(-12)
        });
        let a = answer(
            &mut c,
            &mut b,
            1,
            Request::BoCreate {
                size: wire::GRANULE,
                flags: 0,
                vm: 0,
            },
            0,
        );
        assert_eq!(a.packet.result, Err(if unknown { LOST } else { -12 }));
        if unknown {
            assert!(c.is_lost());
            assert!(!b.all_unpinned());
            assert_eq!(c.owner_release_after_quiescence(&mut b), Err(-16));
            assert_eq!(pool.clients(), 1);
            b.quiescent = true;
            c.owner_release_after_quiescence(&mut b).unwrap();
            assert!(b.all_unpinned());
            assert_eq!(pool.clients(), 0);
        } else {
            assert!(!c.is_lost());
            assert!(b.all_unpinned());
            assert_eq!(c.client.allocation_bytes(), 0);
        }
    }
}

#[test]
fn mutation_rejection_preserves_metadata_and_unknown_retains_plan() {
    let (mut c, mut b, _, vm, _, _) = setup();
    let before = c.client.bindings(Id::from_raw(vm)).unwrap().to_vec();
    let unbind = || Request::VmBind {
        vm,
        binds: alloc::vec![Bind {
            flags: 1,
            bo: 0,
            offset: 0,
            bytes: wire::GRANULE,
            address: 1 << 33
        }],
    };
    b.mutation_decision = Some(Decision::RejectedUnpublished(-12));
    assert_eq!(
        answer(&mut c, &mut b, 10, unbind(), 0).packet.result,
        Err(-12)
    );
    assert_eq!(c.client.bindings(Id::from_raw(vm)).unwrap(), before);
    assert!(!c.is_lost());
    b.mutation_decision = Some(Decision::Unknown(-5));
    assert_eq!(
        answer(&mut c, &mut b, 11, unbind(), 0).packet.result,
        Err(LOST)
    );
    assert!(c.is_lost());
    assert_eq!(c.mutations.len(), 1);
    assert_eq!(c.client.bindings(Id::from_raw(vm)).unwrap(), before);
    assert!(b.mutations.last().unwrap().load(Ordering::Acquire));
    b.quiescent = true;
    c.owner_release_after_quiescence(&mut b).unwrap();
    assert!(b.all_unpinned());
    assert!(b.mutations.iter().all(|m| !m.load(Ordering::Acquire)));
}

#[test]
fn submit_commit_needs_genuine_completion_before_fence_and_job_retirement() {
    let (mut c, mut b, _, _, _, queue) = setup();
    let out = sync(&mut c, &mut b, 5);
    assert_eq!(
        request(&mut c, &mut b, 6, submit(queue, out), 0),
        Reply::Empty
    );
    let snapshot = c
        .sync
        .resolve(Point {
            handle: out,
            value: 1,
        })
        .unwrap();
    assert!(!snapshot.is_signaled());
    assert_eq!(c.active_jobs(), 1);
    assert!(b.submissions.last().unwrap().load(Ordering::Acquire));
    b.observed_fence = Some(snapshot.clone());
    b.complete = true;
    c.poll(&mut b, 1);
    assert!(snapshot.is_signaled());
    assert_eq!(c.active_jobs(), 0);
    assert_eq!(c.retained_rpc_bytes(), 0);
    assert!(
        !b.all_unpinned(),
        "open BO/VM/queue backing outlives completion"
    );
}

#[test]
fn rejected_submission_cancels_only_unpublished_state_and_unknown_keeps_custody() {
    for unknown in [false, true] {
        let (mut c, mut b, _, _, _, queue) = setup();
        let out = sync(&mut c, &mut b, 5);
        b.submit_decision = Some(if unknown {
            Decision::Unknown(-5)
        } else {
            Decision::RejectedUnpublished(-22)
        });
        let a = answer(&mut c, &mut b, 6, submit(queue, out), 0);
        assert_eq!(a.packet.result, Err(if unknown { LOST } else { -22 }));
        assert_eq!(c.active_jobs(), usize::from(unknown));
        assert_eq!(c.sync.pending_outputs(), usize::from(unknown));
        assert_eq!(
            b.submissions.last().unwrap().load(Ordering::Acquire),
            unknown
        );
        if unknown {
            assert!(c.is_lost());
            assert!(c.retained_rpc_bytes() != 0);
        } else {
            assert!(!c.is_lost());
            assert_eq!(c.retained_rpc_bytes(), 0);
            assert!(matches!(
                c.sync.resolve(Point {
                    handle: out,
                    value: 1
                }),
                Err(sync::Error::Invalid)
            ));
        }
    }
}

#[test]
fn fault_or_retirement_failure_does_not_signal_and_reset_does_not_fake_completion() {
    for failed_retirement in [false, true] {
        let (mut c, mut b, pool, _, _, queue) = setup();
        let out = sync(&mut c, &mut b, 5);
        request(&mut c, &mut b, 6, submit(queue, out), 0);
        let snapshot = c
            .sync
            .resolve(Point {
                handle: out,
                value: 1,
            })
            .unwrap();
        b.complete = failed_retirement;
        b.fail_retire = failed_retirement;
        b.fault = !failed_retirement;
        c.poll(&mut b, 1);
        assert!(c.is_lost());
        assert!(!snapshot.is_signaled());
        assert_eq!(c.active_jobs(), 1);
        assert_eq!(c.owner_release_after_quiescence(&mut b), Err(-16));
        assert_eq!(pool.clients(), 1);
        b.quiescent = true;
        c.owner_release_after_quiescence(&mut b).unwrap();
        assert!(b.all_unpinned());
        assert_eq!(pool.clients(), 0);
        assert_eq!(pool.bytes(), 0);
        assert!(!snapshot.is_signaled());
    }
}

#[test]
fn vm_mutation_drains_existing_job_and_gates_new_submits_in_arrival_order() {
    let (mut c, mut b, _, vm, _, queue) = setup();
    let out = sync(&mut c, &mut b, 5);
    request(&mut c, &mut b, 6, submit(queue, out), 0);
    enqueue(
        &mut c,
        90,
        Request::VmBind {
            vm,
            binds: alloc::vec![Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                bytes: wire::GRANULE,
                address: 1 << 33
            }],
        },
        1,
    );
    c.poll(&mut b, 1);
    assert!(c.take_answer().is_none());
    enqueue(
        &mut c,
        3,
        Request::Submit {
            queue,
            in_sync_count: 0,
            syncs: Vec::new(),
            commands: alloc::vec![1, 0, 0, 0, 255, 255, 255, 255],
        },
        2,
    );
    c.poll(&mut b, 2);
    assert!(c.take_answer().is_none());
    assert_eq!(b.mapping_counts, alloc::vec![1]);
    b.complete = true;
    c.poll(&mut b, 3);
    let a = c.take_answer().unwrap();
    assert_eq!(a.packet.request_id, 90);
    assert_eq!(a.packet.result, Ok(Reply::Empty));
    c.finish_reply(a.token, true).unwrap();
    let a = c.take_answer().unwrap();
    assert_eq!(a.packet.request_id, 3);
    assert_eq!(a.packet.result, Ok(Reply::Empty));
    c.finish_reply(a.token, true).unwrap();
    assert_eq!(b.mapping_counts, alloc::vec![1, 0]);
}

#[test]
fn expired_mutation_stays_unpublished_even_if_old_job_finishes_on_late_poll() {
    let (mut c, mut b, _, vm, _, queue) = setup();
    let out = sync(&mut c, &mut b, 5);
    request(&mut c, &mut b, 6, submit(queue, out), 0);
    let commits = b.log.iter().filter(|e| **e == "commit-mutation").count();
    enqueue(
        &mut c,
        7,
        Request::VmBind {
            vm,
            binds: Vec::new(),
        },
        1,
    );
    c.poll(&mut b, 1);
    b.complete = true;
    c.poll(&mut b, DRAIN_NS + 2);
    let a = c.take_answer().unwrap();
    assert_eq!(a.packet.result, Err(TIMED_OUT));
    assert_eq!(c.active_jobs(), 0);
    assert_eq!(
        b.log.iter().filter(|e| **e == "commit-mutation").count(),
        commits
    );
    assert!(!c.is_lost());
}

#[test]
fn bo_close_defers_real_unbind_and_ordinary_reply_lease_survives_hardware_unpin() {
    let (mut c, mut b, _, vm, bo, queue) = setup();
    let mapped = answer(&mut c, &mut b, 5, Request::BoMap { bo }, 0)
        .memory
        .unwrap();
    let handle = mapped.memory.handle();
    let pin = mapped.memory.pin.clone();
    let out = sync(&mut c, &mut b, 6);
    request(&mut c, &mut b, 7, submit(queue, out), 0);
    assert_eq!(
        request(&mut c, &mut b, 8, Request::BoClose { bo }, 1),
        Reply::Empty
    );
    assert_eq!(
        c.client.bo_size(Id::from_raw(bo)),
        Err(lifetime::Error::Handle)
    );
    assert!(pin.pinned.load(Ordering::Acquire));
    assert_eq!(c.client.bindings(Id::from_raw(vm)).unwrap().len(), 1);
    b.complete = true;
    c.poll(&mut b, 2);
    assert!(!pin.pinned.load(Ordering::Acquire));
    assert!(c.client.bindings(Id::from_raw(vm)).unwrap().is_empty());
    assert!(c.closed.is_empty());
    assert_eq!(mapped.memory.handle(), handle);
    assert_eq!(mapped.memory.pin.byte, 0x7b);
    assert_eq!(pin.aliases.load(Ordering::Acquire), 1);
    drop(mapped);
    assert_eq!(pin.aliases.load(Ordering::Acquire), 0);
    assert_eq!(
        request(
            &mut c,
            &mut b,
            9,
            Request::Submit {
                queue,
                in_sync_count: 0,
                syncs: Vec::new(),
                commands: alloc::vec![1, 0, 0, 0, 255, 255, 255, 255]
            },
            3
        ),
        Reply::Empty
    );
}

#[test]
fn cross_client_names_and_reply_tokens_resolve_only_in_their_own_realm() {
    let (mut a, mut b, pool, _, bo, _) = setup();
    let mut other = Connection::new(&mut b, pool).ok().unwrap();
    assert_ne!(a.realm(), other.realm());
    assert_eq!(
        answer(&mut other, &mut b, 1, Request::BoMap { bo }, 0)
            .packet
            .result,
        Err(-2)
    );
    let token = enqueue(&mut a, 2, Request::GetTime, 0);
    assert_eq!(other.finish_reply(token, true), Err(INVALID));
    a.poll(&mut b, 0);
    let a_reply = a.take_answer().unwrap();
    assert_eq!(a_reply.packet.request_id, 2);
    assert!(
        a.enqueue(
            Call::direct(RequestPacket {
                request_id: 2,
                request: Request::GetTime
            }),
            0
        )
        .is_err()
    );
    a.finish_reply(a_reply.token, false).unwrap();
    assert!(a.is_lost());
    assert!(!b.all_unpinned());
}

#[test]
fn close_cleanup_round_robin_cannot_be_starved_by_timestamp_retained_bos() {
    let (mut c, mut b, _, vm, first, _) = setup();
    // First remove the setup BO's mapping so it can be one of the retained set.
    request(
        &mut c,
        &mut b,
        5,
        Request::VmBind {
            vm,
            binds: alloc::vec![Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                bytes: wire::GRANULE,
                address: 1 << 33
            }],
        },
        0,
    );
    let mut id = 100;
    for index in 0..MAX_CALLS {
        let bo = if index == 0 {
            first
        } else {
            id += 1;
            let Reply::BoCreated { bo, .. } = request(
                &mut c,
                &mut b,
                id,
                Request::BoCreate {
                    size: wire::GRANULE,
                    flags: 0,
                    vm: 0,
                },
                0,
            ) else {
                panic!()
            };
            bo
        };
        id += 1;
        request(
            &mut c,
            &mut b,
            id,
            Request::ObjectBind {
                bo,
                offset: 0,
                bytes: 8,
            },
            0,
        );
        id += 1;
        request(&mut c, &mut b, id, Request::BoClose { bo }, 0);
    }
    id += 1;
    let Reply::BoCreated { bo, .. } = request(
        &mut c,
        &mut b,
        id,
        Request::BoCreate {
            size: wire::GRANULE,
            flags: 0,
            vm: 0,
        },
        0,
    ) else {
        panic!()
    };
    id += 1;
    request(
        &mut c,
        &mut b,
        id,
        Request::VmBind {
            vm,
            binds: alloc::vec![Bind {
                flags: 6,
                bo,
                offset: 0,
                bytes: wire::GRANULE,
                address: 1 << 33
            }],
        },
        0,
    );
    id += 1;
    request(&mut c, &mut b, id, Request::BoClose { bo }, 0);
    for now in 1..4 {
        c.poll(&mut b, now);
    }
    assert!(c.client.bindings(Id::from_raw(vm)).unwrap().is_empty());
    assert_eq!(c.closed.len(), MAX_CALLS);
}

#[test]
fn unpublished_preparation_failure_returns_partial_backing_to_real_rollback_hook() {
    let (mut c, mut b, _, vm, _, queue) = setup();
    b.create_prepare_error = Some(-12);
    assert_eq!(
        answer(
            &mut c,
            &mut b,
            5,
            Request::BoCreate {
                size: wire::GRANULE,
                flags: 0,
                vm: 0
            },
            0
        )
        .packet
        .result,
        Err(-12)
    );
    assert!(!b.pins.last().unwrap().pinned.load(Ordering::Acquire));
    b.mutation_prepare_error = Some(-12);
    assert_eq!(
        answer(
            &mut c,
            &mut b,
            6,
            Request::VmBind {
                vm,
                binds: Vec::new()
            },
            0
        )
        .packet
        .result,
        Err(-12)
    );
    assert!(!b.mutations.last().unwrap().load(Ordering::Acquire));
    let out = sync(&mut c, &mut b, 7);
    b.submit_prepare_error = Some(-12);
    assert_eq!(
        answer(&mut c, &mut b, 8, submit(queue, out), 0)
            .packet
            .result,
        Err(-12)
    );
    assert_eq!(c.active_jobs(), 0);
    assert_eq!(c.sync.pending_outputs(), 0);
    assert!(!b.submissions.last().unwrap().load(Ordering::Acquire));
}

#[test]
fn permits_active_calls_and_rpc_capacity_are_bounded_and_unknown_drop_is_not_reclaim() {
    let mut b = TestBackend::new();
    let pool = Admission::new();
    let mut connections: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| Connection::new(&mut b, pool.clone()).ok().unwrap())
        .collect();
    assert!(matches!(
        Connection::new(&mut b, pool.clone()),
        Err(NO_MEMORY)
    ));
    assert_eq!(pool.clients(), MAX_CONNECTIONS);
    for id in 1..=MAX_CALLS as u64 {
        enqueue(&mut connections[0], id, Request::GetTime, 0);
    }
    assert!(
        connections[0]
            .enqueue(
                Call::direct(RequestPacket {
                    request_id: 999,
                    request: Request::GetTime
                }),
                0
            )
            .is_err()
    );
    assert!(pool.bytes() <= MAX_GLOBAL_RPC_BYTES);
    let before = pool.bytes();
    drop(connections.remove(0));
    assert_eq!(pool.clients(), MAX_CONNECTIONS);
    assert_eq!(pool.bytes(), before);
    assert!(
        matches!(Connection::new(&mut b, pool.clone()), Err(NO_MEMORY)),
        "dropping a realm is not hardware quiescence"
    );
    b.quiescent = true;
    for connection in &mut connections {
        connection.owner_release_after_quiescence(&mut b).unwrap();
    }
    assert_eq!(
        pool.clients(),
        1,
        "intentionally dropped unknown realm remains charged"
    );
}

#[test]
fn dependency_wait_accepts_host_signals_without_fake_retirement_and_expires_unpublished() {
    let (mut c, mut b, _, _, _, queue) = setup();
    let input = sync(&mut c, &mut b, 5);
    let output = sync(&mut c, &mut b, 6);
    request(&mut c, &mut b, 7, submit(queue, input), 0);
    let old = c
        .sync
        .resolve(Point {
            handle: input,
            value: 1,
        })
        .unwrap();
    enqueue(
        &mut c,
        90,
        Request::Submit {
            queue,
            in_sync_count: 1,
            syncs: alloc::vec![
                wire::SubmitSync {
                    timeline: true,
                    point: Point {
                        handle: input,
                        value: 1
                    }
                },
                wire::SubmitSync {
                    timeline: true,
                    point: Point {
                        handle: output,
                        value: 1
                    }
                }
            ],
            commands: alloc::vec![1, 0, 0, 0, 255, 255, 255, 255],
        },
        1,
    );
    c.poll(&mut b, 1);
    assert!(c.take_answer().is_none());
    assert_eq!(c.active_jobs(), 2);
    assert_eq!(
        b.log
            .iter()
            .filter(|event| **event == "publish-submission")
            .count(),
        1
    );
    request(
        &mut c,
        &mut b,
        8,
        Request::SyncSignal {
            timeline: false,
            points: alloc::vec![Point {
                handle: input,
                value: 0
            }],
        },
        2,
    );
    assert!(!old.is_signaled());
    assert_eq!(c.active_jobs(), 2);
    b.complete = true;
    c.poll(&mut b, DRAIN_NS + 2);
    let a = c.take_answer().unwrap();
    assert_eq!(a.packet.request_id, 90);
    assert_eq!(a.packet.result, Err(TIMED_OUT));
    assert_eq!(c.active_jobs(), 0);
    assert!(old.is_signaled());
    assert_eq!(c.sync.pending_outputs(), 0);
    assert_eq!(
        b.log
            .iter()
            .filter(|event| **event == "publish-submission")
            .count(),
        1
    );
    assert!(matches!(
        c.sync.resolve(Point {
            handle: output,
            value: 1
        }),
        Err(sync::Error::Invalid)
    ));
}

#[test]
fn backend_busy_is_retried_unpublished_and_never_reported_as_routine_busy() {
    let (mut c, mut b, _, _, _, queue) = setup();
    let out = sync(&mut c, &mut b, 5);
    b.submit_decision = Some(Decision::RejectedUnpublished(-16));
    enqueue(&mut c, 6, submit(queue, out), 0);
    c.poll(&mut b, 0);
    assert!(c.take_answer().is_none());
    assert_eq!(c.active_jobs(), 0);
    assert_eq!(c.sync.pending_outputs(), 0);
    assert_eq!(c.pending_calls(), 1);
    c.poll(&mut b, 1);
    let a = c.take_answer().unwrap();
    assert_eq!(a.packet.result, Ok(Reply::Empty));
    assert_eq!(c.active_jobs(), 1);
    assert_eq!(
        b.log
            .iter()
            .filter(|event| **event == "publish-submission")
            .count(),
        2
    );
}

#[test]
fn failed_closed_bo_retirement_retains_every_removed_core_resource() {
    let (mut c, mut b, _, _, bo, _) = setup();
    let Reply::BoCreated { bo: other, .. } = request(
        &mut c,
        &mut b,
        5,
        Request::BoCreate {
            size: wire::GRANULE,
            flags: 0,
            vm: 0,
        },
        0,
    ) else {
        panic!()
    };
    enqueue(&mut c, 6, Request::BoClose { bo }, 0);
    enqueue(&mut c, 7, Request::BoClose { bo: other }, 0);
    b.fail_release_resource = true;
    c.poll(&mut b, 0);
    assert!(c.is_lost());
    let still_in_core = [bo, other]
        .iter()
        .filter(|&&id| c.resource(Id::from_raw(id)).is_ok())
        .count();
    assert_eq!(
        c.retained_resources.len() + still_in_core,
        2,
        "every BO must survive either in the bounded core selection or retained after release failure"
    );
    assert!(
        c.retained_resources
            .iter()
            .all(|r| r.pin.pinned.load(Ordering::Acquire))
    );
    b.fail_release_resource = false;
    b.quiescent = true;
    c.owner_release_after_quiescence(&mut b).unwrap();
    assert!(b.all_unpinned());
}

#[test]
fn byte_admission_counts_real_owned_capacity_and_is_shared_across_realms() {
    let mut b = TestBackend::new();
    let pool = Admission::new();
    let mut connections: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| Connection::new(&mut b, pool.clone()).ok().unwrap())
        .collect();
    let mut commands = Vec::new();
    let target = wire::MAX_BODY_BYTES - 16;
    while commands.len() < target {
        let payload = (target - commands.len() - 8).min(u16::MAX as usize);
        commands.extend_from_slice(&1u16.to_le_bytes());
        commands.extend_from_slice(&(payload as u16).to_le_bytes());
        commands.extend_from_slice(&[0xff; 4]);
        commands.resize(commands.len() + payload, 0);
    }
    for connection in &mut connections {
        for id in 1..=MAX_CALLS as u64 {
            let call = Call::direct(RequestPacket {
                request_id: id,
                request: Request::Submit {
                    queue: 1,
                    in_sync_count: 0,
                    syncs: Vec::new(),
                    commands: commands.clone(),
                },
            });
            if connection.enqueue(call, 0).is_err() {
                break;
            }
        }
        assert!(connection.retained_rpc_bytes() <= MAX_RPC_BYTES);
    }
    assert!(
        pool.bytes() <= MAX_GLOBAL_RPC_BYTES
            && pool.bytes() > MAX_GLOBAL_RPC_BYTES - 5 * wire::MAX_BODY_BYTES
    );
    assert!(b.log.is_empty(), "admission never prepares hardware");
    b.quiescent = true;
    for connection in &mut connections {
        connection.owner_release_after_quiescence(&mut b).unwrap();
    }
    assert_eq!(pool.clients(), 0);
    assert_eq!(pool.bytes(), 0);
    let mut connection = Connection::new(&mut b, pool).ok().unwrap();
    let mut spare = Vec::with_capacity(MAX_RPC_BYTES / 4);
    spare.extend_from_slice(&[1, 0, 0, 0, 255, 255, 255, 255]);
    let rejected = connection
        .enqueue(
            Call::direct(RequestPacket {
                request_id: 1,
                request: Request::Submit {
                    queue: 1,
                    in_sync_count: 0,
                    syncs: Vec::new(),
                    commands: spare,
                },
            }),
            0,
        )
        .err()
        .unwrap();
    assert_eq!(rejected.errno, NO_MEMORY);
    assert_eq!(connection.retained_rpc_bytes(), 0);
}

#[test]
fn committed_queue_destroy_polls_once_published_gates_vm_and_allows_cpu_sync_and_other_realms() {
    let (mut c, mut b, pool, vm, _, queue) = setup();
    let sync = sync(&mut c, &mut b, 7);
    let owner = c.resource(Id::from_raw(queue)).unwrap();
    let commits = b.log.iter().filter(|&&s| s == "commit-mutation").count();
    b.mutation_progress = MutationProgress::Pending;
    enqueue(&mut c, 90, Request::QueueDestroy { queue }, 0);
    c.poll(&mut b, 0);
    assert!(c.take_answer().is_none());
    assert_eq!(c.mutations.len(), 1);
    assert_eq!(c.client.queue_vm(Id::from_raw(queue)), Ok(Id::from_raw(vm)));
    assert!(owner.pin.pinned.load(Ordering::Acquire));
    assert_eq!(
        request(
            &mut c,
            &mut b,
            2,
            Request::SyncSignal {
                timeline: false,
                points: alloc::vec![Point {
                    handle: sync,
                    value: 0
                }]
            },
            1
        ),
        Reply::Empty
    );
    enqueue(
        &mut c,
        3,
        Request::QueueCreate {
            vm,
            priority: 1,
            usc_base: 1 << 32,
        },
        1,
    );
    let mut other = Connection::new(&mut b, pool).ok().unwrap();
    assert!(matches!(
        request(
            &mut other,
            &mut b,
            1,
            Request::SyncCreate { signaled: true },
            1
        ),
        Reply::SyncCreated(_)
    ));
    for now in 2..9 {
        c.poll(&mut b, now);
    }
    assert!(c.take_answer().is_none());
    assert_eq!(
        b.log.iter().filter(|&&s| s == "commit-mutation").count(),
        commits + 1
    );
    b.mutation_progress = MutationProgress::Complete;
    c.poll(&mut b, 9);
    let mut replies = Vec::new();
    while let Some(answer) = c.take_answer() {
        c.finish_reply(answer.token, true).unwrap();
        replies.push(answer.packet);
    }
    assert_eq!(
        replies.iter().find(|r| r.request_id == 90).unwrap().result,
        Ok(Reply::Empty)
    );
    assert!(matches!(
        replies.iter().find(|r| r.request_id == 3).unwrap().result,
        Ok(Reply::QueueCreated(_))
    ));
    assert!(c.mutations.is_empty());
    assert_eq!(
        c.client.queue_vm(Id::from_raw(queue)),
        Err(lifetime::Error::Handle)
    );
    assert!(!owner.pin.pinned.load(Ordering::Acquire));
    assert_eq!(
        b.log.iter().filter(|&&s| s == "commit-mutation").count(),
        commits + 1
    );
}

#[test]
fn expired_fault_unknown_or_disconnected_committed_mutations_keep_request_ticket_and_resources() {
    for mode in 0..4 {
        let (mut c, mut b, pool, _, _, queue) = setup();
        b.mutation_progress = MutationProgress::Pending;
        enqueue(&mut c, 90, Request::QueueDestroy { queue }, 0);
        c.poll(&mut b, 0);
        let owner = c.resource(Id::from_raw(queue)).unwrap();
        let finishes = b.log.iter().filter(|&&s| s == "finish-mutation").count();
        match mode {
            0 => {
                b.mutation_progress = MutationProgress::Complete;
                c.poll(&mut b, DRAIN_NS);
            }
            1 => {
                b.mutation_progress = MutationProgress::Fault(-5);
                c.poll(&mut b, 1);
            }
            2 => {
                b.mutation_progress = MutationProgress::Unknown(-5);
                c.poll(&mut b, 1);
            }
            _ => {
                c.disconnect(-5);
                c.poll(&mut b, 1);
            }
        }
        let answer = c.take_answer().unwrap();
        assert_eq!(answer.packet.result, Err(LOST));
        c.finish_reply(answer.token, true).unwrap();
        assert!(c.is_lost());
        assert_eq!(c.mutations.len(), 1);
        assert!(c.mutations[0].quarantined);
        assert_eq!(c.mutations[0].call.as_ref().unwrap().data.id(), 90);
        assert!(c.retained_rpc_bytes() > 0);
        assert!(owner.pin.pinned.load(Ordering::Acquire));
        if mode == 0 || mode == 3 {
            assert_eq!(
                b.log.iter().filter(|&&s| s == "finish-mutation").count(),
                finishes
            );
        }
        assert_eq!(c.owner_release_after_quiescence(&mut b), Err(-16));
        assert_eq!(pool.clients(), 1);
        assert!(!b.all_unpinned());
        b.quiescent = true;
        c.owner_release_after_quiescence(&mut b).unwrap();
        assert_eq!(c.retained_rpc_bytes(), 0);
        assert_eq!(pool.clients(), 0);
        assert!(b.all_unpinned());
    }
}

#[test]
fn closed_bo_unbind_keeps_lifetime_mapping_and_pins_until_async_retirement_complete() {
    let (mut c, mut b, _, vm, bo, _) = setup();
    let sync = sync(&mut c, &mut b, 7);
    let owner = c.resource(Id::from_raw(bo)).unwrap();
    let commits = b.log.iter().filter(|&&s| s == "commit-mutation").count();
    b.mutation_progress = MutationProgress::Pending;
    assert_eq!(
        request(&mut c, &mut b, 90, Request::BoClose { bo }, 0),
        Reply::Empty
    );
    assert_eq!(c.mutations.len(), 1);
    assert!(c.mutations[0].call.is_none());
    assert_eq!(c.client.bindings(Id::from_raw(vm)).unwrap().len(), 1);
    assert!(owner.pin.pinned.load(Ordering::Acquire));
    assert_eq!(
        request(
            &mut c,
            &mut b,
            2,
            Request::SyncSignal {
                timeline: false,
                points: alloc::vec![Point {
                    handle: sync,
                    value: 0
                }]
            },
            1
        ),
        Reply::Empty
    );
    c.poll(&mut b, 2);
    assert_eq!(
        b.log.iter().filter(|&&s| s == "commit-mutation").count(),
        commits + 1
    );
    b.mutation_progress = MutationProgress::Complete;
    c.poll(&mut b, 3);
    assert!(c.mutations.is_empty());
    assert!(c.client.bindings(Id::from_raw(vm)).unwrap().is_empty());
    assert!(!owner.pin.pinned.load(Ordering::Acquire));
    assert!(!c.is_lost());
}

#[test]
fn closed_bo_backlog_yields_to_other_realm_before_original_deadline() {
    let (mut owner, mut backend, pool, vm, first, queue) = setup();
    let mut bos = alloc::vec![first];
    for id in 0..7 {
        let Reply::BoCreated { bo, .. } = request(
            &mut owner,
            &mut backend,
            100 + id,
            Request::BoCreate {
                size: wire::GRANULE,
                flags: 0,
                vm: 0,
            },
            0,
        ) else {
            panic!()
        };
        bos.push(bo);
    }
    request(
        &mut owner,
        &mut backend,
        110,
        Request::VmBind {
            vm,
            binds: bos
                .iter()
                .enumerate()
                .map(|(index, &bo)| Bind {
                    flags: 6,
                    bo,
                    offset: 0,
                    bytes: wire::GRANULE,
                    address: (1 << 33) + index as u64 * wire::GRANULE,
                })
                .collect(),
        },
        0,
    );
    let pins: Vec<_> = bos
        .iter()
        .map(|&bo| owner.resource(Id::from_raw(bo)).unwrap().pin.clone())
        .collect();
    request(
        &mut owner,
        &mut backend,
        111,
        Request::Submit {
            queue,
            in_sync_count: 0,
            syncs: Vec::new(),
            commands: alloc::vec![1, 0, 0, 0, 255, 255, 255, 255],
        },
        0,
    );
    // Close calls arrive one per owner turn while actual completion is still
    // pending. This forms a legal cleanup backlog, without batching receives
    // or pretending descriptor close completes GPU work.
    for (index, &bo) in bos.iter().enumerate() {
        request(
            &mut owner,
            &mut backend,
            200 + index as u64,
            Request::BoClose { bo },
            0,
        );
    }
    assert_eq!(owner.closed.len(), bos.len());
    assert_eq!(
        owner.client.bindings(Id::from_raw(vm)).unwrap().len(),
        bos.len()
    );
    assert!(pins.iter().all(|pin| pin.pinned.load(Ordering::Acquire)));
    let mut peer = Connection::new(&mut backend, pool.clone()).ok().unwrap();
    let sync = sync(&mut peer, &mut backend, 1);
    enqueue(
        &mut peer,
        2,
        Request::SyncQuery {
            handles: alloc::vec![sync],
            last_submitted: false,
        },
        0,
    );
    let original_service_deadline = peer.pending.front().unwrap().deadline;
    let original_transport_deadline = 1_000_000_000;
    let first_callback = backend.log.len();
    // Each callback is individually nonblocking and80ms, below the observed
    // native176ms maximum. Advance virtual time instead of sleeping: this
    // checks aggregate fairness, not this CPU's speed or today's call count.
    backend.callback_ns = 80_000_000;
    backend.complete = true;
    owner.poll(&mut backend, 0);
    let peer_started = backend.elapsed_ns;
    peer.poll(&mut backend, peer_started);
    let peer_finished = backend.elapsed_ns;
    let answer = peer.take_answer().unwrap();
    assert_eq!(answer.packet.result, Ok(Reply::Query(alloc::vec![0])));
    peer.finish_reply(answer.token, true).unwrap();
    let aggregate_callbacks = backend.log.len() - first_callback;
    // Eventual cleanup still requires each backend mutation/completion proof;
    // yielding must not discard live work, free a pin or renew a public wait.
    for _ in 0..100 {
        if owner.closed.is_empty() {
            break;
        }
        let now = backend.elapsed_ns;
        owner.poll(&mut backend, now);
    }
    assert!(owner.closed.is_empty());
    assert!(pins.iter().all(|pin| !pin.pinned.load(Ordering::Acquire)));
    backend.callback_ns = 0;
    backend.quiescent = true;
    owner.owner_release_after_quiescence(&mut backend).unwrap();
    peer.owner_release_after_quiescence(&mut backend).unwrap();
    assert!(backend.all_unpinned());
    assert_eq!(pool.clients(), 0);
    assert!(
        peer_finished < original_service_deadline && peer_finished < original_transport_deadline,
        "one realm starved peer SyncQuery: started={peer_started} finished={peer_finished}, original service={original_service_deadline} transport={original_transport_deadline}; {aggregate_callbacks} backend/log steps, each charged callback80ms"
    );
}

#[test]
fn deferred_cleanup_completions_share_budget_with_new_cleanup_and_reclamation() {
    let mut backend = TestBackend::new();
    let pool = Admission::new();
    let mut owner = Connection::new(&mut backend, pool.clone()).ok().unwrap();
    let mut bos = Vec::new();
    for index in 0..8 {
        let base = 100 + index * 10;
        let Reply::VmCreated(vm) = request(
            &mut owner,
            &mut backend,
            base,
            Request::VmCreate {
                kernel_start: (1 << 39) - (32 << 30),
                kernel_end: 1 << 39,
            },
            0,
        ) else {
            panic!()
        };
        let Reply::BoCreated { bo, .. } = request(
            &mut owner,
            &mut backend,
            base + 1,
            Request::BoCreate {
                size: wire::GRANULE,
                flags: 0,
                vm: 0,
            },
            0,
        ) else {
            panic!()
        };
        request(
            &mut owner,
            &mut backend,
            base + 2,
            Request::VmBind {
                vm,
                binds: alloc::vec![Bind {
                    flags: 6,
                    bo,
                    offset: 0,
                    bytes: wire::GRANULE,
                    address: 1 << 33
                }],
            },
            0,
        );
        bos.push(bo);
    }
    let pins: Vec<_> = bos
        .iter()
        .map(|&bo| owner.resource(Id::from_raw(bo)).unwrap().pin.clone())
        .collect();
    backend.mutation_progress = MutationProgress::Pending;
    for (index, &bo) in bos.iter().enumerate() {
        // Simulate a busy hardware owner while ordinary closes accumulate.
        // This is an explicit unpublished rejection, never an accepted cancel.
        backend.mutation_prepare_error = Some(-16);
        request(
            &mut owner,
            &mut backend,
            500 + index as u64,
            Request::BoClose { bo },
            0,
        );
    }
    backend.mutation_prepare_error = None;
    backend.mutation_progress = MutationProgress::Pending;
    owner.poll(&mut backend, 0);
    assert!(!owner.mutations.is_empty());
    assert!(owner.mutations.iter().all(|work| work.cleanup));
    assert!(pins.iter().all(|pin| pin.pinned.load(Ordering::Acquire)));
    let original_deadlines: Vec<_> = owner.mutations.iter().map(|work| work.deadline).collect();
    let mut peer = Connection::new(&mut backend, pool.clone()).ok().unwrap();
    let sync = sync(&mut peer, &mut backend, 1);
    enqueue(
        &mut peer,
        2,
        Request::SyncQuery {
            handles: alloc::vec![sync],
            last_submitted: false,
        },
        0,
    );
    let original_deadline = peer.pending.front().unwrap().deadline;
    backend.callback_ns = 80_000_000;
    backend.mutation_progress = MutationProgress::Complete;
    owner.poll(&mut backend, 0);
    let peer_finished = backend.elapsed_ns;
    peer.poll(&mut backend, peer_finished);
    let answer = peer.take_answer().unwrap();
    assert_eq!(answer.packet.result, Ok(Reply::Query(alloc::vec![0])));
    peer.finish_reply(answer.token, true).unwrap();
    for _ in 0..100 {
        if owner.closed.is_empty() {
            break;
        }
        let now = backend.elapsed_ns;
        owner.poll(&mut backend, now);
    }
    assert!(owner.closed.is_empty());
    assert!(owner.mutations.is_empty());
    assert!(pins.iter().all(|pin| !pin.pinned.load(Ordering::Acquire)));
    backend.callback_ns = 0;
    backend.quiescent = true;
    owner.owner_release_after_quiescence(&mut backend).unwrap();
    peer.owner_release_after_quiescence(&mut backend).unwrap();
    assert!(backend.all_unpinned());
    assert_eq!(pool.clients(), 0);
    assert!(
        peer_finished < original_deadline,
        "deferred cleanup starved peer: finished={peer_finished}, original peer deadline={original_deadline}, cleanup deadlines={original_deadlines:?}"
    );
}

#[test]
fn cleanup_unpublished_rejections_fit_budget_and_preserve_mappings_until_exact_release() {
    for prepare_rejected in [true, false] {
        let (mut owner, mut backend, pool, vm, bo, _) = setup();
        let pin = owner.resource(Id::from_raw(bo)).unwrap().pin.clone();
        backend.callback_ns = 80_000_000;
        if prepare_rejected {
            backend.mutation_prepare_error = Some(-16);
        } else {
            backend.mutation_decision = Some(Decision::RejectedUnpublished(-16));
        }
        enqueue(&mut owner, 90, Request::BoClose { bo }, 0);
        owner.poll(&mut backend, 0);
        assert!(backend.elapsed_ns < DRAIN_NS);
        assert!(!owner.is_lost());
        assert!(owner.mutations.is_empty());
        assert_eq!(owner.client.bindings(Id::from_raw(vm)).unwrap().len(), 1);
        assert!(pin.pinned.load(Ordering::Acquire));
        assert!(
            backend
                .mutations
                .iter()
                .all(|live| !live.load(Ordering::Acquire))
        );
        let answer = owner.take_answer().unwrap();
        assert_eq!(answer.packet.result, Ok(Reply::Empty));
        owner.finish_reply(answer.token, true).unwrap();
        let now = backend.elapsed_ns;
        owner.poll(&mut backend, now);
        assert!(owner.closed.is_empty());
        assert!(!pin.pinned.load(Ordering::Acquire));
        assert_eq!(
            backend
                .log
                .iter()
                .filter(|&&site| site == "release-quiescent-resource")
                .count(),
            1
        );
        backend.callback_ns = 0;
        backend.quiescent = true;
        owner.owner_release_after_quiescence(&mut backend).unwrap();
        assert!(backend.all_unpinned());
        assert_eq!(pool.clients(), 0);
    }
}

#[test]
fn expired_accepted_cleanup_keeps_original_deadline_and_retains_custody_without_callback() {
    let (mut owner, mut backend, pool, _, bo, _) = setup();
    backend.mutation_progress = MutationProgress::Pending;
    request(&mut owner, &mut backend, 90, Request::BoClose { bo }, 0);
    assert_eq!(owner.mutations.len(), 1);
    assert!(owner.mutations[0].cleanup);
    let deadline = owner.mutations[0].deadline;
    let finishes = backend
        .log
        .iter()
        .filter(|&&site| site == "finish-mutation")
        .count();
    owner.poll(&mut backend, deadline);
    assert!(owner.is_lost());
    assert!(owner.mutations[0].quarantined);
    assert_eq!(owner.mutations[0].deadline, deadline);
    assert_eq!(
        backend
            .log
            .iter()
            .filter(|&&site| site == "finish-mutation")
            .count(),
        finishes
    );
    assert!(!backend.all_unpinned());
    assert_eq!(pool.clients(), 1);
    backend.quiescent = true;
    owner.owner_release_after_quiescence(&mut backend).unwrap();
    assert!(backend.all_unpinned());
    assert_eq!(pool.clients(), 0);
}

#[test]
fn committed_mutation_metadata_is_bounded_and_busy_rolls_back_only_unpublished_ticket() {
    let mut b = TestBackend::new();
    let mut c = Connection::new(&mut b, Admission::new()).ok().unwrap();
    let mut vms = Vec::new();
    for id in 1..=MAX_CALLS + 1 {
        let Reply::VmCreated(vm) = request(
            &mut c,
            &mut b,
            id as u64,
            Request::VmCreate {
                kernel_start: (1 << 39) - (32 << 30),
                kernel_end: 1 << 39,
            },
            0,
        ) else {
            panic!()
        };
        vms.push(Id::from_raw(vm));
    }
    b.mutation_progress = MutationProgress::Pending;
    for (index, vm) in vms.iter().enumerate() {
        let ticket = c.client.prepare_vm_destroy(*vm).unwrap();
        let result = c.mutate(&mut b, ticket, None, 0);
        if index < MAX_CALLS {
            assert!(matches!(result, MutationStart::Owned));
        } else {
            assert!(matches!(
                result,
                MutationStart::Rejected {
                    errno: -16,
                    pending: None
                }
            ));
        }
    }
    assert_eq!(c.mutations.len(), MAX_CALLS);
    assert_eq!(
        b.log.iter().filter(|&&s| s == "commit-mutation").count(),
        MAX_CALLS
    );
    b.mutation_progress = MutationProgress::Complete;
    c.poll(&mut b, 1);
    assert!(c.mutations.is_empty());
    let ticket = c.client.prepare_vm_destroy(vms[MAX_CALLS]).unwrap();
    assert!(matches!(
        c.mutate(&mut b, ticket, None, 1),
        MutationStart::Owned
    ));
    c.poll(&mut b, 2);
    b.quiescent = true;
    c.owner_release_after_quiescence(&mut b).unwrap();
    assert!(b.all_unpinned());
}

#[test]
fn committed_vm_gate_holds_an_already_prepared_other_queue_job_after_its_dependency_signals() {
    let (mut c, mut b, _, vm, _, queue) = setup();
    let Reply::QueueCreated(other) = request(
        &mut c,
        &mut b,
        7,
        Request::QueueCreate {
            vm,
            priority: 1,
            usc_base: 1 << 32,
        },
        0,
    ) else {
        panic!()
    };
    let input = sync(&mut c, &mut b, 8);
    let output = sync(&mut c, &mut b, 9);
    assert_eq!(
        request(&mut c, &mut b, 10, submit(other, input), 0),
        Reply::Empty
    );
    enqueue(
        &mut c,
        11,
        Request::Submit {
            queue: other,
            in_sync_count: 1,
            syncs: alloc::vec![
                wire::SubmitSync {
                    timeline: true,
                    point: Point {
                        handle: input,
                        value: 1
                    }
                },
                wire::SubmitSync {
                    timeline: true,
                    point: Point {
                        handle: output,
                        value: 1
                    }
                }
            ],
            commands: alloc::vec![1, 0, 0, 0, 255, 255, 255, 255],
        },
        0,
    );
    c.poll(&mut b, 0);
    assert_eq!(c.active_jobs(), 2);
    b.mutation_progress = MutationProgress::Pending;
    enqueue(&mut c, 12, Request::QueueDestroy { queue }, 0);
    c.poll(&mut b, 0);
    assert_eq!(c.mutations.len(), 1);
    b.complete = true;
    c.poll(&mut b, 1);
    assert_eq!(c.active_jobs(), 1);
    assert_eq!(
        b.log.iter().filter(|&&s| s == "publish-submission").count(),
        1
    );
    assert!(c.take_answer().is_none());
    b.mutation_progress = MutationProgress::Complete;
    c.poll(&mut b, 2);
    assert_eq!(
        b.log.iter().filter(|&&s| s == "publish-submission").count(),
        2
    );
    assert_eq!(c.active_jobs(), 0);
    let mut ids = Vec::new();
    while let Some(answer) = c.take_answer() {
        assert_eq!(answer.packet.result, Ok(Reply::Empty));
        ids.push(answer.packet.request_id);
        c.finish_reply(answer.token, true).unwrap();
    }
    ids.sort_unstable();
    assert_eq!(ids, [11, 12]);
}

#[test]
fn terminal_admission_seal_retains_published_uncertain_jobs_and_accepted_replies() {
    for unknown in [false, true] {
        let (mut c, mut b, admission, _, _, queue) = setup();
        let out = sync(&mut c, &mut b, 5);
        if unknown {
            b.submit_decision = Some(Decision::Unknown(-5));
        }
        let token = enqueue(&mut c, 6, submit(queue, out), 0);
        c.poll(&mut b, 0);
        assert_eq!(c.active_jobs(), 1);
        assert!(!c.ready.is_empty());
        let jobs = c.jobs.len();
        let replies = c.ready.len();
        let active = c.active.len();
        let pending = c.pending_calls();
        let bytes = c.retained_rpc_bytes();
        let log = b.log.clone();
        admission.seal_terminal();
        b.complete = true;
        b.quiescent = true;
        for now in [1, DRAIN_NS + 1, u64::MAX] {
            c.poll(&mut b, now);
        }
        assert!(c.take_answer().is_none());
        assert_eq!(c.finish_reply(token, true), Err(-16));
        c.disconnect(-19);
        assert_eq!(c.owner_release_after_quiescence(&mut b), Err(-16));
        assert!(matches!(
            Connection::new(&mut b, admission.clone()),
            Err(-16)
        ));
        assert_eq!(
            c.enqueue(
                Call::direct(RequestPacket {
                    request_id: 7,
                    request: Request::Hello
                }),
                1
            )
            .err()
            .unwrap()
            .errno,
            -16
        );
        assert_eq!(
            (
                c.jobs.len(),
                c.ready.len(),
                c.active.len(),
                c.pending_calls(),
                c.retained_rpc_bytes()
            ),
            (jobs, replies, active, pending, bytes)
        );
        assert_eq!(b.log, log);
        assert!(b.submissions.iter().all(|p| p.load(Ordering::Acquire)));
        assert!(!b.all_unpinned());
        core::mem::forget((c, b)); // same retained lifetime as the sealed Broker.
    }
}
