// SPDX-License-Identifier: GPL-2.0-or-later
//! Host-only typed preparation, followed by the actual serial execution engine.
use super::*;
use crate::submission::{Operation, Timestamps};
use apple_agx_service::{lifetime::Id, sync::Snapshot, wire::Request};
use execution::{JobProgress, ResolvedCommandTimes, ResolvedTime};
use service::{Completion, Decision, PrepareFailure, Resources};

pub(crate) struct Submission {
    pub(super) state: Rc<RefCell<JobState>>,
}
pub(super) struct JobState {
    pub realm: RealmId,
    pub job: Option<execution::Job>,
    pub sources: Vec<BackingId>,
    pub error: Option<Error>,
    pub retired: bool,
}
fn time(
    h: &Hardware<'_>,
    resources: &Resources<'_, Resource>,
    binding: crate::submission::Timestamp,
) -> Result<Option<ResolvedTime>, Error> {
    let Some(id) = binding.object else {
        return Ok(None);
    };
    let (resource, bo, offset, bytes) = resources.timestamp(id).map_err(|_| Error::AccessDenied)?;
    let record = h.checked(resources.realm(), resource)?;
    let state = record.state.borrow();
    let State::Timestamp(timestamp) = &*state else {
        return Err(Error::WrongType);
    };
    if timestamp.retired
        || timestamp.uncertain
        || offset != timestamp.offset
        || bytes != timestamp.bytes
        || u64::from(binding.offset)
            .checked_add(8)
            .is_none_or(|end| end > bytes)
        || h.backing(
            resources.realm(),
            resources.retained(bo).map_err(|_| Error::AccessDenied)?,
            None,
        )? != timestamp.backing
    {
        return Err(Error::AccessDenied);
    }
    let alias = timestamp.alias.ok_or(Error::Busy)?;
    let address = timestamp.logical_address.ok_or(Error::Busy)?;
    let mapping = apple_agx::bootstrap::Region::new(
        apple_agx::uat::GpuVa::new(address).map_err(|_| Error::InvalidArgs)?,
        bytes,
    )
    .map_err(|_| Error::InvalidArgs)?;
    Ok(Some(ResolvedTime {
        object: apple_agx::render::TimestampObject {
            handle: id.raw(),
            firmware_mapping: mapping,
        },
        mapping: alias.mapping,
    }))
}
fn pair(
    h: &Hardware<'_>,
    resources: &Resources<'_, Resource>,
    times: Timestamps,
) -> Result<[Option<ResolvedTime>; 2], Error> {
    Ok([
        time(h, resources, times.start)?,
        time(h, resources, times.end)?,
    ])
}
pub(super) fn prepare(
    h: &mut Hardware<'_>,
    resources: Resources<'_, Resource>,
    request: &Request,
    _inputs: &[Snapshot],
) -> Result<Submission, PrepareFailure<Submission>> {
    let result = (|| {
        h.live()?;
        if h.submissions.len() >= service::MAX_CONNECTIONS * apple_agx_service::lifetime::MAX_JOBS {
            return Err(Error::NoResources);
        }
        let Request::Submit {
            queue, commands, ..
        } = request
        else {
            return Err(Error::InvalidArgs);
        };
        let (queue_resource, life_vm) = resources
            .queue(Id::from_raw(*queue))
            .map_err(|_| Error::AccessDenied)?;
        let queue = {
            let record = h.checked(resources.realm(), queue_resource)?;
            let state = record.state.borrow();
            let State::Queue(queue) = &*state else {
                return Err(Error::WrongType);
            };
            if !queue.materialized || queue.retired {
                return Err(Error::Busy);
            }
            queue.queue.clone()
        };
        let vm = h.vm(
            resources.realm(),
            resources.vm(life_vm).map_err(|_| Error::AccessDenied)?,
        )?;
        if queue.borrow().vm() != vm {
            return Err(Error::AccessDenied);
        }
        let bindings = resources
            .bindings(life_vm)
            .map_err(|_| Error::AccessDenied)?;
        let plan = crate::submission::Plan::prepare(commands, bindings, queue.borrow().usc_base())
            .map_err(|error| {
                if error.errno() == -12 {
                    Error::NoMemory
                } else {
                    Error::InvalidArgs
                }
            })?;
        let mut times = Vec::new();
        times
            .try_reserve_exact(plan.commands().len())
            .map_err(|_| Error::NoMemory)?;
        for command in plan.commands() {
            times.push(match command.operation() {
                Operation::Compute { timestamps, .. } => {
                    ResolvedCommandTimes::Compute(pair(h, &resources, *timestamps)?)
                }
                Operation::Render { timestamps, .. } => ResolvedCommandTimes::Render {
                    vertex: pair(h, &resources, timestamps[0])?,
                    fragment: pair(h, &resources, timestamps[1])?,
                },
            });
        }
        let mut sources = Vec::new();
        sources
            .try_reserve_exact(bindings.len())
            .map_err(|_| Error::NoMemory)?;
        for binding in bindings {
            let backing = h.backing(
                resources.realm(),
                resources
                    .retained(binding.bo)
                    .map_err(|_| Error::AccessDenied)?,
                Some(vm),
            )?;
            let bytes = if binding.flags & 8 != 0 {
                apple_agx_service::wire::GRANULE
            } else {
                binding.bytes
            };
            if binding.offset.checked_add(bytes).is_none_or(|end| {
                h.space
                    .borrow()
                    .backing_size(backing)
                    .map_or(true, |size| end > size)
            }) {
                return Err(Error::AccessDenied);
            }
            if !sources.contains(&backing) {
                sources.push(backing);
            }
        }
        // The engine prepare owns only host data and queue bookkeeping. It
        // cannot allocate DMA, map UAT or publish a firmware command.
        let job = execution::Job::prepare(queue, plan, times)?;
        Ok(JobState {
            realm: resources.realm(),
            job: Some(job),
            sources,
            error: None,
            retired: false,
        })
    })();
    match result {
        Ok(state) => {
            let state = Rc::new(RefCell::new(state));
            h.submissions.push(state.clone());
            Ok(Submission { state })
        }
        Err(error) => Err(PrepareFailure {
            errno: errno(error),
            retained: None,
        }),
    }
}
fn checked(h: &Hardware<'_>, realm: RealmId, s: &Submission) -> Result<(), Error> {
    if s.state.borrow().realm != realm
        || !h
            .submissions
            .iter()
            .any(|state| Rc::ptr_eq(state, &s.state))
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
pub(super) fn publish(h: &mut Hardware<'_>, realm: RealmId, s: &mut Submission) -> Decision {
    if let Err(error) = checked(h, realm, s).and_then(|_| h.live()) {
        return Decision::RejectedUnpublished(errno(error));
    }
    // Jobs overlap. A realm's own queue setup, retirement and mappings still run alone, but another realm's
    // (its mutation or its close holding the serial) touch only that realm's VMs, so this realm's jobs go on;
    // the engine applies the same rule to its operations by VM (Engine::can_publish).
    if mutation::serial_holds(h, realm) {
        return Decision::RejectedUnpublished(-16);
    }
    let mut state = s.state.borrow_mut();
    if state.error.is_some() || state.retired {
        return Decision::Unknown(-5);
    }
    // One stable normal-WB CPU view per backing; no NC alias. All reachable VM
    // BOs are retained by the lifetime Job, including unlisted shader pointers.
    // The GPU snoops CPU caches, so a barrier orders earlier CPU stores before
    // the job is exposed; no per-line clean of every reachable backing. On
    // hallow that clean cost 0.67 ms per job (35.4 -> 27.2 ms per composed
    // frame without it), with pixel-exact oscar-vkcheck and the Servo flow's
    // screen checks passing in every boot: results/apple-m2/m2-gpu/batch/coherency/
    h.space.borrow_mut().barrier();
    let Some(job) = state.job.as_mut() else {
        return Decision::Unknown(-5);
    };
    match h.engine.publish(job) {
        Ok(execution::Publish::Published) => Decision::Committed,
        Ok(execution::Publish::Busy) => Decision::RejectedUnpublished(-16),
        Err(failure) => {
            let (error, unknown) = h.failure(failure);
            if unknown {
                state.error = Some(error);
                Decision::Unknown(errno(error))
            } else {
                Decision::RejectedUnpublished(errno(error))
            }
        }
    }
}
pub(super) fn poll(
    h: &mut Hardware<'_>,
    realm: RealmId,
    s: &mut Submission,
) -> Completion<execution::CompletionProof> {
    if let Err(error) = checked(h, realm, s) {
        return Completion::Unknown(errno(error));
    }
    let mut state = s.state.borrow_mut();
    if let Some(error) = state.error {
        return Completion::Unknown(errno(error));
    }
    let Some(job) = state.job.as_mut() else {
        return Completion::Unknown(-5);
    };
    match h.engine.poll(job) {
        Ok(JobProgress::Pending) => Completion::Pending,
        Ok(JobProgress::Complete(proof)) => {
            // A fault ended this job and the firmware recovered: its realm goes, the others carry on.
            if proof.faulted && !h.faulted.contains(&realm) && h.faulted.try_reserve(1).is_ok() {
                h.faulted.push(realm);
            }
            Completion::Verified(proof)
        }
        Err(failure) => {
            let (error, _) = h.failure(failure);
            state.error = Some(error);
            Completion::Unknown(errno(error))
        }
    }
}
pub(super) fn retire(
    h: &mut Hardware<'_>,
    realm: RealmId,
    s: &mut Submission,
    proof: execution::CompletionProof,
) -> Result<(), Error> {
    checked(h, realm, s)?;
    let mut state = s.state.borrow_mut();
    let job = state.job.take().ok_or(Error::Busy)?;
    if let Err(error) = job.retire(proof) {
        state.error = Some(error);
        h.fail(error);
        return Err(error);
    }
    state.retired = true;
    h.submissions.retain(|old| !Rc::ptr_eq(old, &s.state));
    Ok(())
}
pub(super) fn release(
    h: &mut Hardware<'_>,
    realm: RealmId,
    s: &mut Submission,
    unpublished: bool,
) -> Result<(), Error> {
    if s.state.borrow().realm != realm {
        return Err(Error::AccessDenied);
    }
    if s.state.borrow().retired {
        return Ok(());
    }
    checked(h, realm, s)?;
    let mut state = s.state.borrow_mut();
    if state.error.is_some() {
        return Err(Error::Busy);
    }
    if let Some(job) = state.job.as_ref() {
        // Exposed jobs require their actual Engine proof, never a host bool.
        // Normal quiescence has already drained these through owner progress.
        if job.exposed() {
            return Err(Error::Busy);
        }
    }
    let _ = unpublished; // Both routes may drop only proven-unpublished host data.
    state.job.take();
    state.retired = true;
    h.submissions.retain(|old| !Rc::ptr_eq(old, &s.state));
    Ok(())
}

/// Real supervisor progress; no host signal or disconnected endpoint is a proof.
pub(super) fn quiesce(h: &mut Hardware<'_>, realm: RealmId) -> Result<bool, Error> {
    let mut states = Vec::new();
    states
        .try_reserve_exact(h.submissions.len())
        .map_err(|_| Error::NoMemory)?;
    states.extend(
        h.submissions
            .iter()
            .filter(|state| state.borrow().realm == realm)
            .cloned(),
    );
    for state in states {
        let mut state = state.borrow_mut();
        if let Some(error) = state.error {
            return Err(error);
        }
        let Some(job) = state.job.as_mut() else {
            continue;
        };
        if !job.exposed() {
            state.job.take();
            state.retired = true;
            continue;
        }
        match h.engine.poll(job) {
            Ok(JobProgress::Pending) => return Ok(false),
            Ok(JobProgress::Complete(proof)) => {
                let job = state.job.take().ok_or(Error::Busy)?;
                job.retire(proof)?;
                state.retired = true;
            }
            Err(failure) => {
                let (error, _) = h.failure(failure);
                state.error = Some(error);
                return Err(error);
            }
        }
    }
    h.submissions.retain(|state| !state.borrow().retired);
    Ok(true)
}
