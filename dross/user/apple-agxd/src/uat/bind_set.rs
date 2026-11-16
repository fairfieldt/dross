// SPDX-License-Identifier: GPL-2.0-or-later
//! Pure desired application-bind planning. The Backend holds its global serial
//! operation gate from validation through staged removal/addition/final proof.
use super::*;

#[cfg(test)]
#[path = "bind_set_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DesiredBind {
    pub backing: BackingId,
    pub request: MapRequest,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BindRange {
    pub address: u64,
    pub bytes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreservedBind {
    pub mapping: MappingId,
    pub address: u64,
    pub bytes: u64,
}
struct Current {
    /// Its row in the ledger's bindings, which never move, so a later check finds it without a search.
    row: usize,
    mapping: MappingId,
    backing: BackingId,
    runs: Vec<PteRun>,
}
struct Wanted {
    bind: DesiredBind,
    /// The backing's row in the client ledger, so validate and verify check it without a search.
    backing_row: usize,
    runs: Vec<PteRun>,
}
/// No hardware state is changed by constructing or dropping this ticket.
/// A failed partial commit must be retained by the Backend as Unknown; Drop is
/// not rollback, a completion proof, or authorization to release a BO.
#[must_use = "validate under the serial-operation gate before first mutation"]
pub(crate) struct BindSet {
    vm: VmId,
    revision: u64,
    current: Vec<Current>,
    current_runs: Vec<PteRun>,
    wanted: Vec<Wanted>,
    wanted_runs: Vec<PteRun>,
    preserved: Vec<PreservedBind>,
    removals: Vec<BindRange>,
    additions: Vec<DesiredBind>,
    /// Every backing's row when prepared (`backing_rows`), for finding a binding's backing without a search.
    backing_rows: Vec<(BackingId, usize)>,
}
impl BindSet {
    pub fn vm(&self) -> VmId {
        self.vm
    }
    pub fn preserved(&self) -> &[PreservedBind] {
        &self.preserved
    }
    pub fn removals(&self) -> &[BindRange] {
        &self.removals
    }
    pub fn additions(&self) -> &[DesiredBind] {
        &self.additions
    }
    pub fn is_unchanged(&self) -> bool {
        self.removals.is_empty() && self.additions.is_empty()
    }
}

fn copy_runs(runs: &[PteRun]) -> Result<Vec<PteRun>, Error> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(runs.len())
        .map_err(|_| Error::NoMemory)?;
    result.extend_from_slice(runs);
    Ok(result)
}
fn push_preserved(
    output: &mut Vec<PreservedBind>,
    mapping: MappingId,
    start: u64,
    end: u64,
) -> Result<(), Error> {
    if start == end {
        return Ok(());
    }
    output.try_reserve(1).map_err(|_| Error::NoMemory)?;
    output.push(PreservedBind {
        mapping,
        address: start,
        bytes: end - start,
    });
    Ok(())
}
/// Equal physical/protection intervals can be retained even when a full-set
/// client operation split an old mapping. Repeated-page versus linear mappings
/// intersect in at most one page when their physical slopes differ.
fn same_interval(old: PteRun, new: PteRun, start: u64, end: u64) -> Option<(u64, u64)> {
    if old.protection != new.protection || old.attr != new.attr {
        return None;
    }
    let a = old.physical_at(start - old.address.raw());
    let b = new.physical_at(start - new.address.raw());
    if old.repeat == new.repeat {
        return (a == b).then_some((start, end));
    }
    let delta = if old.repeat {
        a.checked_sub(b)?
    } else {
        b.checked_sub(a)?
    };
    (delta < end - start && delta % PAGE == 0).then_some((start + delta, start + delta + PAGE))
}
fn sliced(bind: DesiredBind, start: u64, end: u64) -> Result<DesiredBind, Error> {
    let mut request = bind.request;
    if start < request.address || end > request.address + request.bytes || start >= end {
        return Err(Error::OutOfRange);
    }
    if !request.single_page {
        request.offset = request
            .offset
            .checked_add(start - request.address)
            .ok_or(Error::OutOfRange)?;
    }
    request.address = start;
    request.bytes = end - start;
    Ok(DesiredBind { request, ..bind })
}
fn plan_diff(
    current: &[Current],
    wanted: &[Wanted],
) -> Result<(Vec<PreservedBind>, Vec<BindRange>, Vec<DesiredBind>), Error> {
    let mut preserved = Vec::<PreservedBind>::new();
    for old in current {
        for old_run in &old.runs {
            for new in wanted.iter().filter(|new| new.bind.backing == old.backing) {
                for new_run in &new.runs {
                    let start = old_run.address.raw().max(new_run.address.raw());
                    let end = (old_run.address.raw() + old_run.bytes)
                        .min(new_run.address.raw() + new_run.bytes);
                    if start < end {
                        if let Some((start, end)) = same_interval(*old_run, *new_run, start, end) {
                            push_preserved(&mut preserved, old.mapping, start, end)?;
                        }
                    }
                }
            }
        }
    }
    preserved.sort_unstable_by_key(|range| range.address);
    for pair in preserved.windows(2) {
        if pair[0].address + pair[0].bytes > pair[1].address {
            return Err(Error::AccessDenied);
        }
    }
    let mut removed = Vec::<BindRange>::new();
    for old in current {
        for run in &old.runs {
            let mut at = run.address.raw();
            let end = at + run.bytes;
            for kept in &preserved {
                let start = kept.address.max(run.address.raw());
                let stop = (kept.address + kept.bytes).min(end);
                if start >= stop {
                    continue;
                }
                if at < start {
                    removed.try_reserve(1).map_err(|_| Error::NoMemory)?;
                    removed.push(BindRange {
                        address: at,
                        bytes: start - at,
                    });
                }
                at = stop;
            }
            if at < end {
                removed.try_reserve(1).map_err(|_| Error::NoMemory)?;
                removed.push(BindRange {
                    address: at,
                    bytes: end - at,
                });
            }
        }
    }
    removed.sort_unstable_by_key(|range| range.address);
    let mut removals = Vec::<BindRange>::new();
    removals
        .try_reserve_exact(removed.len())
        .map_err(|_| Error::NoMemory)?;
    for range in removed {
        if let Some(last) = removals.last_mut() {
            if last.address + last.bytes > range.address {
                return Err(Error::AccessDenied);
            }
            if last.address + last.bytes == range.address {
                last.bytes += range.bytes;
                continue;
            }
        }
        removals.push(range);
    }
    let mut additions = Vec::new();
    for new in wanted {
        let mut at = new.bind.request.address;
        let end = at + new.bind.request.bytes;
        for kept in &preserved {
            let start = kept.address.max(new.bind.request.address);
            let stop = (kept.address + kept.bytes).min(end);
            if start >= stop {
                continue;
            }
            if at < start {
                additions.try_reserve(1).map_err(|_| Error::NoMemory)?;
                additions.push(sliced(new.bind, at, start)?);
            }
            at = stop;
        }
        if at < end {
            additions.try_reserve(1).map_err(|_| Error::NoMemory)?;
            additions.push(sliced(new.bind, at, end)?);
        }
    }
    Ok((preserved, removals, additions))
}

impl Uat {
    /// `rows` is a `backing_rows` index, possibly older than the ledger: a row that no longer holds the backing
    /// falls back to a search.
    fn application_binding(
        &self,
        binding: &Binding,
        vm: VmId,
        rows: &[(BackingId, usize)],
    ) -> bool {
        binding.realm == Realm::Vm(vm)
            && Self::backing_row(rows, binding.backing)
                .ok()
                .and_then(|row| self.clients.backings.get(row))
                .filter(|backing| backing.id == binding.backing)
                .or_else(|| self.clients.backing(binding.backing).ok())
                .is_some_and(|backing| !backing.owner_only)
    }
    fn verify_application_leaves(&self, vm: VmId, runs: &[PteRun]) -> Result<(), Error> {
        let state = self.clients.vm(vm)?;
        if !runs.is_empty() {
            self.tables.verify_runs(runs, state.lower)?;
        }
        // The reserved kernel half and dummy page are deliberately excluded.
        for (start, end) in [(PAGE, state.config.start), (state.config.end, UNKNOWN_PAGE)] {
            if start < end {
                self.tables.check_range_ledger(
                    protocol(PageRange::new(protocol(GpuVa::new(start))?, end - start))?,
                    runs,
                    state.lower,
                )?;
            }
        }
        Ok(())
    }
    /// Validate the complete proposed set and snapshot the installed ledger
    /// before any begin_unmap or table write. No runtime/firmware operation runs.
    pub(crate) fn prepare_bind_set(
        &self,
        vm: VmId,
        desired: &[DesiredBind],
    ) -> Result<BindSet, Error> {
        self.healthy()?;
        self.clients.realm_available(Realm::Vm(vm))?;
        let state = self.clients.vm(vm)?;
        let mut wanted = Vec::new();
        let mut wanted_runs = Vec::new();
        wanted
            .try_reserve_exact(desired.len())
            .map_err(|_| Error::NoMemory)?;
        let rows = self.backing_rows()?;
        for bind in desired {
            state
                .config
                .application_range(bind.request.address, bind.request.bytes)?;
            let backing_row = Self::backing_row(&rows, bind.backing)?;
            self.ordinary_memory_at(backing_row, bind.backing)?;
            let backing = &self.clients.backings[backing_row];
            if backing.owner_only {
                return Err(Error::AccessDenied);
            }
            let runs = runs_for(
                &backing.spans,
                backing.bytes,
                bind.request.address,
                bind.request.offset,
                bind.request.bytes,
                bind.request.single_page,
                bind.request.access.protection(),
                MemoryAttr::Shared,
            )?;
            wanted_runs
                .try_reserve(runs.len())
                .map_err(|_| Error::NoMemory)?;
            wanted_runs.extend_from_slice(&runs);
            wanted.push(Wanted {
                bind: *bind,
                backing_row,
                runs,
            });
        }
        wanted.sort_unstable_by_key(|wanted| wanted.bind.request.address);
        if wanted.windows(2).any(|pair| {
            pair[0].bind.request.address + pair[0].bind.request.bytes > pair[1].bind.request.address
        }) {
            return Err(Error::InvalidArgs);
        }
        wanted_runs.sort_unstable_by_key(|run| run.address.raw());
        let mut current = Vec::new();
        let mut current_runs = Vec::new();
        for (row, binding) in self
            .clients
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| self.application_binding(binding, vm, &rows))
        {
            if binding.uncertain {
                return Err(Error::Busy);
            }
            if binding.runs.is_empty() {
                continue;
            }
            self.ordinary_memory_at(Self::backing_row(&rows, binding.backing)?, binding.backing)?;
            let runs = copy_runs(&binding.runs)?;
            current_runs
                .try_reserve(runs.len())
                .map_err(|_| Error::NoMemory)?;
            current_runs.extend_from_slice(&runs);
            current.try_reserve(1).map_err(|_| Error::NoMemory)?;
            current.push(Current {
                row,
                mapping: binding.id,
                backing: binding.backing,
                runs,
            });
        }
        // The leaf proof looks runs up by address.
        current_runs.sort_unstable_by_key(|run| run.address.raw());
        self.verify_application_leaves(vm, &current_runs)?;
        let (preserved, removals, additions) = plan_diff(&current, &wanted)?;
        Ok(BindSet {
            vm,
            revision: state.revision,
            current,
            current_runs,
            wanted,
            wanted_runs,
            preserved,
            removals,
            additions,
            backing_rows: rows,
        })
    }
    /// Call immediately before the first mutation while retaining the Backend's
    /// global serial-operation gate through all stages. No allocations or writes.
    pub(crate) fn validate_bind_set(&self, plan: &BindSet) -> Result<(), Error> {
        self.healthy()?;
        self.clients.realm_available(Realm::Vm(plan.vm))?;
        self.clients.idle(Realm::Vm(plan.vm))?;
        if self.clients.vm(plan.vm)?.revision != plan.revision {
            return Err(Error::Busy);
        }
        for wanted in &plan.wanted {
            self.ordinary_memory_at(wanted.backing_row, wanted.bind.backing)?;
        }
        let count = self
            .clients
            .bindings
            .iter()
            .filter(|binding| {
                self.application_binding(binding, plan.vm, &plan.backing_rows)
                    && !binding.runs.is_empty()
            })
            .count();
        if count != plan.current.len() {
            return Err(Error::Busy);
        }
        for expected in &plan.current {
            let actual = self
                .clients
                .bindings
                .get(expected.row)
                .filter(|binding| binding.id == expected.mapping)
                .ok_or(Error::Busy)?;
            if !self.application_binding(actual, plan.vm, &plan.backing_rows)
                || actual.uncertain
                || actual.backing != expected.backing
                || actual.runs != expected.runs
            {
                return Err(Error::Busy);
            }
        }
        self.verify_application_leaves(plan.vm, &plan.current_runs)
    }
    /// After the serialized planned removals/additions, prove the whole target
    /// application VA set before returning a service completion. No allocation.
    pub(crate) fn verify_bind_set(&self, plan: &BindSet) -> Result<(), Error> {
        self.healthy()?;
        self.clients.realm_available(Realm::Vm(plan.vm))?;
        self.clients.idle(Realm::Vm(plan.vm))?;
        for wanted in &plan.wanted {
            self.ordinary_memory_at(wanted.backing_row, wanted.bind.backing)?;
        }
        for actual in self.clients.bindings.iter().filter(|binding| {
            self.application_binding(binding, plan.vm, &plan.backing_rows)
                && !binding.runs.is_empty()
        }) {
            if actual.uncertain {
                return Err(Error::Busy);
            }
            for run in &actual.runs {
                let mut at = run.address.raw();
                let end = at + run.bytes;
                while at < end {
                    // Wanted is sorted by address and disjoint (prepare_bind_set).
                    let wanted = plan
                        .wanted
                        .get(plan.wanted.partition_point(|wanted| {
                            wanted.bind.request.address + wanted.bind.request.bytes <= at
                        }))
                        .filter(|wanted| at >= wanted.bind.request.address)
                        .ok_or(Error::AccessDenied)?;
                    if wanted.bind.backing != actual.backing {
                        return Err(Error::AccessDenied);
                    }
                    at = end.min(wanted.bind.request.address + wanted.bind.request.bytes);
                }
            }
        }
        self.verify_application_leaves(plan.vm, &plan.wanted_runs)
    }
}
