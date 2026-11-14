// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use crate::uat::VmConfig;
use dross_abi::rights;
use dross_rt::owned::Memory;
use service::{Create, Decision, ObjectKind, PrepareFailure};

pub(super) fn prepare(
    h: &mut Hardware<'_>,
    realm: RealmId,
    recipe: Create<'_, Resource>,
) -> Result<Resource, PrepareFailure<Resource>> {
    h.live().map_err(|error| PrepareFailure {
        errno: errno(error),
        retained: None,
    })?;
    // A host-only BO grant need not stall behind another renderer. VM/queue/
    // timestamp preparation is serialized against actual device operations.
    if !matches!(recipe, Create::Bo { .. }) && (h.serial.is_some() || h.engine.exclusive_busy(None)) {
        return Err(PrepareFailure {
            errno: -16,
            retained: None,
        });
    }
    let resource = h.record(realm).map_err(|error| PrepareFailure {
        errno: errno(error),
        retained: None,
    })?;
    let result = (|| {
        match recipe {
            Create::Vm {
                kernel_start,
                kernel_end,
            } => {
                let config = VmConfig::new(kernel_start, kernel_end)?;
                match h.space.borrow_mut().create_vm_owned(config) {
                    Ok(id) => {
                        *resource.record.state.borrow_mut() = State::Vm(Vm {
                            id,
                            published: false,
                            retired: false,
                            uncertain: false,
                        })
                    }
                    Err(failure) => {
                        if let Some(id) = failure.vm {
                            *resource.record.state.borrow_mut() = State::Vm(Vm {
                                id,
                                published: false,
                                retired: false,
                                uncertain: true,
                            });
                        }
                        return Err(failure.error);
                    }
                }
            }
            Create::Bo { bytes, flags, vm } => {
                if flags & !3 != 0 || bytes == 0 || bytes % apple_agx_service::wire::GRANULE != 0 {
                    return Err(Error::InvalidArgs);
                }
                let private_vm = if flags & 2 != 0 {
                    let (_, vm) = vm.ok_or(Error::InvalidArgs)?;
                    Some(h.vm(realm, vm)?)
                } else {
                    if vm.is_some() {
                        return Err(Error::InvalidArgs);
                    }
                    None
                };
                *resource.record.charge.borrow_mut() =
                    Some(h.quota.reserve(realm.raw(), bytes).map_err(quota_error)?);
                let (raw, error) = match bo::Buffer::prepare(&mut bo::Native, h.dma, bytes) {
                    Ok(raw) => (raw, None),
                    Err(failure) => (failure.backing, Some(failure.error)),
                };
                *resource.record.state.borrow_mut() = State::Bo(Bo {
                    raw: Some(raw),
                    backing: None,
                    bytes,
                    private_vm,
                    uncertain: false,
                });
                if let Some(error) = error {
                    return Err(error);
                }
            }
            Create::BoImport {
                memory,
                offset,
                bytes,
                flags,
                vm,
            } => {
                if flags & !3 != 0 || bytes == 0 || bytes % apple_agx_service::wire::GRANULE != 0 {
                    return Err(Error::InvalidArgs);
                }
                let private_vm = if flags & 2 != 0 {
                    let (_, vm) = vm.ok_or(Error::InvalidArgs)?;
                    Some(h.vm(realm, vm)?)
                } else {
                    if vm.is_some() {
                        return Err(Error::InvalidArgs);
                    }
                    None
                };
                // The quota bounds what a client can pin, though its Memory was its own.
                *resource.record.charge.borrow_mut() =
                    Some(h.quota.reserve(realm.raw(), bytes).map_err(quota_error)?);
                // The BO keeps its own handle; the request's closes with the request.
                let own = sys::dup(
                    memory,
                    rights::READ
                        | rights::WRITE
                        | rights::MAP
                        | rights::DUPLICATE
                        | rights::TRANSFER,
                )?;
                let (raw, error) =
                    match bo::Buffer::import(&mut bo::Native, h.dma, own, offset, bytes) {
                        Ok(raw) => (raw, None),
                        Err(failure) => (failure.backing, Some(failure.error)),
                    };
                *resource.record.state.borrow_mut() = State::Bo(Bo {
                    raw: Some(raw),
                    backing: None,
                    bytes,
                    private_vm,
                    uncertain: false,
                });
                if let Some(error) = error {
                    return Err(error);
                }
            }
            Create::Queue {
                resource: vm,
                priority,
                usc_base,
                ..
            } => {
                if priority > 1 {
                    return Err(Error::AccessDenied);
                }
                let vm = h.vm(realm, vm)?;
                let queue =
                    execution::Queue::prepare(vm, priority as u8, h.generation()?, usc_base)?;
                *resource.record.state.borrow_mut() = State::Queue(Queue {
                    queue,
                    materialized: false,
                    retired: false,
                });
            }
            Create::Timestamp {
                resource: bo,
                offset,
                bytes,
                ..
            } => {
                let backing = h.backing(realm, bo, None)?;
                let size = h.space.borrow().backing_size(backing)?;
                if bytes == 0
                    || (offset | bytes) % 8 != 0
                    || offset.checked_add(bytes).is_none_or(|end| end > size)
                {
                    return Err(Error::InvalidArgs);
                }
                *resource.record.state.borrow_mut() = State::Timestamp(Timestamp {
                    backing,
                    offset,
                    bytes,
                    alias: None,
                    logical_address: None,
                    retired: false,
                    uncertain: false,
                });
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(resource),
        Err(error) => Err(PrepareFailure {
            errno: errno(error),
            retained: Some(resource),
        }),
    }
}

pub(super) fn commit(
    h: &mut Hardware<'_>,
    realm: RealmId,
    kind: ObjectKind,
    resource: &Resource,
) -> Decision {
    let record = match h.checked(realm, resource) {
        Ok(record) => record.clone(),
        Err(error) => return Decision::RejectedUnpublished(errno(error)),
    };
    let mut state = record.state.borrow_mut();
    match (&mut *state, kind) {
        (State::Vm(vm), ObjectKind::Vm) => {
            if vm.uncertain || vm.retired || vm.published {
                return Decision::Unknown(-5);
            }
            let result = h.space.borrow_mut().publish_vm(h.preflight, vm.id);
            match result {
                Ok(()) => {
                    vm.published = true;
                    Decision::Committed
                }
                Err(error) => {
                    vm.uncertain = true;
                    h.failed = Some(error);
                    Decision::Unknown(errno(error))
                }
            }
        }
        (State::Bo(bo), ObjectKind::Bo) => {
            let Some(raw) = bo.raw.take() else {
                return Decision::RejectedUnpublished(-22);
            };
            match h.space.borrow_mut().import_bo(raw) {
                Ok(id) => {
                    bo.backing = Some(id);
                    Decision::Committed
                }
                Err(failure) => {
                    bo.raw = Some(failure.backing);
                    Decision::RejectedUnpublished(errno(failure.error))
                }
            }
        }
        (State::Queue(queue), ObjectKind::Queue) => {
            if h.serial.is_some() {
                return Decision::RejectedUnpublished(-16);
            }
            match h.engine.materialize_queue(&queue.queue) {
                Ok(execution::Progress::Complete) => {
                    queue.materialized = true;
                    Decision::Committed
                }
                // The Engine contract guarantees Pending is only known Busy
                // before any allocation/publication for a fresh queue.
                Ok(execution::Progress::Pending) => Decision::RejectedUnpublished(-16),
                Err(failure) => {
                    let (error, unknown) = h.failure(failure);
                    if unknown {
                        Decision::Unknown(errno(error))
                    } else {
                        Decision::RejectedUnpublished(errno(error))
                    }
                }
            }
        }
        (State::Timestamp(timestamp), ObjectKind::Timestamp) => {
            let page = apple_agx_service::wire::GRANULE;
            let start = timestamp.offset & !(page - 1);
            let end = match timestamp
                .offset
                .checked_add(timestamp.bytes)
                .and_then(|n| n.checked_add(page - 1))
            {
                Some(end) => end & !(page - 1),
                None => return Decision::RejectedUnpublished(-22),
            };
            let result = h
                .space
                .borrow_mut()
                .map_timestamp(timestamp.backing, start, end - start);
            match result {
                Ok(alias) => {
                    timestamp.logical_address = Some(alias.address + timestamp.offset - start);
                    timestamp.alias = Some(alias);
                    Decision::Committed
                }
                Err(error) => {
                    timestamp.uncertain = true;
                    h.failed = Some(error);
                    Decision::Unknown(errno(error))
                }
            }
        }
        _ => Decision::RejectedUnpublished(-22),
    }
}

pub(super) fn release(
    h: &mut Hardware<'_>,
    realm: RealmId,
    resource: &Resource,
    unpublished: bool,
) -> Result<(), Error> {
    if resource.record.realm != realm {
        return Err(Error::AccessDenied);
    }
    if matches!(*resource.record.state.borrow(), State::Released) {
        return Ok(());
    }
    let record = h.checked(realm, resource)?.clone();
    {
        let mut state = record.state.borrow_mut();
        match &mut *state {
            State::Vacant => {}
            State::Vm(vm) => {
                if vm.uncertain || unpublished && vm.published {
                    return Err(Error::AccessDenied);
                }
                if !vm.retired {
                    if !unpublished {
                        return Err(Error::Busy);
                    }
                    h.space.borrow_mut().retire_vm(h.preflight, vm.id)?;
                    vm.retired = true;
                }
            }
            State::Bo(bo) => {
                if bo.uncertain {
                    return Err(Error::Busy);
                }
                if let Some(raw) = bo.raw.as_mut() {
                    if unpublished {
                        raw.rollback_unpublished(&mut bo::Native)?;
                    } else {
                        raw.owner_release_after_quiescence(&mut bo::Native)?;
                    }
                    bo.raw.take();
                }
                if let Some(backing) = bo.backing {
                    h.space.borrow_mut().release_backing(backing)?;
                    bo.backing = None;
                }
            }
            State::Queue(queue) => {
                if queue.materialized && !queue.retired {
                    return Err(Error::Busy);
                }
            }
            State::Timestamp(timestamp) => {
                if timestamp.uncertain || timestamp.alias.is_some() && !timestamp.retired {
                    return Err(Error::Busy);
                }
            }
            State::Released => return Ok(()),
        }
    }
    h.released(&record)
}

pub(super) fn memory(
    h: &mut Hardware<'_>,
    realm: RealmId,
    resource: &Resource,
) -> Result<Memory, Error> {
    let backing = h.backing(realm, resource, None)?;
    let original = h.space.borrow().ordinary_memory(backing)?;
    let duplicate = sys::dup(
        original,
        rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
    )?;
    // SAFETY: UAT only stores the actual verified ordinary Memory composition;
    // HANDLE_DUP returns a fresh unique slot and never a physical authority.
    Ok(unsafe { Memory::from_raw(duplicate) })
}
