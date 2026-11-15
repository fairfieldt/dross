// SPDX-License-Identifier: GPL-2.0-or-later
//! Serialized actual UAT/firmware mutations. Host plans never install an unmap
//! exclusion while a running render may still need mandatory TVB growth.
use super::*;
use crate::uat::{BindSet, DesiredBind, GpuAccess, MapRequest, UnmapId};
use apple_agx_service::lifetime::MutationView;
use service::{Decision, MutationProgress, PrepareFailure, Resources};
const STEPS: usize = 32;

pub(crate) struct Mutation {
    pub(super) state: Rc<RefCell<Change>>,
}
pub(super) struct Change {
    owner: u64,
    realm: RealmId,
    operation: Operation,
    started: bool,
    done: bool,
    error: Option<Error>,
}
enum Operation {
    Bind {
        work: Bindings,
        _targets: Vec<Rc<Record>>,
    },
    Vm {
        work: Bindings,
        record: Rc<Record>,
    },
    Queue {
        record: Rc<Record>,
    },
    Timestamp {
        record: Rc<Record>,
        unmap: Option<UnmapId>,
    },
}
struct Bindings {
    plan: BindSet,
    remove: usize,
    add: usize,
    unmap: Option<UnmapId>,
}
impl Bindings {
    fn new(plan: BindSet) -> Self {
        Self {
            plan,
            remove: 0,
            add: 0,
            unmap: None,
        }
    }
}
fn desired(
    h: &Hardware<'_>,
    resources: &Resources<'_, Resource>,
    vm: VmId,
    bindings: &[apple_agx_service::lifetime::Mapping],
) -> Result<(Vec<DesiredBind>, Vec<Rc<Record>>), Error> {
    let mut target = Vec::new();
    target
        .try_reserve_exact(bindings.len())
        .map_err(|_| Error::NoMemory)?;
    let mut records = Vec::new();
    records
        .try_reserve_exact(bindings.len())
        .map_err(|_| Error::NoMemory)?;
    for map in bindings {
        if map.flags & !14 != 0 {
            return Err(Error::InvalidArgs);
        }
        let access = match map.flags & 6 {
            2 => GpuAccess::Read,
            4 => GpuAccess::Write,
            6 => GpuAccess::ReadWrite,
            _ => return Err(Error::InvalidArgs),
        };
        let resource = resources
            .retained(map.bo)
            .map_err(|_| Error::AccessDenied)?;
        let backing = h.backing(resources.realm(), resource, Some(vm))?;
        records.push(h.checked(resources.realm(), resource)?.clone());
        target.push(DesiredBind {
            backing,
            request: MapRequest {
                address: map.address,
                offset: map.offset,
                bytes: map.bytes,
                access,
                single_page: map.flags & 8 != 0,
            },
        });
    }
    Ok((target, records))
}
pub(super) fn prepare(
    h: &mut Hardware<'_>,
    resources: Resources<'_, Resource>,
    view: MutationView<'_>,
) -> Result<Mutation, PrepareFailure<Mutation>> {
    let result = (|| {
        h.live()?;
        if h.serial.is_some() || h.engine.exclusive_busy(None) {
            return Err(Error::Busy);
        }
        if h.changes.len() >= service::MAX_CONNECTIONS * service::MAX_CALLS {
            return Err(Error::NoResources);
        }
        let operation = match view {
            MutationView::Bind { vm, bindings } => {
                let actual = h.vm(
                    resources.realm(),
                    resources.vm(vm).map_err(|_| Error::AccessDenied)?,
                )?;
                let (target, records) = desired(h, &resources, actual, bindings)?;
                // Full desired set and actual tracked leaves are checked before
                // any PTE, exclusion ticket, FWCtl packet or allocation action.
                let plan = h.space.borrow().prepare_bind_set(actual, &target)?;
                Operation::Bind {
                    work: Bindings::new(plan),
                    _targets: records,
                }
            }
            MutationView::DestroyVm { vm } => {
                let record = h
                    .checked(
                        resources.realm(),
                        resources.vm(vm).map_err(|_| Error::AccessDenied)?,
                    )?
                    .clone();
                let actual = match &*record.state.borrow() {
                    State::Vm(vm) if !vm.retired && !vm.uncertain => vm.id,
                    _ => return Err(Error::AccessDenied),
                };
                let plan = h.space.borrow().prepare_bind_set(actual, &[])?;
                Operation::Vm {
                    record,
                    work: Bindings::new(plan),
                }
            }
            MutationView::DestroyQueue { queue } => {
                let (resource, _) = resources.queue(queue).map_err(|_| Error::AccessDenied)?;
                let record = h.checked(resources.realm(), resource)?.clone();
                if !matches!(*record.state.borrow(), State::Queue(_)) {
                    return Err(Error::WrongType);
                }
                Operation::Queue { record }
            }
            MutationView::UnbindObject { object } => {
                let (resource, _, _, _) = resources
                    .timestamp(object)
                    .map_err(|_| Error::AccessDenied)?;
                let record = h.checked(resources.realm(), resource)?.clone();
                if !matches!(*record.state.borrow(), State::Timestamp(_)) {
                    return Err(Error::WrongType);
                }
                Operation::Timestamp {
                    record,
                    unmap: None,
                }
            }
        };
        Ok(Change {
            owner: h.nonce()?,
            realm: resources.realm(),
            operation,
            started: false,
            done: false,
            error: None,
        })
    })();
    match result {
        Ok(change) => {
            let state = Rc::new(RefCell::new(change));
            h.changes.push(state.clone());
            Ok(Mutation { state })
        }
        Err(error) => Err(PrepareFailure {
            errno: errno(error),
            retained: None,
        }),
    }
}
fn check(h: &Hardware<'_>, realm: RealmId, m: &Mutation) -> Result<(), Error> {
    if m.state.borrow().realm != realm
        || !h.changes.iter().any(|change| Rc::ptr_eq(change, &m.state))
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
pub(super) fn commit(h: &mut Hardware<'_>, realm: RealmId, m: &mut Mutation) -> Decision {
    if let Err(error) = check(h, realm, m).and_then(|_| h.live()) {
        return Decision::RejectedUnpublished(errno(error));
    }
    let mut change = m.state.borrow_mut();
    if change.started || change.done || change.error.is_some() {
        return Decision::Unknown(-5);
    }
    if h.serial.is_some() || h.engine.exclusive_busy(None) {
        return Decision::RejectedUnpublished(-16);
    }
    let validation = match &change.operation {
        Operation::Bind { work, .. } | Operation::Vm { work, .. } => {
            h.space.borrow().validate_bind_set(&work.plan)
        }
        _ => Ok(()),
    };
    if let Err(error) = validation {
        return Decision::RejectedUnpublished(errno(error));
    }
    h.serial = Some(change.owner);
    change.started = true;
    Decision::Committed
}
fn engine_result(
    h: &mut Hardware<'_>,
    result: Result<execution::Progress, execution::Failure>,
) -> Result<bool, Error> {
    match result {
        Ok(execution::Progress::Complete) => Ok(true),
        Ok(execution::Progress::Pending) => Ok(false),
        Err(execution::Failure::Rejected(Error::Busy | Error::ShouldWait)) => Ok(false),
        Err(failure) => {
            let (error, _) = h.failure(failure);
            Err(error)
        }
    }
}
fn bindings(h: &mut Hardware<'_>, work: &mut Bindings) -> Result<bool, Error> {
    for _ in 0..STEPS {
        if work.remove < work.plan.removals().len() {
            if work.unmap.is_none() && h.engine.exclusive_busy(Some(work.plan.vm().slot())) {
                return Ok(false);
            }
            let range = work.plan.removals()[work.remove];
            let id = match work.unmap {
                Some(id) => id,
                None => {
                    let id = h.space.borrow_mut().begin_unmap(
                        work.plan.vm(),
                        range.address,
                        range.bytes,
                    )?;
                    work.unmap = Some(id);
                    id
                }
            };
            let result = h.engine.retire_unmap(id);
            if !engine_result(h, result)? {
                return Ok(false);
            }
            work.unmap = None;
            work.remove += 1;
        } else if work.add < work.plan.additions().len() {
            if h.engine.exclusive_busy(Some(work.plan.vm().slot())) {
                return Ok(false);
            }
            let addition = work.plan.additions()[work.add];
            h.space
                .borrow_mut()
                .map_bo(work.plan.vm(), addition.backing, addition.request)?;
            work.add += 1;
        } else {
            h.space.borrow().verify_bind_set(&work.plan)?;
            return Ok(true);
        }
    }
    Ok(false)
}
fn timestamp(
    h: &mut Hardware<'_>,
    record: &Rc<Record>,
    unmap: &mut Option<UnmapId>,
) -> Result<bool, Error> {
    let mut state = record.state.borrow_mut();
    let State::Timestamp(timestamp) = &mut *state else {
        return Err(Error::WrongType);
    };
    if timestamp.uncertain {
        return Err(Error::Busy);
    }
    if timestamp.retired {
        return Ok(true);
    }
    let Some(alias) = timestamp.alias else {
        timestamp.retired = true;
        return Ok(true);
    };
    let id = match *unmap {
        Some(id) => id,
        None => {
            // The timestamp alias is one of the owner's own mappings, which every job may read.
            if h.engine.exclusive_busy(None) {
                return Ok(false);
            }
            let id = match h.space.borrow_mut().begin_owner_unmap(alias.mapping) {
                Ok(id) => id,
                Err(Error::ShouldWait) => return Ok(false),
                Err(error) => return Err(error),
            };
            *unmap = Some(id);
            id
        }
    };
    let result = h.engine.retire_unmap(id);
    if !engine_result(h, result)? {
        return Ok(false);
    }
    timestamp.retired = true;
    *unmap = None;
    Ok(true)
}
fn queue(h: &mut Hardware<'_>, record: &Rc<Record>) -> Result<bool, Error> {
    let mut state = record.state.borrow_mut();
    let State::Queue(queue) = &mut *state else {
        return Err(Error::WrongType);
    };
    if queue.retired {
        return Ok(true);
    }
    let result = h.engine.retire_queue(&queue.queue);
    if !engine_result(h, result)? {
        return Ok(false);
    }
    queue.retired = true;
    Ok(true)
}
fn retire_vm(h: &mut Hardware<'_>, record: &Rc<Record>) -> Result<bool, Error> {
    let mut state = record.state.borrow_mut();
    let State::Vm(vm) = &mut *state else {
        return Err(Error::WrongType);
    };
    if vm.uncertain {
        return Err(Error::Busy);
    }
    if vm.retired {
        return Ok(true);
    }
    // Keep the actual current-ASC-slot refusal intact. No consumed context
    // invalidation or host bool substitutes for this real handoff observation.
    let result = h.space.borrow_mut().retire_vm(h.preflight, vm.id);
    match result {
        Ok(()) => {
            vm.retired = true;
            Ok(true)
        }
        Err(Error::Busy | Error::ShouldWait) => Ok(false),
        Err(error) => Err(error),
    }
}
fn advance(h: &mut Hardware<'_>, change: &mut Change) -> Result<bool, Error> {
    if let Some(error) = change.error {
        return Err(error);
    }
    if change.done {
        return Ok(true);
    }
    if !change.started || h.serial != Some(change.owner) {
        return Err(Error::AccessDenied);
    }
    let done = match &mut change.operation {
        Operation::Bind { work, .. } => bindings(h, work)?,
        Operation::Vm { work, record } => bindings(h, work)? && retire_vm(h, record)?,
        Operation::Queue { record } => queue(h, record)?,
        Operation::Timestamp { record, unmap } => timestamp(h, record, unmap)?,
    };
    if done {
        change.done = true;
        h.serial = None;
    }
    Ok(done)
}
pub(super) fn finish(h: &mut Hardware<'_>, realm: RealmId, m: &mut Mutation) -> MutationProgress {
    if let Err(error) = check(h, realm, m) {
        return MutationProgress::Unknown(errno(error));
    }
    let mut change = m.state.borrow_mut();
    match advance(h, &mut change) {
        Ok(true) => {
            h.changes.retain(|old| !Rc::ptr_eq(old, &m.state));
            MutationProgress::Complete
        }
        Ok(false) => MutationProgress::Pending,
        Err(error) => {
            change.error = Some(error);
            h.fail(error);
            MutationProgress::Unknown(errno(error))
        }
    }
}
pub(super) fn release(
    h: &mut Hardware<'_>,
    realm: RealmId,
    m: &mut Mutation,
    unpublished: bool,
) -> Result<(), Error> {
    if m.state.borrow().realm != realm {
        return Err(Error::AccessDenied);
    }
    if !h.changes.iter().any(|change| Rc::ptr_eq(change, &m.state)) {
        return Ok(());
    }
    let change = m.state.borrow();
    if change.error.is_some() || change.started && (unpublished || !change.done) {
        return Err(Error::Busy);
    }
    h.changes.retain(|old| !Rc::ptr_eq(old, &m.state));
    Ok(())
}

pub(super) struct Close {
    owner: u64,
    realm: RealmId,
    records: Vec<Rc<Record>>,
    stage: u8,
    index: usize,
    unmap: Option<UnmapId>,
    bindings: Option<Bindings>,
    ready: bool,
}
/// Whether the serial holds back `realm`'s jobs: when its own mutation or close holds it. A serial whose owner
/// can't be found holds back every realm.
pub(super) fn serial_holds(h: &Hardware<'_>, realm: RealmId) -> bool {
    let Some(owner) = h.serial else {
        return false;
    };
    let holder = h
        .changes
        .iter()
        .find(|change| change.borrow().owner == owner)
        .map(|change| change.borrow().realm)
        .or_else(|| {
            h.closes
                .iter()
                .find(|close| close.owner == owner)
                .map(|close| close.realm)
        });
    holder.is_none_or(|holder| holder == realm)
}
pub(super) fn closed(h: &Hardware<'_>, realm: RealmId) -> bool {
    h.closes.iter().any(|close| close.realm == realm)
}
pub(super) fn prune(h: &mut Hardware<'_>) {
    h.changes.retain(|change| !change.borrow().done);
    h.closes
        .retain(|close| !close.ready || h.records.iter().any(|record| record.realm == close.realm));
}
pub(super) fn verify(h: &mut Hardware<'_>, realm: RealmId) -> Result<(), Error> {
    if let Some(error) = h.failed {
        return Err(error);
    }
    if !h.records.iter().any(|record| record.realm == realm)
        && !h
            .submissions
            .iter()
            .any(|job| job.borrow().realm == realm && !job.borrow().retired)
        && !h
            .changes
            .iter()
            .any(|change| change.borrow().realm == realm && !change.borrow().done)
    {
        return Ok(());
    }
    if let Some(index) = h.closes.iter().position(|close| close.realm == realm) {
        if h.closes[index].ready {
            return Ok(());
        }
    } else {
        // Complete an accepted same-realm transaction through actual native
        // progress before starting its close. This never commits client metadata.
        if let Some(serial) = h.serial {
            let change = h
                .changes
                .iter()
                .find(|change| change.borrow().owner == serial)
                .cloned()
                .ok_or(Error::Busy)?;
            if change.borrow().realm != realm {
                return Err(Error::Busy);
            }
            match advance(h, &mut change.borrow_mut())? {
                true => {}
                false => return Err(Error::Busy),
            }
        }
        prune(h);
        if h.closes.len() >= service::MAX_CONNECTIONS {
            return Err(Error::NoResources);
        }
        let mut records = Vec::new();
        let count = h
            .records
            .iter()
            .filter(|record| record.realm == realm)
            .count();
        records
            .try_reserve_exact(count)
            .map_err(|_| Error::NoMemory)?;
        records.extend(
            h.records
                .iter()
                .filter(|record| record.realm == realm)
                .cloned(),
        );
        let owner = h.nonce()?;
        // Claim only the host gate while a current render is running; no UAT
        // retirement ticket is installed until Engine is actually idle.
        h.serial = Some(owner);
        h.closes.push(Close {
            owner,
            realm,
            records,
            stage: 0,
            index: 0,
            unmap: None,
            bindings: None,
            ready: false,
        });
    }
    let index = h
        .closes
        .iter()
        .position(|close| close.realm == realm)
        .ok_or(Error::NotFound)?;
    let mut close = h.closes.swap_remove(index);
    let result = advance_close(h, &mut close);
    if result == Ok(true) {
        close.ready = true;
        h.serial = None;
    }
    h.closes.push(close);
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::Busy),
        Err(error) => {
            h.fail(error);
            Err(error)
        }
    }
}
fn advance_close(h: &mut Hardware<'_>, close: &mut Close) -> Result<bool, Error> {
    if h.serial != Some(close.owner) {
        return Err(Error::AccessDenied);
    }
    if close.stage == 0 {
        // The caller is already disconnected. Known-unpublished jobs may shed
        // only host bookkeeping; exposed work needs actual Engine proof first.
        if !submission::quiesce(h, close.realm)? {
            return Ok(false);
        }
        // No wait here for the whole engine: each step below waits only for what it touches (this realm's VMs,
        // or the owner's own mappings), so other realms' jobs go on while this one is retired.
        close.stage = 1;
    }
    for _ in 0..STEPS {
        if !cursor(&mut close.stage, &mut close.index, close.records.len())? {
            return Ok(true);
        }
        let record = close.records[close.index].clone();
        let kind = match &*record.state.borrow() {
            State::Queue(_) => 1,
            State::Timestamp(_) => 2,
            State::Vm(_) => 3,
            _ => 0,
        };
        if kind != close.stage {
            close.index += 1;
            continue;
        }
        let done = match close.stage {
            1 => queue(h, &record)?,
            2 => timestamp(h, &record, &mut close.unmap)?,
            3 => {
                if matches!(&*record.state.borrow(), State::Vm(vm) if vm.retired) {
                    close.bindings = None;
                    close.index += 1;
                    continue;
                }
                if close.bindings.is_none() {
                    let vm = match &*record.state.borrow() {
                        State::Vm(vm) if !vm.uncertain => vm.id,
                        _ => return Err(Error::Busy),
                    };
                    if h.engine.exclusive_busy(Some(vm.slot())) {
                        return Ok(false);
                    }
                    let plan = h.space.borrow().prepare_bind_set(vm, &[])?;
                    h.space.borrow().validate_bind_set(&plan)?;
                    close.bindings = Some(Bindings::new(plan));
                }
                if bindings(h, close.bindings.as_mut().ok_or(Error::Busy)?)?
                    && retire_vm(h, &record)?
                {
                    close.bindings = None;
                    true
                } else {
                    false
                }
            }
            _ => return Err(Error::InvalidArgs),
        };
        if !done {
            return Ok(false);
        }
        close.index += 1;
    }
    Ok(false)
}
fn cursor(stage: &mut u8, index: &mut usize, total: usize) -> Result<bool, Error> {
    if !(1..=4).contains(stage) || *index > total {
        return Err(Error::InvalidArgs);
    }
    if *stage == 4 {
        return Ok(false);
    }
    while *index == total {
        *stage += 1;
        *index = 0;
        if *stage == 4 {
            return Ok(false);
        }
    }
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_and_completed_scope_scan_never_indexes_an_absent_record() {
        let (mut stage, mut index) = (1, 0);
        assert_eq!(cursor(&mut stage, &mut index, 0), Ok(false));
        assert_eq!(stage, 4);
        assert_eq!(cursor(&mut stage, &mut index, 0), Ok(false));
        let (mut stage, mut index) = (1, 2);
        assert_eq!(cursor(&mut stage, &mut index, 2), Ok(true));
        assert_eq!((stage, index), (2, 0));
        index = 2;
        assert_eq!(cursor(&mut stage, &mut index, 2), Ok(true));
        assert_eq!((stage, index), (3, 0));
        index = 2;
        assert_eq!(cursor(&mut stage, &mut index, 2), Ok(false));
        assert_eq!(stage, 4);
    }
    #[test]
    fn corrupt_scope_scan_cannot_claim_completion() {
        for (mut stage, mut index) in [(0, 0), (5, 0), (1, 3)] {
            assert_eq!(cursor(&mut stage, &mut index, 2), Err(Error::InvalidArgs));
        }
    }
}
