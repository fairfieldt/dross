//! Capability operations used by native supervisors. No Unix syscall numbers,
//! descriptors, credentials or executable interpretation enter this module.
use super::*;
fn words(p: &Process, ptr: u64, count: usize) -> Result<Vec<u64>, Error> {
    Ok(copy_in(p, ptr, (count * 8) as u64)?
        .chunks_exact(8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .collect())
}
fn output(p: &Process, ptr: u64, words: &[u64]) -> R {
    copy_out(
        p,
        ptr,
        &words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<_>>(),
    )?;
    Ok(0)
}
pub(super) fn dispatch(
    p: &Arc<Process>,
    incoming: &mut IncomingHandles,
    n: u64,
    a: [u64; 6],
) -> Option<R> {
    if !(77..=92).contains(&n)
        && !(95..=101).contains(&n)
        && !(105..=107).contains(&n)
        && !(156..=158).contains(&n)
        && n != sys::LOG_READ_RECORD
        && n != sys::TRACE_MARK
        && n != sys::TRACE_READ
        && n != sys::SYSTEM_TELEMETRY
    {
        return None;
    }
    Some(run(p, incoming, n, a))
}
fn run(p: &Arc<Process>, incoming: &mut IncomingHandles, n: u64, a: [u64; 6]) -> R {
    match n {
        sys::PROCESS_ACCOUNT => {
            let process = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::SIGNAL
            )?;
            // Only a job strictly below the caller's own: not its own, one above it, or one it shares with others
            // (processes spawned into one account), which SIGNAL on one of them must not reach.
            if !process.account.below(&p.account) {
                return Err(Error::AccessDenied);
            }
            // To end or count its job, not to charge memory to it.
            incoming.one(Entry::with_rights(Object::Account(process.account.clone()), rights::READ | rights::SIGNAL | rights::DUPLICATE))
        }
        sys::ACCOUNT_TERMINATE => {
            let account = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Account,
                rights::SIGNAL
            )?;
            // Only a job strictly below the caller's own, as for PROCESS_ACCOUNT.
            if !account.below(&p.account) {
                return Err(Error::AccessDenied);
            }
            // Closed first, so a member in the middle of starting a process or a thread can't outrun the kill.
            account.close();
            let processes = crate::process::within_account(&account)?;
            for process in &processes {
                process.kill(a[1] as i64);
            }
            Ok(processes.len() as u64)
        }
        sys::ACCOUNT_PROCESSES => {
            let account = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Account,
                rights::READ
            )?;
            Ok(crate::process::within_account(&account)?.len() as u64)
        }
        sys::PROCESS_BARRIER => {
            let _target = get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,Process,rights::SIGNAL)?;
            crate::barrier::synchronize()?;
            Ok(0)
        }

        sys::EXECUTION_READ => {
            let snapshot = get_obj!(p.handles.lock(), u32::try_from(a[0]).map_err(|_| Error::BadHandle)?, Execution, rights::READ)?;
            let start = usize::try_from(a[1]).map_err(|_| Error::OutOfRange)?;
            let length = usize::try_from(a[3]).map_err(|_| Error::OutOfRange)?;
            let end = start.checked_add(length).filter(|&end| end <= snapshot.bytes().len()).ok_or(Error::OutOfRange)?;
            copy_out(p,a[2],&snapshot.bytes()[start..end])?;
            Ok(a[3])
        }
        sys::PROCESS_ICACHE => {
            let process = get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,Process,rights::EXECUTE|rights::MAP)?;
            if a[3] != 0 || a[4] != 0 || a[5] != 0 { return Err(Error::InvalidArgs); }
            process.aspace.sync_icache(a[1],a[2])?;
            Ok(0)
        }

        sys::SYSTEM_TELEMETRY => {
            use dross_abi::telemetry::{HEADER_BYTES, Header, MAX_BYTES, SYSTEM_SLOT, TASK_BYTES};
            let resource = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::READ
            )?;
            resource.check(Kind::System, SYSTEM_SLOT, 1)?;
            if a[3..] != [0; 3] || !(HEADER_BYTES as u64..=MAX_BYTES as u64).contains(&a[2]) {
                return Err(Error::InvalidArgs);
            }
            let cpus = crate::smp::online();
            let busy_ns = (0..cpus)
                .map(|cpu| time::ticks_to_ns(sched::sample_busy_ticks(cpu as usize)))
                .sum();
            let at_ns = time::now_ns();
            let (tasks, truncated) = crate::process::telemetry_tasks((a[2] as usize - HEADER_BYTES) / TASK_BYTES)?;
            let header = Header {
                at_ns,
                busy_ns,
                total_ram: mem::total_bytes(),
                free_ram: mem::free_bytes(),
                cpus,
                truncated,
            };
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(HEADER_BYTES + tasks.len() * TASK_BYTES).map_err(|_| Error::NoMemory)?;
            bytes.extend_from_slice(&header.encode());
            for task in tasks {
                bytes.extend_from_slice(&task.telemetry().encode());
            }
            copy_out(p, a[1], &bytes)?;
            Ok(bytes.len() as u64)
        }
        sys::TASK_NEXT => {
            let system = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::READ
            )?;
            system.check(Kind::System, 0, 1)?;
            let Some(snapshot) = crate::process::snapshot_after(a[1]) else {
                return Ok(0);
            };
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(88).map_err(|_| Error::NoMemory)?;
            for word in [
                snapshot.pid,
                snapshot.threads,
                snapshot.cpu_ns,
                snapshot.started_ns,
                snapshot.virtual_bytes,
                snapshot.mapped_bytes,
                snapshot.runnable,
            ] {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes.extend_from_slice(&snapshot.name);
            copy_out(p, a[2], &bytes)?;
            Ok(snapshot.pid)
        }

        sys::PROCESS_SUPERVISOR => {
            let target = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::READ | rights::WRITE | rights::EXECUTE | rights::MAP | rights::SIGNAL
            )?;
            let endpoint = target.supervisor_endpoint().ok_or(Error::NotFound)?;
            insert(incoming, Object::Channel(endpoint))
        }
        sys::CHARGE_RELEASE => {
            let charge = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Charge,
                rights::WRITE
            )?;
            let mut charge = charge.lock();
            if a[1] > charge.amount() {
                return Err(Error::OutOfRange);
            }
            let part = charge.split(a[1]);
            drop(charge);
            drop(part);
            Ok(0)
        }
        sys::SYSTEM_CPU_TIME => {
            let system = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::READ
            )?;
            system.check(Kind::System, 0, 1)?;
            let cpu = usize::try_from(a[1]).map_err(|_| Error::InvalidArgs)?;
            if cpu >= crate::smp::online() as usize {
                return Err(Error::OutOfRange);
            }
            Ok(time::ticks_to_ns(sched::busy_ticks(cpu)))
        }
        sys::PROCESS_STOP_OTHERS => {
            let t = p.handles.lock();
            let target = get_obj!(
                t,
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::SIGNAL
            )?;
            let except = get_obj!(
                t,
                u32::try_from(a[1]).map_err(|_| Error::BadHandle)?,
                Thread,
                rights::READ
            )?;
            drop(t);
            if except
                .process
                .as_ref()
                .is_none_or(|owner| !Arc::ptr_eq(owner, &target))
            {
                return Err(Error::InvalidArgs);
            }
            target.kill_other_threads(&except);
            Ok(0)
        }
        sys::MEM_READ | sys::MEM_WRITE => {
            if a[3] > dross_abi::personality::MAX_COPY as u64 {
                return Err(Error::InvalidArgs);
            }
            let write = n == sys::MEM_WRITE;
            let memory = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Memory,
                if write { rights::WRITE } else { rights::READ }
            )?;
            let mut bytes = if write {
                copy_in(p, a[2], a[3])?
            } else {
                alloc::vec![0;a[3]as usize]
            };
            if write {
                memory.write_ram(a[1], &bytes)?;
            } else {
                memory.read(a[1], &mut bytes)?;
                copy_out(p, a[2], &bytes)?;
            }
            Ok(a[3])
        }
        sys::OBJECT_INFO => {
            let t = p.handles.lock();
            let e = t.get(u32::try_from(a[0]).map_err(|_| Error::BadHandle)?)?;
            let (kind, size, flags) = match &e.object {
                Object::Memory(m) => (
                    1,
                    m.size(),
                    u64::from(m.writable() && e.rights & rights::WRITE != 0)
                        | (u64::from(m.is_ram()) << 2)
                        // Pager-backed: a fault there is a failed read (SIGBUS); demand-zero memory reads as zeroes.
                        | (u64::from(m.has_pager()) << 1)
                        | (u64::from(m.is_immutable()) << 3)
                        // Its pager has gone: stores here reach no file (fsd's run that served it crashed).
                        | (u64::from(m.pager_gone()) << 4),
                ),
                Object::Channel(_) => (2, 0, 0),
                Object::Notification(_) => (3, 0, 0),
                Object::Process(_) => (4, 0, 0),
                Object::Thread(_) => (5, 0, 0),
                Object::Execution(_) => (6, 4096, 0),
                Object::Charge(c) => (7, c.lock().amount(), 0),
                Object::Resource(r) => (
                    8,
                    r.size,
                    match r.kind {
                        Kind::System => 1,
                        Kind::Physical => 2,
                        Kind::IoPort => 3,
                        Kind::Irq => 4,
                        Kind::Iommu => 5,
                        Kind::PhysicalDma => 6,
                        Kind::SocDma => 7,
                        Kind::PrivateDma => 8,
                        Kind::DeviceMaintenance => 9,
                        Kind::DeviceTimestamp => 10,
                        Kind::AudioCutoff => 11,
                        Kind::SioAdmacDeny => 12,
                        Kind::PcieColdDeny => 13,
                        Kind::GpuZapAuth => 14,
                        Kind::PlatformPower => 15,
                        Kind::MssStart => 16,
                        Kind::AdspInventory => 18,
                        Kind::AdspPrepare => 20,
                        Kind::AdspStart => 21,
                        Kind::QcomKeyWait => 27, // 22 and 23 were PMIC resources.
                        Kind::Gsi => 24,
                        Kind::SecureFirmware => 25,
                        Kind::QcomIpc => 26,
                        Kind::BtUart => 29,
                        Kind::CpuPerformance => 30,
                    },
                ),
                _ => (0, 0, 0),
            };
            let (aux, aux1) = match &e.object {
                Object::Channel(c) => (c.signals().bits(), 0),
                Object::Notification(n) => (
                    n.signals.bits(),
                    if e.rights & rights::WAIT != 0 {
                        n.pending_bits()
                    } else {
                        0
                    },
                ),
                Object::Resource(r) => (0, r.base),
                _ => (0, 0),
            };
            let r = e.rights;
            drop(t);
            output(p, a[1], &[kind, r as u64, size, flags, aux, aux1])
        }
        sys::ACCOUNT_RESERVE => {
            let account = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Account,
                rights::WRITE
            )?;
            let charge = account.reserve(a[1])?;
            insert(incoming, Object::Charge(Arc::new(spin::Mutex::new(charge))))
        }
        sys::CHARGE_SPLIT => {
            let charge = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Charge,
                rights::WRITE
            )?;
            let mut charge = charge.lock();
            if a[1] > charge.amount() {
                return Err(Error::OutOfRange);
            }
            let part = charge.split(a[1]);
            drop(charge);
            insert(incoming, Object::Charge(Arc::new(spin::Mutex::new(part))))
        }
        sys::MEM_SLICE => {
            let t = p.handles.lock();
            let e = t.get(u32::try_from(a[0]).map_err(|_| Error::BadHandle)?)?;
            if e.rights & rights::MAP == 0 {
                return Err(Error::AccessDenied);
            }
            let Object::Memory(memory) = &e.object else {
                return Err(Error::WrongType);
            };
            let (memory, r) = (memory.clone(), e.rights);
            drop(t);
            incoming.one(Entry::with_rights(
                Object::Memory(Arc::new(Memory::sliced(memory, a[1], a[2])?)),
                r,
            ))
        }
        sys::MEM_COMPOSE => {
            let count = usize::try_from(a[1]).map_err(|_| Error::InvalidArgs)?;
            if count == 0 || count > 1024 {
                return Err(Error::InvalidArgs);
            }
            let ids = words(p, a[0], count)?;
            let t = p.handles.lock();
            let mut parts = Vec::new();
            parts
                .try_reserve_exact(count)
                .map_err(|_| Error::NoMemory)?;
            let mut allowed = rights::ALL;
            for id in ids {
                let e = t.get(u32::try_from(id).map_err(|_| Error::BadHandle)?)?;
                if e.rights & rights::MAP == 0 {
                    return Err(Error::AccessDenied);
                }
                let Object::Memory(m) = &e.object else {
                    return Err(Error::WrongType);
                };
                parts.push(m.clone());
                allowed &= e.rights;
            }
            let lease = if a[2] == 0 {
                None
            } else {
                Some(get_obj!(
                    t,
                    u32::try_from(a[2]).map_err(|_| Error::BadHandle)?,
                    Channel,
                    0
                )?)
            };
            drop(t);
            incoming.one(Entry::with_rights(
                Object::Memory(Arc::new(Memory::composed(parts, lease)?)),
                allowed,
            ))
        }
        sys::PROCESS_MAP_EXT => {
            let w = words(p, a[2], 6)?;
            let t = p.handles.lock();
            let target = get_obj!(
                t,
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::WRITE | rights::MAP
            )?;
            let e = t.get(u32::try_from(a[1]).map_err(|_| Error::BadHandle)?)?;
            let Object::Memory(m) = &e.object else {
                return Err(Error::WrongType);
            };
            let limit = (if e.rights & rights::READ != 0 {
                vm::READ
            } else {
                0
            }) | (if e.rights & rights::WRITE != 0 && m.writable() {
                vm::WRITE
            } else {
                0
            }) | (if e.rights & rights::EXECUTE != 0 {
                vm::EXECUTE
            } else {
                0
            });
            if e.rights & rights::MAP == 0 || w[4] & !limit != 0 || w[5] > 1 {
                return Err(Error::AccessDenied);
            }
            let (m, held) = (m.clone(), e.rights);
            drop(t);
            if w[3] & !(vm::READ | vm::WRITE | vm::EXECUTE | vm::INHERIT_SHARED) != 0 {
                return Err(Error::InvalidArgs);
            }
            crate::platform::owner::authorize_mapping(&target, &m, held)?;
            let _construction = target.construction()?;
            let flags = (w[3] & !vm::INHERIT_SHARED)
                | if w[3] & vm::INHERIT_SHARED != 0 {
                    crate::paging::FORK_SHARED
                } else {
                    0
                };
            if w[5] != 0 {
                target
                    .aspace
                    .map_replace_restricted(m, w[0], w[1], w[2], flags, w[4], held)
            } else {
                target
                    .aspace
                    .map_restricted(m, w[0], w[1], w[2], flags, w[4], held)
            }
        }
        sys::PROCESS_LOOKUP => {
            let t = p.handles.lock();
            let entry = t.get(u32::try_from(a[0]).map_err(|_| Error::BadHandle)?)?;
            if entry.rights & (rights::READ | rights::MAP) != (rights::READ | rights::MAP) {
                return Err(Error::AccessDenied);
            }
            let Object::Process(target) = &entry.object else {
                return Err(Error::WrongType);
            };
            let (target, authority) = (target.clone(), entry.rights);
            drop(t);
            // A process capability delegates its mapped range, not unrelated
            // bytes which happen to share the same backing object.
            let (memory, within_page, internal, rest, held) = super::mapping_window(&target, a[1])?;
            let flags = (internal & !crate::paging::FORK_SHARED)
                | if internal & crate::paging::FORK_SHARED != 0 {
                    vm::INHERIT_SHARED
                } else {
                    0
                };
            output(p, a[2], &[within_page, flags, rest])?;
            let r = rights::MAP
                | rights::TRANSFER
                | rights::DUPLICATE
                | if flags & vm::READ != 0 {
                    rights::READ
                } else {
                    0
                }
                | if flags & vm::WRITE != 0 && memory.writable() && authority & rights::WRITE != 0 {
                    rights::WRITE
                } else {
                    0
                }
                | if flags & vm::EXECUTE != 0 && authority & rights::EXECUTE != 0 {
                    rights::EXECUTE
                } else {
                    0
                };
            incoming.one(Entry::with_rights(Object::Memory(memory), r & held))
        }

        sys::PROCESS_READ | sys::PROCESS_WRITE => {
            if a[3] > dross_abi::personality::MAX_COPY as u64 {
                return Err(Error::InvalidArgs);
            }
            let write = n == sys::PROCESS_WRITE;
            let target = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                if write { rights::WRITE } else { rights::READ }
            )?;
            let mut bytes = if write {
                copy_in(p, a[2], a[3])?
            } else {
                alloc::vec![0;a[3]as usize]
            };
            target.aspace.copy_remote(a[1], &mut bytes, write)?;
            if !write {
                copy_out(p, a[2], &bytes)?;
            }
            Ok(a[3])
        }
        sys::PROCESS_HANDLE_INSERT => {
            let target = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::WRITE
            )?;
            if Arc::ptr_eq(&target, p) {
                return Err(Error::InvalidArgs);
            }
            let source_id = u32::try_from(a[1]).map_err(|_| Error::BadHandle)?;
            let transfer = |source: &mut crate::object::HandleTable,
                            destination: &mut crate::object::HandleTable|
             -> R {
                let entry = source.get(source_id)?.clone();
                entry.check_transfer()?;
                let id = destination.insert(entry)?;
                // Both tables stay locked through publication, so failure leaves
                // the source intact and success moves exactly this capability.
                source.remove(source_id)?;
                Ok(id as u64)
            };
            if Arc::as_ptr(p) < Arc::as_ptr(&target) {
                let mut source = p.handles.lock();
                let mut destination = target.handles.lock();
                transfer(&mut source, &mut destination)
            } else {
                let mut destination = target.handles.lock();
                let mut source = p.handles.lock();
                transfer(&mut source, &mut destination)
            }
        }
        sys::THREAD_INFO => {
            let thread = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Thread,
                rights::READ
            )?;
            output(
                p,
                a[1],
                &[
                    thread.tid as u64,
                    thread.cpu_index() as u64,
                    time::ticks_to_ns(thread.cpu_ticks.load(core::sync::atomic::Ordering::Relaxed)),
                    thread.tls.load(core::sync::atomic::Ordering::Relaxed),
                    thread.clear_tid.load(core::sync::atomic::Ordering::Relaxed),
                    thread.process.as_ref().map_or(0, |p| p.pid() as u64),
                ],
            )
        }
        sys::PROCESS_PARK | sys::PROCESS_WAKE => {
            let target = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::READ | rights::MAP
            )?;
            let r = if n == sys::PROCESS_WAKE {
                crate::park::wake(&target, a[1], a[2])
            } else {
                let cancel = if a[5] == 0 {
                    None
                } else {
                    Some(get_obj!(
                        p.handles.lock(),
                        u32::try_from(a[5]).map_err(|_| Error::BadHandle)?,
                        Notification,
                        rights::WAIT
                    )?)
                };
                let me: Arc<dyn sched::Waiter> = sched::current();
                if let Some(cancel) = &cancel {
                    cancel.poll(&me);
                }
                let result = crate::park::wait(
                    &target,
                    a[1],
                    a[2] as u32,
                    sched::deadline_from_ns(a[3]),
                    || a[4] != 0 && cancel.as_ref().is_some_and(|n| n.pending()),
                )
                .map(|_| 0);
                if let Some(cancel) = cancel {
                    cancel.unpoll(&me);
                }
                result
            };
            r.map_err(|e| match e {
                crate::park::ParkError::Changed => Error::Busy,
                crate::park::ParkError::TimedOut => Error::TimedOut,
                crate::park::ParkError::Interrupted => Error::ShouldWait,
                crate::park::ParkError::Killed => Error::PeerClosed,
                crate::park::ParkError::Fault => Error::OutOfRange,
                crate::park::ParkError::NoMemory => Error::NoMemory,
            })
        }
        sys::TRACE_MARK => {
            let word = |v: u64| u32::try_from(v).map_err(|_| Error::InvalidArgs);
            crate::trace_ring::mark(p.pid(), word(a[0])?, word(a[1])?, word(a[2])?, word(a[3])?);
            Ok(0)
        }
        sys::TRACE_READ => {
            let system = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::READ
            )?;
            system.check(Kind::System, 0, 1)?;
            let mut cursor = words(p, a[1], 1)?[0];
            let bytes = crate::trace_ring::read(&mut cursor, a[3] as usize);
            copy_out(p, a[2], &bytes)?;
            output(p, a[1], &[cursor])?;
            Ok(bytes.len() as u64)
        }
        sys::LOG_READ | sys::LOG_READ_RECORD | sys::SYSTEM_INFO => {
            let system = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::READ
            )?;
            system.check(Kind::System, 0, 1)?;
            if n == sys::SYSTEM_INFO {
                return output(
                    p,
                    a[1],
                    &[
                        mem::total_bytes(),
                        mem::free_bytes(),
                        crate::smp::online() as u64,
                        crate::time::boot_epoch(),
                    ],
                );
            }
            let mut cursor = words(p, a[1], 1)?[0];
            use crate::log_ring::Format;
            let format = if n == sys::LOG_READ_RECORD { Format::Native } else { Format::Kmsg };
            let bytes = crate::log_ring::read_record(&mut cursor, format, a[3] as usize)?;
            copy_out(p, a[2], &bytes)?;
            output(p, a[1], &[cursor])?;
            Ok(bytes.len() as u64)
        }
        sys::THREAD_SETTINGS => {
            let thread = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Thread,
                if a[1] == 4 { rights::READ } else { rights::WRITE }
            )?;
            match a[1] {
                0 => {
                    crate::arch::validate_tls(a[2])?;
                    sched::set_thread_tls(&thread, a[2]);
                }
                1 if a[2] >= dross_abi::USER_TOP => return Err(Error::OutOfRange),
                1 => thread
                    .clear_tid
                    .store(a[2], core::sync::atomic::Ordering::Relaxed),
                #[cfg(all(feature = "audit-test", target_arch = "x86_64"))]
                2 => return Ok(crate::interrupts::audit_nmi(&thread)),
                3 => sched::set_thread_affinity(&thread, a[2])?,
                4 => return Ok(sched::thread_affinity(&thread)),
                _ => return Err(Error::InvalidArgs),
            }
            Ok(0)
        }
        _ => Err(Error::BadSyscall),
    }
}
