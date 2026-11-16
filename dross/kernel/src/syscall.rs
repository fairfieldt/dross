//! System call entry and dispatch (the interface is `dross-abi`).

use alloc::sync::Arc;
use alloc::vec::Vec;
use dross_abi::{Error, MSG_BYTES, MSG_HANDLES, dma, rights, sys, vm};

use crate::iommu::Domain;
use crate::ipc::{ChannelEnd, Message, Notification, ReadError};
use crate::irq::Interrupt;
use crate::memory::Memory;
use crate::object::{Entry, Object, get_obj};
use crate::park::ParkError;
use crate::process::{self, Process};
use crate::resource::Kind;
use crate::sched::{self, WaitError};
use crate::{mem, println, time};

mod task;
mod mss;
mod wlfw;
#[cfg(target_arch="aarch64")]mod rmtfs;

type R = Result<u64, Error>;

fn wait_err(e: WaitError) -> Error {
    match e {
        WaitError::TimedOut => Error::TimedOut,
        // The thread leaves on the way out of the kernel.
        WaitError::Killed => Error::PeerClosed,
    }
}

fn copy_in(p: &Process, ptr: u64, len: u64) -> Result<Vec<u8>, Error> {
    if len > MSG_BYTES as u64 * 16 {
        return Err(Error::InvalidArgs);
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut v = Vec::new();
    v.try_reserve_exact(len as usize)
        .map_err(|_| Error::NoMemory)?;
    v.resize(len as usize, 0);
    // SAFETY: with_user checked the range is mapped readable while the lock is held.
    p.aspace.with_user(ptr, len, false, |src| unsafe {
        core::ptr::copy_nonoverlapping(src, v.as_mut_ptr(), len as usize)
    })?;
    Ok(v)
}

fn copy_out(p: &Process, ptr: u64, data: &[u8]) -> Result<(), Error> {
    if data.is_empty() {
        return Ok(());
    }
    // SAFETY: with_user checked the range is mapped writable while the lock is held.
    p.aspace
        .with_user(ptr, data.len() as u64, true, |dst| unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len())
        })
}

/// Reserved slots cannot be stolen by another thread while creation or receive
/// blocks. Every error releases unused identities without allocating rollback.
struct IncomingHandles {
    process: Arc<Process>,
    token: u64,
    ids: [u32; MSG_HANDLES],
}
impl IncomingHandles {
    fn new(process: Arc<Process>, count: usize) -> Result<Self, Error> {
        let (token, ids) = if count == 0 {
            (0, [0; MSG_HANDLES])
        } else {
            process.handles.lock().reserve_handles(count)?
        };
        Ok(Self {
            process,
            token,
            ids,
        })
    }
    fn publish(&mut self, entries: impl IntoIterator<Item = Entry>) -> Result<(), Error> {
        let mut table = self.process.handles.lock();
        if self
            .ids
            .iter()
            .filter(|&&id| id != 0)
            .any(|&id| !table.reserved(id, self.token))
        {
            return Err(Error::PeerClosed);
        }
        for entry in entries {
            let id = self
                .ids
                .iter_mut()
                .find(|id| **id != 0)
                .expect("reserved receive capacity");
            assert!(
                table
                    .finish_transfer(*id, self.token, Some(entry))
                    .is_none()
            );
            *id = 0;
        }
        Ok(())
    }
    fn one(&mut self, entry: Entry) -> Result<u64, Error> {
        let id = self
            .ids
            .iter()
            .find(|&&id| id != 0)
            .copied()
            .ok_or(Error::NoResources)?;
        self.publish(core::iter::once(entry))?;
        Ok(id as u64)
    }
    /// Complete the actual held guard after install, while the handle table is
    /// still locked. Another thread cannot observe a guessed output identity
    /// between publication and rollback if final qualification fails.
    fn one_guarded(&mut self, entry: Entry, complete: impl FnOnce() -> Result<(), Error>) -> R {
        let index = self.ids.iter().position(|&id| id != 0).ok_or(Error::NoResources)?;
        let id = self.ids[index];
        let mut table = self.process.handles.lock();
        if !table.reserved(id, self.token) { return Err(Error::PeerClosed); }
        assert!(table.finish_transfer(id, self.token, Some(entry)).is_none());
        self.ids[index] = 0;
        if let Err(error) = complete() {
            let closed = table.remove(id);
            drop(table); drop(closed);
            return Err(error);
        }
        Ok(id as u64)
    }
    /// Atomic fixed publisher input consumption and output install. Rights and
    /// distinct input identities were validated before reservation/effects.
    #[cfg(target_arch="aarch64")]
    fn one_guarded_consuming(&mut self,entry:Entry,inputs:&mut rmtfs::ReservedInputs,complete:impl FnOnce()->Result<(),Error>)->R{
        let index=self.ids.iter().position(|h|*h!=0).ok_or(Error::NoResources)?;let id=self.ids[index];
        let mut table=self.process.handles.lock();
        if !inputs.belongs(&self.process)||!table.reserved(id,self.token)||!inputs.valid(&table){return Err(Error::PeerClosed)}
        assert!(table.finish_transfer(id,self.token,Some(entry)).is_none());self.ids[index]=0;
        inputs.consume_locked(&mut table);
        if let Err(error)=complete(){
            inputs.restore_consumed_locked(&mut table);let closed=table.remove(id);drop(table);drop(closed);return Err(error)
        }
        inputs.consumed();drop(table);Ok(id as u64)
    }

}
impl Drop for IncomingHandles {
    fn drop(&mut self) {
        if self.ids.iter().all(|&id| id == 0) {
            return;
        }
        let mut table = self.process.handles.lock();
        for &id in self.ids.iter().filter(|&&id| id != 0) {
            assert!(table.finish_transfer(id, self.token, None).is_none());
        }
        table.compact();
    }
}
fn insert(incoming: &mut IncomingHandles, object: Object) -> R {
    incoming.one(Entry::new(object))
}

fn publish_dma_allocation(
    incoming: &mut IncomingHandles,
    allocation: crate::physical_dma::Allocation,
    output: impl FnOnce(u64) -> Result<(), Error>,
) -> R {
    output(allocation.physical())?;
    let handle = incoming.one(Entry::with_rights(Object::Memory(allocation.memory()),
        rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER))?;
    allocation.commit();
    Ok(handle)
}

fn dma_buffer(p: &Arc<Process>, incoming: &mut IncomingHandles, a: [u64; 6]) -> R {
    let resource = get_obj!(p.handles.lock(), a[0] as u32, Resource, rights::WRITE)?;
    if resource.kind == Kind::PrivateDma {
        // Exact nonzero allocation custody only. The platform's grant is an
        // explicit physical-address trust decision, not hardware isolation.
        let domain = resource.private_dma_domain()?;
        return match a[1] {
            dma::private::ALLOCATE_16K => {
                let allocation = crate::physical_dma::allocate_private(domain, a[2], p.account.clone())?;
                publish_dma_allocation(incoming, allocation, |physical| copy_out(p, a[3], &physical.to_le_bytes()))
            }
            dma::private::RECLAIM => {
                let memory = get_obj!(p.handles.lock(), a[2] as u32, Memory, rights::WRITE)?;
                crate::physical_dma::reclaim_private(domain, &memory).map(|_| 0)
            }
            dma::private::RECLAIM_DOMAIN => crate::physical_dma::reclaim_private_domain(domain),
            dma::private::IMPORT => {
                // The owner must hold the Memory with write access: the device may write it.
                let memory = get_obj!(p.handles.lock(), a[2] as u32, Memory, rights::READ | rights::WRITE)?;
                if !memory.writable() || a[4] < memory.size() / dma::private::GRANULE {
                    return Err(Error::InvalidArgs);
                }
                let granules = crate::physical_dma::import_private(domain, memory.clone())?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(granules.len() * 8).map_err(|_| Error::NoMemory)?;
                granules.iter().for_each(|g| bytes.extend_from_slice(&g.to_le_bytes()));
                if let Err(error) = copy_out(p, a[3], &bytes) {
                    let _ = crate::physical_dma::reclaim_private(domain, &memory);
                    return Err(error);
                }
                Ok(granules.len() as u64)
            }
            _ => Err(Error::InvalidArgs),
        };
    }
    // Keep root0's existing board gate, below-4GiB allocation and pin pool.
    if !crate::physical_dma::supported() { return Err(Error::NotSupported); }
    resource.check(Kind::PhysicalDma, 0, 1)?;
    match a[1] {
        dma::physical::ALLOCATE => {
            let allocation = crate::physical_dma::allocate(a[2])?;
            publish_dma_allocation(incoming, allocation, |physical| copy_out(p, a[3], &physical.to_le_bytes()))
        }
        dma::physical::RECLAIM => {
            let memory = get_obj!(p.handles.lock(), a[2] as u32, Memory, rights::WRITE)?;
            crate::physical_dma::reclaim(&memory).map(|_| 0)
        }
        _ => Err(Error::InvalidArgs),
    }
}

fn device_translation_invalidate(
    p: &Arc<Process>,
    a: [u64; 6],
    invalidate: impl FnOnce(u64) -> Result<(), Error>,
) -> R {
    let resource = get_obj!(p.handles.lock(), u32::try_from(a[0]).map_err(|_| Error::BadHandle)?, Resource, rights::WRITE)?;
    let scope = resource.device_maintenance_scope()?;
    if a[1..].iter().any(|&operand| operand != 0) { return Err(Error::InvalidArgs); }
    invalidate(scope).map(|_| 0)
}

fn device_timestamp(
    p: &Arc<Process>,
    a: [u64; 6],
    read: impl FnOnce(u64) -> R,
) -> R {
    let resource = get_obj!(p.handles.lock(), u32::try_from(a[0]).map_err(|_| Error::BadHandle)?, Resource, rights::READ)?;
    let scope = resource.device_timestamp_scope()?;
    if a[1..].iter().any(|&operand| operand != 0) { return Err(Error::InvalidArgs); }
    read(scope)
}

fn authenticate_zap(p:&Arc<Process>,a:[u64;6],run:impl FnOnce(&crate::resource::Resource,Arc<Memory>)->Result<(),Error>)->R{
    let handles=p.handles.lock();
    let authority=get_obj!(handles,u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,Resource,rights::WRITE)?;
    if authority.kind!=Kind::GpuZapAuth{return Err(Error::WrongType);}
    if authority.base!=13||authority.size!=1{return Err(Error::AccessDenied);}
    if a[2..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
    let input=handles.get(u32::try_from(a[1]).map_err(|_|Error::BadHandle)?)?;
    let Object::Memory(image)=&input.object else{return Err(Error::WrongType);};
    if input.rights&rights::READ==0||input.rights&rights::WRITE!=0||!image.is_immutable()||image.writable(){return Err(Error::AccessDenied);}
    let image=image.clone();drop(handles);run(&authority,image).map(|_|0)
}

#[cfg(feature = "audit-test")]
pub(crate) fn audit_private_dma_publication() {
    use crate::{account::Account, resource::Resource};
    // Both a rejected physical-address output and canceled handle publication
    // must remove the pin and backing charge, with no device-visible fallback.
    for cancel in [false, true] {
        let account = Account::new(1 << 20);
        let p = Process::new_in("private-dma-publication", account.clone()).unwrap();
        let mut incoming = IncomingHandles::new(p.clone(), 1).unwrap();
        let allocation = crate::physical_dma::allocate_private(1, dma::private::GRANULE, account.clone()).unwrap();
        let weak = Arc::downgrade(&allocation.memory());
        let result = publish_dma_allocation(&mut incoming, allocation, |physical| {
            if cancel {
                // Model process exit canceling the reserved output identity
                // after the output stage but before the handle can publish.
                let dropped = p.handles.lock().clear();
                drop(dropped);
                Ok(())
            } else {
                copy_out(&p, 0, &physical.to_le_bytes())
            }
        });
        assert!(result.is_err());
        if cancel { assert_eq!(result, Err(Error::PeerClosed)); }
        assert!(weak.upgrade().is_none());
        assert_eq!(crate::physical_dma::reclaim_private_domain(1), Ok(0));
        drop(incoming);
        drop(p);
        assert_eq!(account.stats()[0], 0);
    }
    // Duplicate exact-scope capabilities have the same authority, while a
    // different scope can neither reclaim one allocation nor drain the domain.
    let account = Account::new(1 << 20);
    let p = Process::new_in("private-dma-scope", account.clone()).unwrap();
    let resource = |domain| Arc::new(Resource { kind: Kind::PrivateDma, base: domain, size: 1 });
    let a = resource(1);
    let resource_a = p.handles.lock().insert(Entry::new(Object::Resource(a.clone()))).unwrap();
    let duplicate_a = p.handles.lock().insert(Entry::new(Object::Resource(a))).unwrap();
    let resource_b = p.handles.lock().insert(Entry::new(Object::Resource(resource(2)))).unwrap();
    let read_only = p.handles.lock().insert(Entry::with_rights(Object::Resource(resource(1)), rights::READ)).unwrap();
    let allocation = crate::physical_dma::allocate_private(1, dma::private::GRANULE, account.clone()).unwrap();
    let memory = allocation.memory();
    let weak = Arc::downgrade(&memory);
    let memory_handle = p.handles.lock().insert(Entry::new(Object::Memory(memory))).unwrap();
    allocation.commit();
    let mut incoming = IncomingHandles::new(p.clone(), 0).unwrap();
    assert_eq!(dma_buffer(&p, &mut incoming, [read_only as u64, dma::private::RECLAIM_DOMAIN, 0, 0, 0, 0]), Err(Error::AccessDenied));
    assert_eq!(dma_buffer(&p, &mut incoming, [resource_b as u64, dma::private::RECLAIM, memory_handle as u64, 0, 0, 0]), Err(Error::AccessDenied));
    assert_eq!(dma_buffer(&p, &mut incoming, [resource_b as u64, dma::private::RECLAIM_DOMAIN, 0, 0, 0, 0]), Ok(0));
    assert_eq!(dma_buffer(&p, &mut incoming, [duplicate_a as u64, dma::private::RECLAIM, memory_handle as u64, 0, 0, 0]), Ok(0));
    assert_eq!(dma_buffer(&p, &mut incoming, [resource_a as u64, dma::private::RECLAIM_DOMAIN, 0, 0, 0, 0]), Ok(0));
    let dropped = p.handles.lock().clear();
    drop(dropped);
    drop(incoming);
    drop(p);
    assert!(weak.upgrade().is_none());
    assert_eq!(account.stats()[0], 0);
    crate::println!("dma: private output/publication rollback and exact-scope authority passed");
}

#[cfg(feature = "audit-test")]
pub(crate) fn audit_device_maintenance() {
    use crate::{account::Account, resource::Resource};
    let account = Account::new(1 << 20);
    let p = Process::new_in("device-maintenance-authority", account.clone()).unwrap();
    let scope = |kind, base, size, access| p.handles.lock().insert(Entry::with_rights(
        Object::Resource(Arc::new(Resource { kind, base, size })), access)).unwrap() as u64;
    let valid = scope(Kind::DeviceMaintenance, 0x8112, 1, rights::WRITE);
    let private = scope(Kind::PrivateDma, 0x8112, 1, rights::WRITE);
    let read_only = scope(Kind::DeviceMaintenance, 0x8112, 1, rights::READ);
    let zero = scope(Kind::DeviceMaintenance, 0, 1, rights::WRITE);
    let broad = scope(Kind::DeviceMaintenance, 0x8112, 2, rights::WRITE);
    for (handle, error) in [(private, Error::WrongType), (read_only, Error::AccessDenied),
        (zero, Error::AccessDenied), (broad, Error::AccessDenied)] {
        assert_eq!(device_translation_invalidate(&p, [handle, 0, 0, 0, 0, 0], |_| panic!("unauthorized maintenance")), Err(error));
    }
    for index in 1..6 {
        let mut operands = [valid, 0, 0, 0, 0, 0];
        operands[index] = 1;
        assert_eq!(device_translation_invalidate(&p, operands, |_| panic!("arbitrary maintenance operand")), Err(Error::InvalidArgs));
    }
    let mut called = false;
    assert_eq!(device_translation_invalidate(&p, [valid, 0, 0, 0, 0, 0], |id| {
        assert_eq!(id, 0x8112);
        called = true;
        Ok(())
    }), Ok(0));
    assert!(called);
    // This scope is never issued by a platform. No instruction is executed,
    // including on a CPU that does not implement the Apple outer-shareable path.
    assert_eq!(crate::platform::device_translation_invalidate(u64::MAX), Err(Error::NotSupported));
    let dropped = p.handles.lock().clear();
    drop(dropped);
    drop(p);
    assert_eq!(account.stats()[0], 0);
    crate::println!("device maintenance: exact-scope authority and fixed operands passed");
}

#[cfg(feature = "audit-test")]
pub(crate) fn audit_device_timestamp() {
    use crate::{account::Account, resource::Resource};
    let account = Account::new(1 << 20);
    let p = Process::new_in("device-timestamp-authority", account.clone()).unwrap();
    let singleton = Arc::new(Resource { kind: Kind::DeviceTimestamp, base: 0x8112, size: 1 });
    let valid = p.handles.lock().insert(Entry::with_rights(Object::Resource(singleton.clone()), rights::READ)).unwrap() as u64;
    let alias = p.handles.lock().insert(Entry::with_rights(Object::Resource(singleton), rights::READ)).unwrap() as u64;
    let scope = |kind, base, size, access| p.handles.lock().insert(Entry::with_rights(
        Object::Resource(Arc::new(Resource { kind, base, size })), access)).unwrap() as u64;
    let private = scope(Kind::PrivateDma, 0x8112, 1, rights::READ);
    let maintenance = scope(Kind::DeviceMaintenance, 0x8112, 1, rights::READ | rights::WRITE);
    let write_only = scope(Kind::DeviceTimestamp, 0x8112, 1, rights::WRITE);
    let zero = scope(Kind::DeviceTimestamp, 0, 1, rights::READ);
    let wrong = scope(Kind::DeviceTimestamp, 0x8113, 1, rights::READ);
    let broad = scope(Kind::DeviceTimestamp, 0x8112, 2, rights::READ);
    let empty = scope(Kind::DeviceTimestamp, 0x8112, 0, rights::READ);
    let wrong_object = p.handles.lock().insert(Entry::with_rights(
        Object::Notification(Arc::new(Notification::new().unwrap())), rights::READ)).unwrap() as u64;
    for (handle, error) in [(0, Error::BadHandle), (valid | (1 << 32), Error::BadHandle),
        (private, Error::WrongType), (maintenance, Error::WrongType), (wrong_object, Error::WrongType),
        (write_only, Error::AccessDenied), (zero, Error::AccessDenied), (wrong, Error::AccessDenied),
        (broad, Error::AccessDenied), (empty, Error::AccessDenied)] {
        assert_eq!(device_timestamp(&p, [handle, 0, 0, 0, 0, 0], |_| panic!("unauthorized counter read")), Err(error));
    }
    for index in 1..6 {
        let mut operands = [valid, 0, 0, 0, 0, 0];
        operands[index] = 1;
        assert_eq!(device_timestamp(&p, operands, |_| panic!("arbitrary timestamp operand")), Err(Error::InvalidArgs));
    }
    let mut calls = 0;
    for handle in [valid, alias] {
        // This closure checks only authority/return-value dispatch, not an
        // emulated device timer. Actual hardware reads use the platform hook.
        assert_eq!(device_timestamp(&p, [handle, 0, 0, 0, 0, 0], |id| {
            assert_eq!(id, 0x8112);
            calls += 1;
            Ok(u64::MAX)
        }), Ok(u64::MAX));
    }
    assert_eq!(calls, 2);
    for error in [Error::NotSupported, Error::OutOfRange] {
        assert_eq!(device_timestamp(&p, [valid, 0, 0, 0, 0, 0], |_| Err(error)), Err(error));
    }
    // No platform issues this scope, so the real backend must reject it before
    // executing a physical-counter instruction on any supported architecture.
    assert_eq!(crate::platform::device_timestamp(u64::MAX), Err(Error::NotSupported));
    // Boot audits run before platform capsules are issued. Even an otherwise
    // exact test capability cannot read a device counter without that gate.
    assert_eq!(device_timestamp(&p, [valid, 0, 0, 0, 0, 0], crate::platform::device_timestamp), Err(Error::NotSupported));
    crate::platform::device_timestamp::audit_math();
    let dropped = p.handles.lock().clear();
    drop(dropped);
    drop(p);
    assert_eq!(account.stats()[0], 0);
    crate::println!("device timestamp: readonly exact-scope authority, fixed operands and checked 24MHz nanoseconds passed");
}

fn startup(p: &Process, ptr: u64) -> Result<Option<dross_abi::task::StartupActions>, Error> {
    if ptr == 0 {
        return Ok(None);
    }
    let bytes = copy_in(p, ptr, 32)?;
    let mut w = [0; 4];
    for (word, raw) in w.iter_mut().zip(bytes.chunks_exact(8)) {
        *word = u64::from_le_bytes(raw.try_into().unwrap());
    }
    Ok(Some(dross_abi::task::StartupActions {
        exit_word: w[0],
        parent_tid: w[1],
        child_tid: w[2],
        flags: w[3],
    }))
}

/// Work before every return to user mode: system calls, traps, and a new thread's first entry. A thread can be killed
/// while it waits for the CPU, where a kill neither wakes nor interrupts it, so check again after every switch.
pub(crate) fn complete() {
    #[cfg(all(feature="cold-progress-fixture",target_arch="aarch64"))]
    crate::board::pcie_dma::progress_fixture::complete();
    crate::memory::retirement_start_runtime();
    loop {
        crate::ipc::reap_deferred();
        crate::mem::reap_stack_tables();
        crate::heap::reap_deferred();
        // No existing locks span the finite Pages completion barrier. Recheck
        // killed/preemption state afterwards, since its windows may schedule.
        crate::memory::retirement_finish();
        let me = sched::current();
        if me.killed() {
            drop(me);
            sched::exit_current();
        }
        drop(me);
        if !sched::preempt_point() {
            sched::load_changed_tls();
            return;
        }
    }
}

/// The mapping at `addr` in `p`, as a handle may delegate it: its bytes from the page holding `addr` to the
/// mapping's end (not the rest of the object behind it), `addr`'s offset in that window, the mapping's flags, the
/// bytes from `addr` to the mapping's end, and the rights of the handle it was mapped with.
fn mapping_window(p: &Process, addr: u64) -> Result<(Arc<Memory>, u64, u64, u64, u32), Error> {
    let (memory, offset, flags, rest, held) = p.aspace.lookup_mapping(addr).ok_or(Error::NotFound)?;
    let within_page = offset % 4096;
    let size = rest.checked_add(within_page).ok_or(Error::OutOfRange)?;
    let window = Memory::window(memory, offset - within_page, size)?;
    Ok((window, within_page, flags, rest, held))
}

/// Copies for a forwarded call's stopped caller, with the authority of its reply channel.
fn personality_copy(p: &Arc<Process>, a: [u64; 6], write: bool) -> R {
    if a[3] > dross_abi::personality::MAX_COPY as u64 {
        return Err(Error::InvalidArgs);
    }
    let reply = get_obj!(p.handles.lock(), a[0] as u32, Channel, rights::WRITE)?;
    let caller = reply.caller()?;
    let mut bytes = if write {
        copy_in(p, a[2], a[3])?
    } else {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(a[3] as usize).map_err(|_| Error::NoMemory)?;
        bytes.resize(a[3] as usize, 0);
        bytes
    };
    caller.aspace.copy_resident(a[1], &mut bytes, write)?;
    if !write {
        copy_out(p, a[2], &bytes)?;
    }
    Ok(a[3])
}

/// A service worker's one system call between forwarded calls that need nothing else.
fn personality_next(p: &Arc<Process>, a: [u64; 6]) -> R {
    use dross_abi::personality as wire;
    let service = get_obj!(p.handles.lock(), a[0] as u32, Channel, rights::READ)?;
    if a[1] != 0 {
        let mut table = p.handles.lock();
        let reply = get_obj!(table, a[1] as u32, Channel, rights::WRITE)?;
        let entry = table.remove(a[1] as u32)?;
        table.compact();
        drop(table);
        // The caller may have been killed meanwhile: then no one is waiting.
        let _ = reply.write(Message::new(wire::header(wire::COMPLETE, a[2], 0, 0).to_vec(), Vec::new()));
        drop(reply);
        crate::ipc::closing(&entry);
        drop(entry);
    }
    let (max_bytes, max_handles) = (a[4] as u32 as usize, ((a[4] >> 32) as usize).min(MSG_HANDLES));
    // Reserved only now: a failure from here on leaves the call above finished.
    let incoming = IncomingHandles::new(p.clone(), max_handles)?;
    let m = loop {
        match service.read(max_bytes, max_handles, u64::MAX) {
            Ok(m) => break m,
            Err(ReadError::Wait(e)) => return Err(wait_err(e)),
            Err(ReadError::PeerClosed) => return Err(Error::PeerClosed),
            // Too large to be a request, and it must not block the ones behind it.
            Err(ReadError::TooSmall(..)) => drop(service.read(MSG_BYTES, MSG_HANDLES, 0)),
        }
    };
    let (nb, nh) = (m.bytes.len(), m.handles.len());
    let mut ids = [0u8; MSG_HANDLES * 4];
    for (out, id) in ids.chunks_exact_mut(4).zip(incoming.ids.iter()).take(nh) {
        out.copy_from_slice(&id.to_le_bytes());
    }
    if let Err(error) = copy_out(p, a[3], &m.bytes).and_then(|_| copy_out(p, a[5], &ids[..nh * 4])) {
        service.unread(m, true);
        return Err(error);
    }
    if m.forwarded {
        if let Some(Object::Channel(reply)) = m.handles.first().map(|e| &e.object) {
            reply.accept();
        }
    }
    let forwarded = if m.forwarded { wire::NEXT_FORWARDED } else { 0 };
    let mut incoming = incoming;
    incoming.publish(m.handles)?;
    Ok(nb as u64 | (nh as u64) << 32 | forwarded)
}

/// Close completion waits for a fixed actuator's low/closed transition. The
/// handle is already gone even if hardware failed; never restore uncertainty.
pub(crate) fn close_handle(p:&Arc<Process>,h:u32)->R{
    let e={let mut table=p.handles.lock();table.remove(h)?};
    let cutoff=crate::platform::audio_cutoff_handle_closed(p,h,&e);
    crate::platform::sio_admac_deny_handle_closed(p,h,&e);
    crate::platform::pmgr_handle_closed(p,h,&e);
    crate::platform::pcie_cold_deny_handle_closed(p,h,&e);
    #[cfg(target_arch="aarch64")]
    if let Object::Domain(d)=&e.object { d.close_for(p); }
    // Optional sparse-table allocation/copy cannot precede the fixed low hook.
    p.handles.lock().compact();
    crate::ipc::closing(&e);let collected=crate::ipc::collected(&e);drop(e);crate::ipc::closed(collected);
    cutoff.map(|_|0)
}
fn pcie_cold_deny(p:&Arc<Process>,a:[u64;6])->R{
    let h=u32::try_from(a[0]).map_err(|_|Error::BadHandle)?;
    use dross_abi::pcie_cold_deny as cold;
    crate::platform::pcie_cold_deny_progress(p,h,a[1],a[2],a[4],cold::PROGRESS_SYSCALL_ENTRY,cold::PROGRESS_PENDING);
    let result=crate::platform::pcie_cold_deny_request(p,h,a[1],a[2],a[3],a[4],a[5]);
    crate::platform::pcie_cold_deny_progress(p,h,a[1],a[2],a[4],cold::PROGRESS_SYSCALL_RETURN,
        result.map_or_else(|error|error as i64 as u16,|_|cold::PROGRESS_SUCCESS));
    result
}
fn sio_admac_deny(p:&Arc<Process>,a:[u64;6])->R{
    use dross_abi::sio_admac_deny as op;
    crate::platform::sio_admac_deny_home()?;
    let h=u32::try_from(a[0]).map_err(|_|Error::BadHandle)?;
    if a[5]!=0{return Err(Error::InvalidArgs)}
    if a[1]==op::QUERY{
        if a[4]!=op::Snapshot::BYTES as u64{return Err(Error::InvalidArgs)}
        let s=crate::platform::sio_admac_deny_query(p,h,a[2])?;
        copy_out(p,a[3],&s.encode())?;return Ok(s.phase)
    }
    if a[3]!=0||a[4]!=0||!matches!(a[1],op::CLAIM|op::ADVANCE){return Err(Error::InvalidArgs)}
    crate::platform::sio_admac_deny_request(p,h,a[1],a[2])
}
fn audio_cutoff(p:&Arc<Process>,a:[u64;6])->R{
    use dross_abi::audio_cutoff as op;
    // Wrong-CPU work cannot queue at the Gate, including QUERY/REVOKE. Copying
    // and handle/process locks below also remain outside the actuator Gate.
    crate::platform::audio_cutoff_home()?;
    let h=u32::try_from(a[0]).map_err(|_|Error::BadHandle)?;
    if a[5]!=0{return Err(Error::InvalidArgs)}
    if a[1]==op::QUERY{
        if a[4]!=op::Snapshot::BYTES as u64{return Err(Error::InvalidArgs)}
        let s=crate::platform::audio_cutoff_query(p,h,a[2])?;
        copy_out(p,a[3],&s.encode())?;return Ok(s.generation)
    }
    let feedback=if a[1]==op::RENEW{
        if a[4]!=op::Feedback::BYTES as u64{return Err(Error::InvalidArgs)}
        Some(op::Feedback::decode(&copy_in(p,a[3],a[4])?).ok_or(Error::InvalidArgs)?)
    }else{
        if a[3]!=0||a[4]!=0{return Err(Error::InvalidArgs)}None
    };
    if !matches!(a[1],op::CLAIM|op::BEGIN_MUTED_INIT|op::RENEW|op::REVOKE|op::LOW_CHECK|op::FIXTURE_RUN|op::FIXTURE_ARM_HIGH_CLOSE|op::FIXTURE_REPORT_HIGH_CLOSE){return Err(Error::InvalidArgs)}
    crate::platform::audio_cutoff_request(p,h,a[1],a[2],feedback)
}
// Two calls given one number would otherwise only be a warning, and one of them would quietly stop working.
#[deny(unreachable_patterns)]
pub(crate) fn dispatch(n: u64, a: [u64; 6]) -> R {
    // Cached cold diagnostics cannot queue behind a scheduler lock before
    // reaching their own nonwaiting principal/slot authentication.
    let p = if n == sys::PCIE_COLD_DENY && matches!(a[1],
        dross_abi::pcie_cold_deny::PROGRESS | dross_abi::pcie_cold_deny::PROGRESS_LOG) {
        sched::try_current_process_nonblocking()?.ok_or(Error::AccessDenied)?
    } else {
        sched::current_process()
    };
    let outputs = match n {
        sys::CHANNEL_CREATE => 2,
        sys::CHANNEL_READ => (a[4] as usize).min(MSG_HANDLES),
        sys::UNIX_IMAGE
        | sys::MEM_CREATE_PAGED
        | sys::THREAD_START
        | sys::THREAD_CREATE
        | sys::TIMER_CREATE
        | sys::EVENT_QUEUE_CREATE
        | sys::ACCOUNT_CREATE
        | sys::ACCOUNT_CHILD
        | sys::PROCESS_ACCOUNT
        | sys::MEM_CREATE
        | sys::MEM_CREATE_IN
        | sys::MEM_PHYSICAL
        | sys::VM_MEMORY
        | sys::SPAWN
        | sys::SPAWN_NATIVE_SUPERVISED
        | sys::SPAWN_LINUX
        | sys::SPAWN_LINUX_IN
        | sys::PROCESS_SUPERVISOR
        | sys::ACCOUNT_RESERVE
        | sys::CHARGE_SPLIT
        | sys::MEM_SLICE
        | sys::MEM_COMPOSE
        | sys::PROCESS_LOOKUP
        | sys::PROCESS_CREATE
        | sys::PROCESS_START
        | sys::PROCESS_START_CONTEXT
        | sys::PROCESS_START_SNAPSHOT
        | sys::SPAWN_LINUX_SERVED
        | sys::HANDLE_DUP
        | sys::NOTIFY_CREATE
        | sys::RESOURCE_SUB
        | sys::IRQ_MSI
        | sys::IRQ_BIND
        | sys::DMA_DOMAIN_CREATE
        | sys::DMA_MEMORY_NC_CREATE
        | sys::PLATFORM_POWER_ACQUIRE | sys::WLFW_DISCOVER | sys::ADSP_INVENTORY
        | sys::RMTFS_PUBLISHER_BIND | sys::RMTFS_BACKING_SEAL | sys::ADSP_PREPARE | sys::ADSP_START
        | sys::MEM_SEAL_FIRMWARE => 1,
        sys::DMA_BUFFER if matches!(a[1], dma::physical::ALLOCATE | dma::private::ALLOCATE_16K) => 1,
        _ => 0,
    };
    let mut incoming = IncomingHandles::new(p.clone(), outputs)?;
    if let Some(result) = task::dispatch(&p, &mut incoming, n, a) {
        return result;
    }
    if matches!(n, sys::PERSONALITY_REGISTER | sys::SYSTEM_RESET) {
        let t = p.handles.lock();
        let resource = get_obj!(
            t,
            u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
            Resource,
            rights::WRITE
        )?;
        resource.check(Kind::System, 0, 1)?;
        if n == sys::SYSTEM_RESET {
            drop(t);
            // a[1]: the reason (`dross_abi::restart`). One this machine can't carry restarts nothing.
            crate::power::set_restart_reason(a[1])?;
            #[cfg(feature = "apple-restart-qualification")]
            crate::power::reset();
            #[cfg(not(feature = "apple-restart-qualification"))]
            {
                crate::log_ring::flush();
                crate::power::reset();
            }
        }
        let endpoint = get_obj!(
            t,
            u32::try_from(a[1]).map_err(|_| Error::BadHandle)?,
            Channel,
            rights::READ | rights::WRITE
        )?;
        drop(t);
        return crate::supervisor::register(endpoint, resource).map(|_| 0);
    }
    if matches!(
        n,
        sys::UNIX_MOUNT | sys::UNIX_NET_REGISTER | sys::UNIX_IMAGE
    ) {
        if let Some(endpoint) = crate::supervisor::service() {
            // Before the table's lock: a copy can wait for a pager.
            let path = match n {
                sys::UNIX_IMAGE => copy_in(&p, a[1], a[2])?,
                sys::UNIX_MOUNT => copy_in(&p, a[2], a[3])?,
                _ => Vec::new(),
            };
            let t = p.handles.lock();
            let resource = get_obj!(
                t,
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::WRITE
            )?;
            resource.check(Kind::System, 0, 1)?;
            let mut handles = Vec::new();
            let number = if n == sys::UNIX_IMAGE {
                dross_abi::personality::IMAGE
            } else {
                let entry = t
                    .get(u32::try_from(a[1]).map_err(|_| Error::BadHandle)?)?
                    .clone();
                if entry.rights & (rights::READ | rights::WRITE | rights::TRANSFER)
                    != (rights::READ | rights::WRITE | rights::TRANSFER)
                {
                    return Err(Error::AccessDenied);
                }
                if !matches!(entry.object, Object::Channel(_)) {
                    return Err(Error::WrongType);
                }
                handles.push(entry);
                if n == sys::UNIX_MOUNT {
                    dross_abi::personality::MOUNT
                } else {
                    dross_abi::personality::NET_REGISTER
                }
            };
            drop(t);
            let mut reply = crate::supervisor::adapter(
                &endpoint,
                number,
                [path.len() as u64, 0, 0, 0, 0, 0],
                &path,
                handles,
            )?;
            let status = crate::supervisor::adapter_status(&reply)?;
            if status != 0 {
                return Err(Error::from_status(status).unwrap_or(Error::NoResources));
            }
            return if n == sys::UNIX_IMAGE {
                let entry = reply.handles.pop().ok_or(Error::InvalidArgs)?;
                if !matches!(entry.object, Object::Memory(_)) {
                    return Err(Error::WrongType);
                }
                // a[3], if set: where the file's exact length goes (the memory is whole pages); u64::MAX when the
                // Unix server does not say.
                if a[3] != 0 {
                    let length = reply.bytes.get(8..16).map_or(u64::MAX, |b| u64::from_le_bytes(b.try_into().unwrap()));
                    copy_out(&p, a[3], &length.to_le_bytes())?;
                }
                incoming.one(entry)
            } else {
                Ok(0)
            };
        }
    }
    if n == sys::HANDLE_FD {
        let endpoint = p.supervisor.lock().clone();
        if let Some(endpoint) = endpoint {
            let t = p.handles.lock();
            let entry = t
                .get(u32::try_from(a[0]).map_err(|_| Error::BadHandle)?)?
                .clone();
            let held = entry.rights;
            drop(t);
            // The object is delegated through this typed adapter; the receiver
            // gets exactly the held rights, never a widened copy.
            let reply = crate::supervisor::adapter(
                &endpoint,
                dross_abi::personality::HANDLE_FD,
                [
                    held as u64,
                    p.pid() as u64,
                    sched::current().tid as u64,
                    0,
                    0,
                    0,
                ],
                &[],
                alloc::vec![
                    entry,
                    Entry::new(Object::Process(p.clone())),
                    Entry::new(Object::Thread(sched::current())),
                    // The adapter funds the caller's work from it and keeps a copy (unixd duplicates it); never ends a job with it.
                    Entry::with_rights(Object::Account(p.account.clone()), rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE)
                ],
            )?;
            let status = crate::supervisor::adapter_status(&reply)?;
            return if status < 0 {
                Err(Error::NoResources)
            } else {
                Ok(status as u64)
            };
        }
    }

    match n {
        sys::IRQ_BIND => {
            let t=p.handles.lock();
            let resource=get_obj!(t,a[0] as u32,Resource,rights::WRITE)?;
            let notification=get_obj!(t,a[2] as u32,Notification,rights::SIGNAL)?;
            drop(t);
            if !crate::irq::WIRED { return Err(Error::NotSupported); }
            resource.check(crate::irq::WIRED_KIND,a[1],1)?;
            let (source,cpu)=(u32::try_from(a[1]).map_err(|_|Error::InvalidArgs)?,u32::try_from(a[4]).map_err(|_|Error::InvalidArgs)?);
            // x86: a[5] says how the line signals (irq.rs FLAG_*); elsewhere it must be zero.
            #[cfg(target_arch="x86_64")]
            let irq=Interrupt::bind(source,cpu,notification,a[3],a[5])?;
            #[cfg(not(target_arch="x86_64"))]
            let irq={ if a[5]!=0 { return Err(Error::InvalidArgs); } Interrupt::bind(source,cpu,notification,a[3])? };
            insert(&mut incoming,Object::Interrupt(Arc::new(irq)))
        }
        sys::IRQ_ACK => {
            let irq=get_obj!(p.handles.lock(),a[0] as u32,Interrupt,rights::WRITE)?;
            if !crate::irq::WIRED { return Err(Error::NotSupported); }
            irq.ack();Ok(0)
        }
        sys::MEM_CREATE_PAGED => {
            let pager = get_obj!(p.handles.lock(), a[1] as u32, Channel, rights::WRITE)?;
            let m = Memory::paged(a[0], pager, a[2], crate::account::current())?;
            insert(&mut incoming, Object::Memory(Arc::new(m)))
        }
        sys::MEM_SUPPLY => {
            let m = get_obj!(p.handles.lock(), a[0] as u32, Memory, rights::WRITE)?;
            if a[2] == 0 {
                return m.supply_failed(a[1]).map(|_| 0);
            }
            // Frames first: taking them can reclaim memory, not under the address space's lock.
            let frames = Memory::supply_frames(a[3])?;
            p.aspace
                .with_user(a[2], a[3], false, |source| {
                    m.supply(a[1], source, a[3], &frames)
                })?
                .map(|_| 0)
        }
        sys::RANDOM => {
            if a[1] > MSG_BYTES as u64 {
                return Err(Error::InvalidArgs);
            }
            let mut bytes = alloc::vec![0; a[1] as usize];
            crate::random::fill(&mut bytes).map_err(|_| Error::ShouldWait)?;
            let result = copy_out(&p, a[0], &bytes).map(|_| a[1]);
            crate::random::erase(&mut bytes);
            result
        }
        sys::THREAD_START => {
            let cpu = if a[2] == u64::MAX {
                sched::ANY_CPU
            } else {
                u32::try_from(a[2]).map_err(|_| Error::InvalidArgs)?
            };
            if cpu != sched::ANY_CPU && cpu >= crate::smp::online() {
                return Err(Error::InvalidArgs);
            }
            let thread = sched::spawn_owned(p.clone(), cpu, a[0], a[1], a[3])?;
            insert(&mut incoming, Object::Thread(thread))
        }
        sys::THREAD_WAIT => {
            let thread = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Thread,
                rights::WAIT
            )?;
            if Arc::ptr_eq(&thread, &sched::current()) {
                return Err(Error::Busy);
            }
            thread
                .exited
                .wait(sched::deadline_from_ns(a[1]), |done| done.then_some(()))
                .map_err(wait_err)
                .map(|_| 0)
        }
        sys::PARK | sys::UNPARK => {
            if a[0] % 4 != 0 {
                return Err(Error::InvalidArgs);
            }
            if n == sys::PARK {
                let expected = u32::try_from(a[1]).map_err(|_| Error::InvalidArgs)?;
                crate::park::wait(&p, a[0], expected, sched::deadline_from_ns(a[2]), || false)
                    .map(|_| 0)
            } else {
                crate::park::wake(&p, a[0], a[1])
            }
            .map_err(|e| match e {
                ParkError::Changed => Error::ShouldWait,
                ParkError::TimedOut => Error::TimedOut,
                // The thread leaves on the way out of the kernel.
                ParkError::Killed | ParkError::Interrupted => Error::PeerClosed,
                ParkError::Fault => Error::InvalidArgs,
                ParkError::NoMemory => Error::NoMemory,
            })
        }
        sys::TIMER_CREATE => insert(&mut incoming, Object::Timer(crate::timer::Timer::new()?)),
        sys::TIMER_ARM | sys::TIMER_CANCEL => {
            let timer = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Timer,
                rights::WRITE
            )?;
            if n == sys::TIMER_ARM {
                timer.arm(a[1])
            } else {
                timer.cancel()
            }
            .map(|_| 0)
        }
        sys::EVENT_QUEUE_CREATE => {
            let capacity = usize::try_from(a[0]).map_err(|_| Error::InvalidArgs)?;
            insert(
                &mut incoming,
                Object::EventQueue(Arc::new(crate::events::EventQueue::new(capacity)?)),
            )
        }
        sys::OBJECT_SUBSCRIBE => {
            let (queue, source, life) = {
                let handles = p.handles.lock();
                let queue = get_obj!(
                    handles,
                    u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                    EventQueue,
                    rights::WRITE
                )?;
                let entry = handles.get(u32::try_from(a[1]).map_err(|_| Error::BadHandle)?)?;
                if entry.rights & rights::WAIT == 0 {
                    return Err(Error::AccessDenied);
                }
                let (source, supported) = match &entry.object {
                    Object::Channel(c) => (
                        c.signals(),
                        dross_abi::event::READABLE
                            | dross_abi::event::WRITABLE
                            | dross_abi::event::PEER_CLOSED
                            | dross_abi::event::USER,
                    ),
                    Object::Notification(n) => (n.signals.clone(), dross_abi::event::PENDING),
                    Object::Process(p) => (p.signals.clone(), dross_abi::event::EXITED),
                    Object::Thread(t) => (t.signals.clone(), dross_abi::event::EXITED),
                    Object::Timer(t) => (t.signals.clone(), dross_abi::event::EXPIRED),
                    _ => return Err(Error::WrongType),
                };
                if a[2] == 0 || a[2] & !supported != 0 {
                    return Err(Error::InvalidArgs);
                }
                (queue, source, entry.life.as_ref().unwrap().identity.clone())
            };
            queue.subscribe(source, life, a[2], a[3])
        }
        sys::SUBSCRIPTION_REARM | sys::SUBSCRIPTION_CANCEL => {
            let queue = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                EventQueue,
                rights::WRITE
            )?;
            if n == sys::SUBSCRIPTION_REARM {
                queue.rearm(a[1])
            } else {
                queue.cancel(a[1])
            }
            .map(|_| 0)
        }
        sys::EVENT_QUEUE_WAIT => {
            let queue = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                EventQueue,
                rights::READ | rights::WAIT
            )?;
            queue
                .wait(sched::deadline_from_ns(a[2]), |event| {
                    let mut out = [0u8; 24];
                    out[..8].copy_from_slice(&event.subscription.to_le_bytes());
                    out[8..16].copy_from_slice(&event.key.to_le_bytes());
                    out[16..].copy_from_slice(&event.observed.to_le_bytes());
                    copy_out(&p, a[1], &out)
                })
                .map(|_| 0)
        }
        sys::EVENT_WAIT => {
            let queue = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                EventQueue,
                rights::READ | rights::WAIT | rights::WRITE
            )?;
            let capacity = usize::try_from(a[4]).map_err(|_| Error::InvalidArgs)?;
            let count = usize::try_from(a[2]).map_err(|_| Error::InvalidArgs)?;
            if capacity == 0 || capacity > dross_abi::EVENT_BATCH_LIMIT || count > capacity {
                return Err(Error::InvalidArgs);
            }
            let write = |events: &[dross_abi::event::Event], at: usize| -> Result<(), Error> {
                let mut bytes = [0u8; 24 * dross_abi::EVENT_BATCH_LIMIT];
                for (out, event) in bytes.chunks_exact_mut(24).zip(events) {
                    out[..8].copy_from_slice(&event.subscription.to_le_bytes());
                    out[8..16].copy_from_slice(&event.key.to_le_bytes());
                    out[16..].copy_from_slice(&event.observed.to_le_bytes());
                }
                copy_out(&p, a[3] + at as u64 * 24, &bytes[..events.len() * 24])
            };
            let mut gone = [dross_abi::event::Event::default(); dross_abi::EVENT_BATCH_LIMIT];
            let mut failed = 0;
            if count != 0 {
                for id in copy_in(&p, a[1], count as u64 * 8)?
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|b| u64::from_le_bytes(*b))
                {
                    match queue.rearm(id) {
                        Ok(()) | Err(Error::Busy) => {}
                        Err(_) => {
                            gone[failed] = dross_abi::event::Event {
                                subscription: id,
                                key: queue.key_of(id),
                                observed: dross_abi::event::CANCELLED,
                            };
                            failed += 1;
                        }
                    }
                }
            }
            write(&gone[..failed], 0)?;
            let deadline = if failed != 0 {
                0
            } else {
                sched::deadline_from_ns(a[5])
            };
            match queue.wait_batch(deadline, capacity - failed, |events| write(events, failed)) {
                Ok(taken) => Ok((failed + taken) as u64),
                Err(Error::TimedOut) if failed != 0 => Ok(failed as u64),
                Err(e) => Err(e),
            }
        }
        sys::EVENT_POST => {
            let queue = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                EventQueue,
                rights::WRITE
            )?;
            queue.post(a[1], a[2]).map(|_| 0)
        }
        sys::CHANNEL_SIGNAL_PEER => {
            let channel = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Channel,
                rights::WRITE
            )?;
            if a[1] & !dross_abi::event::USER != 0 {
                return Err(Error::InvalidArgs);
            }
            channel.signal_peer(a[1], a[2]).map(|_| 0)
        }
        sys::CHANNEL_PROGRESS => {
            let channel = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Channel,
                rights::WRITE
            )?;
            let (read, queued) = channel.progress();
            Ok((read as u64) << 32 | queued as u64)
        }
        sys::ACCOUNT_CREATE => {
            let resource = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::WRITE
            )?;
            resource.check(Kind::System, 0, 1)?;
            insert(
                &mut incoming,
                Object::Account(crate::account::Account::child(p.account.clone(), a[1])?),
            )
        }
        sys::ACCOUNT_CHILD => {
            let parent = if a[0] == 0 {
                p.account.clone()
            } else {
                get_obj!(
                    p.handles.lock(),
                    u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                    Account,
                    rights::WRITE
                )?
            };
            insert(
                &mut incoming,
                Object::Account(crate::account::Account::child(parent, a[1])?),
            )
        }
        sys::ACCOUNT_INFO => {
            let account = if a[0] == 0 {
                p.account.clone()
            } else {
                get_obj!(
                    p.handles.lock(),
                    u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                    Account,
                    rights::READ
                )?
            };
            let mut bytes = [0; 24];
            for (out, value) in bytes.chunks_exact_mut(8).zip(account.stats()) {
                out.copy_from_slice(&value.to_le_bytes());
            }
            copy_out(&p, a[1], &bytes).map(|_| 0)
        }
        sys::MEM_CREATE_IN => {
            let account = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Account,
                rights::WRITE
            )?;
            if a[2] & !(vm::CONTIGUOUS | vm::BELOW_4G | vm::PAGED) != 0 {
                return Err(Error::InvalidArgs);
            }
            let m = if a[2] & vm::PAGED != 0 {
                if a[2] != vm::PAGED {
                    return Err(Error::InvalidArgs);
                }
                Memory::anonymous_paged_in(a[1], account)?
            } else {
                Memory::anonymous_preemptible(
                    a[1],
                    a[2] & vm::CONTIGUOUS != 0,
                    a[2] & vm::BELOW_4G != 0,
                    account,
                )?
            };
            insert(&mut incoming, Object::Memory(Arc::new(m)))
        }
        sys::LOG => {
            // With WAIT and no text, only the wait.
            if a[1] != 0 || a[2] & dross_abi::log::WAIT == 0 {
                let b = copy_in(&p, a[0], a[1].min(4096))?;
                if a[2] & dross_abi::log::STREAM != 0 {
                    crate::log_ring::stream(&p, &b);
                } else if p.log_allowed(b.len() as u64 + 1) {
                    crate::log_ring::user_line(&p.name, &b);
                }
            }
            if a[2] & dross_abi::log::WAIT != 0 {
                // A stderr fragment written before the wait is part of what the caller waits for.
                crate::log_ring::flush_partial(&p);
                crate::log_ring::wait_written();
            }
            Ok(0)
        }
        sys::PROCESS_EXIT => {
            p.kill(a[0] as i64);
            Ok(0)
        }
        sys::THREAD_EXIT => {
            drop(incoming);
            drop(p);
            sched::exit_current()
        }
        sys::THREAD_CREATE => {
            let cpu = if a[3] == u64::MAX {
                sched::ANY_CPU
            } else {
                u32::try_from(a[3]).map_err(|_| Error::InvalidArgs)?
            };
            if cpu != sched::ANY_CPU && cpu >= crate::smp::online() {
                return Err(Error::InvalidArgs);
            }
            let t = sched::spawn_user(p.clone(), cpu, a[0], a[1], a[2])?;
            insert(&mut incoming, Object::Thread(t))
        }
        sys::YIELD => {
            sched::request_resched();
            Ok(0)
        }
        sys::CLOCK => Ok(time::now_ns()),
        sys::CPU_COUNT => Ok(crate::smp::online() as u64),
        sys::MEMORY_TOTAL => Ok(crate::mem::total_bytes()),
        sys::HANDLE_CLOSE => close_handle(&p,a[0] as u32),
        sys::HANDLE_DUP => {
            let t = p.handles.lock();
            let e = t.get(a[0] as u32)?;
            if e.rights & rights::DUPLICATE == 0 {
                return Err(Error::AccessDenied);
            }
            let d = Entry::with_rights(e.object.clone(), e.rights & a[1] as u32);
            drop(t);
            incoming.one(d)
        }
        sys::MEM_CREATE => {
            let m = Memory::anonymous_preemptible(
                a[0],
                a[1] & vm::CONTIGUOUS != 0,
                a[1] & vm::BELOW_4G != 0,
                p.account.clone(),
            )?;
            insert(&mut incoming, Object::Memory(Arc::new(m)))
        }
        sys::MEM_SIZE => {
            let m = get_obj!(p.handles.lock(), a[0] as u32, Memory, 0)?;
            Ok(m.size())
        }
        sys::MEM_PHYSICAL => {
            let (r, source_rights) = {
                let table = p.handles.lock();
                let entry = table.get(a[0] as u32)?;
                let Object::Resource(resource) = &entry.object else { return Err(Error::WrongType); };
                (resource.clone(), entry.rights)
            };
            let access = source_rights & (rights::READ | rights::WRITE);
            if access == 0 { return Err(Error::AccessDenied); }
            let (phys, size) = (a[1], a[2]);
            if phys % 4096 != 0 || size % 4096 != 0 || size == 0 {
                return Err(Error::InvalidArgs);
            }
            r.check(Kind::Physical, phys, size)?;
            if crate::pm::configuration_mmio_owned(phys, size) || crate::iommu::kernel_mmio_owned(phys, size) || crate::platform::platform_power_mmio_owned(phys,size) {
                return Err(Error::AccessDenied);
            }
            if mem::overlaps_ram(phys, size) {
                return Err(Error::AccessDenied);
            }
            #[cfg(target_arch="aarch64")]
            crate::board::qcom_power::authorize_mmio(&p,phys,size,access & rights::WRITE != 0)?;
            #[cfg(target_arch="aarch64")]
            if let Some(entry)=crate::board::pmgr_owner::map(&p,a[0] as u32,phys,size)? {
                return incoming.one(entry);
            }
            let memory = if mem::firmware_ram(phys, size)? {
                Memory::firmware(phys, size, true)
            } else {
                Memory::device(phys, size)
            };
            // Physical READ/WRITE authority authorizes the corresponding MMIO
            // mapping. MAP is a Memory operation, not a Resource prerequisite.
            // Preserve delegation restrictions and never derive executable MMIO.
            let derived = access | rights::MAP
                | (source_rights & (rights::TRANSFER | rights::DUPLICATE));
            incoming.one(Entry::with_rights(Object::Memory(Arc::new(memory)), derived))
        }
        sys::PROCESS_COPY_SPACE => {
            let t = p.handles.lock();
            let source = get_obj!(
                t,
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::READ | rights::WRITE | rights::MAP
            )?;
            let target = get_obj!(
                t,
                u32::try_from(a[1]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::WRITE | rights::MAP
            )?;
            drop(t);
            if Arc::ptr_eq(&source, &target) {
                return Err(Error::Busy);
            }
            let (first, second) = if (Arc::as_ptr(&source) as usize) < Arc::as_ptr(&target) as usize
            {
                (&source, &target)
            } else {
                (&target, &source)
            };
            let _first = first.construction()?;
            let _second = second.construction()?;
            if target.live_threads() != 0 || target.aspace.sizes().0 != 0 {
                return Err(Error::Busy);
            }
            if a[2] > 1 { return Err(Error::InvalidArgs); }
            let image = source.aspace.prepare_copy(target.account.clone(), target.account.clone(), a[2] == 1)?;
            crate::memory::fork_checkpoint()?;
            target.install_copy(image.aspace()).map(|_| 0)
        }
        sys::PROCESS_START_SNAPSHOT => {
            let context = crate::control::decode(&copy_in(&p, a[2], dross_abi::task::CONTEXT_BYTES as u64)?)?;
            let t = p.handles.lock();
            let target = get_obj!(
                t,
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::EXECUTE | rights::WRITE
            )?;
            let snapshot = get_obj!(
                t,
                u32::try_from(a[1]).map_err(|_| Error::BadHandle)?,
                Execution,
                rights::EXECUTE
            )?;
            drop(t);
            // Not this CPU: a service worker runs on its caller's, and a thread never moves from where it starts.
            let thread = sched::spawn_snapshot(
                target,
                sched::ANY_CPU,
                context.registers,
                context.tls,
                startup(&p, a[3])?,
                &snapshot,
            )?;
            insert(&mut incoming, Object::Thread(thread))
        }
        sys::THREAD_INTERRUPT => {
            let target = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Thread,
                rights::SIGNAL
            )?;
            if target
                .process
                .as_ref()
                .is_none_or(|p| p.supervisor.lock().is_none())
            {
                return Err(Error::WrongType);
            }
            target
                .upcall
                .store(true, core::sync::atomic::Ordering::Release);
            sched::wake(&target);
            sched::kick(&target);
            Ok(0)
        }
        sys::THREAD_SELF => Ok(sched::current().tid as u64),
        sys::THREAD_STACK_BOUNDS => {
            if a[1..].iter().any(|&value| value != 0) { return Err(Error::InvalidArgs); }
            let bounds = sched::current().stack_bounds()?;
            let mut bytes = bounds.limit.to_le_bytes().to_vec();
            bytes.extend_from_slice(&bounds.top.to_le_bytes());
            copy_out(&p, a[0], &bytes)?;
            Ok(0)
        }
        sys::PROCESS_TERMINATE => {
            let child = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::SIGNAL
            )?;
            child.kill(a[1] as i64);
            Ok(0)
        }
        sys::THREAD_TERMINATE => {
            let thread = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Thread,
                rights::SIGNAL
            )?;
            thread.kill();
            sched::wake(&thread);
            sched::kick(&thread);
            Ok(0)
        }
        sys::PROCESS_INFO => {
            let child = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::READ
            )?;
            let (virtual_bytes, mapped_bytes) = child.aspace.sizes();
            let words = [
                child.pid() as u64,
                child.live_threads() as u64,
                time::ticks_to_ns(child.cpu_ticks()),
                child.started_ns(),
                virtual_bytes,
                mapped_bytes,
            ];
            let bytes = words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>();
            copy_out(&p, a[1], &bytes)?;
            Ok(0)
        }
        sys::PROCESS_SELF_ID => Ok(p.pid() as u64),
        sys::PROCESS_VM => {
            let child = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::MAP | rights::WRITE
            )?;
            let _construction = child.construction()?;
            match a[1] {
                dross_abi::task::UNMAP => child.aspace.unmap_range(a[2], a[3]).map(|_| 0),
                dross_abi::task::PROTECT if a[4] & !(vm::READ | vm::WRITE | vm::EXECUTE) == 0 => {
                    child.aspace.protect(a[2], a[3], a[4]).map(|_| 0)
                }
                dross_abi::task::RESERVE if a[4] <= 1 => {
                    child.aspace.reserve(a[3], a[2], a[4] != 0)
                }
                _ => Err(Error::InvalidArgs),
            }
        }
        sys::PROCESS_START_CONTEXT => {
            let context = crate::control::decode(&copy_in(&p, a[1], dross_abi::task::CONTEXT_BYTES as u64)?)?;
            let child = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::EXECUTE | rights::WRITE
            )?;
            let cpu = if a[2] == u64::MAX {
                sched::ANY_CPU
            } else {
                u32::try_from(a[2]).map_err(|_| Error::InvalidArgs)?
            };
            let thread =
                sched::spawn_with_actions(child, cpu, context.registers, context.tls, startup(&p, a[3])?)?;
            insert(&mut incoming, Object::Thread(thread))
        }
        sys::PROCESS_CREATE => {
            let name = copy_in(&p, a[2], a[3].min(64))?;
            let name = core::str::from_utf8(&name).map_err(|_| Error::InvalidArgs)?;
            let (account, endpoint) = {
                let t = p.handles.lock();
                let account = if a[0] == 0 {
                    crate::account::Account::inherited()?
                } else {
                    get_obj!(
                        t,
                        u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                        Account,
                        rights::WRITE
                    )?
                };
                let endpoint = if a[1] == 0 {
                    None
                } else {
                    Some(get_obj!(
                        t,
                        u32::try_from(a[1]).map_err(|_| Error::BadHandle)?,
                        Channel,
                        rights::READ | rights::WRITE
                    )?)
                };
                (account, endpoint)
            };
            let child = Process::new_in(name, account)?;
            if endpoint.is_some() {
                *child.service_budget.lock() = Some(p.account.clone());
            }
            drop(child.set_supervisor(endpoint));
            if a[4] != 0 {
                let mut t = p.handles.lock();
                let boot = t
                    .get(u32::try_from(a[4]).map_err(|_| Error::BadHandle)?)?
                    .clone();
                if boot.rights & rights::TRANSFER == 0 {
                    return Err(Error::AccessDenied);
                }
                child.handles.lock().insert(boot)?;
                t.remove(a[4] as u32)?;
            }
            insert(&mut incoming, Object::Process(child))
        }
        sys::PROCESS_MAP => {
            let raw = copy_in(&p, a[2], 32)?;
            let mut args = [0; 4];
            for (arg, bytes) in args.iter_mut().zip(raw.chunks_exact(8)) {
                *arg = u64::from_le_bytes(bytes.try_into().unwrap());
            }
            let (offset, length, address, flags) = (args[0], args[1], args[2], args[3]);
            if flags & !(vm::READ | vm::WRITE | vm::EXECUTE) != 0 {
                return Err(Error::InvalidArgs);
            }
            let t = p.handles.lock();
            let child = get_obj!(
                t,
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::MAP | rights::WRITE
            )?;
            let entry = t.get(u32::try_from(a[1]).map_err(|_| Error::BadHandle)?)?;
            let Object::Memory(memory) = &entry.object else {
                return Err(Error::WrongType);
            };
            let memory = memory.clone();
            let r = entry.rights;
            let max_flags = (if r & rights::READ != 0 { vm::READ } else { 0 })
                | (if r & rights::WRITE != 0 && memory.writable() {
                    vm::WRITE
                } else {
                    0
                })
                | (if r & rights::EXECUTE != 0 {
                    vm::EXECUTE
                } else {
                    0
                });
            if r & rights::MAP == 0 || flags & !max_flags != 0 || flags & vm::READ == 0 {
                return Err(Error::AccessDenied);
            }
            drop(t);
            #[cfg(target_arch="aarch64")]
            crate::board::pmgr_owner::permit_mapping(&child,&memory,r)?;
            let _construction = child.construction()?;
            child
                .aspace
                .map_restricted(memory, offset, length, address, flags, max_flags, r)
        }
        sys::PROCESS_START => {
            if a[1] < 4096
                || a[1] >= dross_abi::USER_TOP
                || a[2] >= dross_abi::USER_TOP
            {
                return Err(Error::InvalidArgs);
            }
            let child = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Process,
                rights::EXECUTE | rights::WRITE
            )?;
            let cpu = if a[4] == u64::MAX {
                sched::ANY_CPU
            } else {
                u32::try_from(a[4]).map_err(|_| Error::InvalidArgs)?
            };
            let regs = crate::arch::user_registers(a[1], a[2], 0);
            let thread = sched::spawn_with_actions(child, cpu, regs, a[3], startup(&p, a[5])?)?;
            insert(&mut incoming, Object::Thread(thread))
        }
        sys::VM_MAP => {
            let (m, r) = {
                let t = p.handles.lock();
                let e = t.get(a[0] as u32)?;
                let Object::Memory(m) = &e.object else {
                    return Err(Error::WrongType);
                };
                (m.clone(), e.rights)
            };
            let flags = a[4];
            if flags & !(vm::READ | vm::WRITE | vm::EXECUTE) != 0 {
                return Err(Error::InvalidArgs);
            }
            let max_flags = (if r & rights::READ != 0 { vm::READ } else { 0 })
                | (if r & rights::WRITE != 0 && m.writable() {
                    vm::WRITE
                } else {
                    0
                })
                | (if r & rights::EXECUTE != 0 {
                    vm::EXECUTE
                } else {
                    0
                });
            if r & rights::MAP == 0
                || flags & !max_flags != 0
                || (flags != 0 && flags & vm::READ == 0)
            {
                return Err(Error::AccessDenied);
            }
            #[cfg(target_arch="aarch64")]
            crate::board::pmgr_owner::permit_mapping(&p,&m,r)?;
            p.aspace
                .map_restricted(m, a[1], a[2], a[3], flags, max_flags, r)
        }
        sys::VM_UNMAP => p.aspace.unmap(a[0], a[1]).map(|_| 0),
        sys::VM_CONTROL => {
            if a[4] != 0 || a[5] != 0 { return Err(Error::InvalidArgs); }
            match a[0] {
                dross_abi::task::UNMAP if a[3] == 0 => p.aspace.unmap_range(a[1], a[2]).map(|_| 0),
                dross_abi::task::RESERVE if a[3] == 0 => p.aspace.reserve_native(a[2], a[1]),
                dross_abi::task::DECOMMIT if a[3] == 0 => p.aspace.decommit_native(a[1], a[2]).map(|_| 0),
                dross_abi::task::SYNC_ICACHE if a[3] == 0 && a[2] != 0 => {
                    let end = a[1].checked_add(a[2]).ok_or(Error::OutOfRange)?;
                    p.aspace.sync_icache(a[1], end).map(|_| 0)
                }
                dross_abi::task::SYNC_EXECUTION if a[1..4] == [0, 0, 0] => {
                    crate::barrier::synchronize().map(|_| 0)
                }
                dross_abi::task::PROTECT => {
                    let flags = a[3];
                    if flags & !(vm::READ | vm::WRITE | vm::EXECUTE) != 0 {
                        return Err(Error::InvalidArgs);
                    }
                    if flags & (vm::WRITE | vm::EXECUTE) == (vm::WRITE | vm::EXECUTE)
                        || (flags != 0 && flags & vm::READ == 0)
                    { return Err(Error::AccessDenied); }
                    p.aspace.protect(a[1], a[2], flags).map(|_| 0)
                }
                _ => Err(Error::InvalidArgs),
            }
        }
        sys::VM_MEMORY => {
            let (m, offset, flags, rest, held) = mapping_window(&p, a[0])?;
            let mut out = offset.to_le_bytes().to_vec();
            out.extend_from_slice(&rest.to_le_bytes());
            copy_out(&p, a[1], &out)?;
            let write = if flags & vm::WRITE != 0 && m.writable() {
                rights::WRITE
            } else {
                0
            };
            let r = rights::MAP
                | rights::TRANSFER
                | rights::DUPLICATE
                | write
                | if flags & vm::READ != 0 {
                    rights::READ
                } else {
                    0
                }
                | if flags & vm::EXECUTE != 0 {
                    rights::EXECUTE
                } else {
                    0
                };
            incoming.one(Entry::with_rights(Object::Memory(m), r & held))
        }
        sys::SPAWN | sys::SPAWN_NATIVE_SUPERVISED => {
            let (image_handle, name_pointer, name_length, boot_handle, cpu_argument, account_handle, endpoint_handle) =
                if n == sys::SPAWN_NATIVE_SUPERVISED {
                    use dross_abi::task::NativeSpawn;
                    if a[1] != NativeSpawn::BYTES || a[2..].iter().any(|&value| value != 0) {
                        return Err(Error::InvalidArgs);
                    }
                    let raw = copy_in(&p, a[0], NativeSpawn::BYTES)?;
                    let words: Vec<u64> = raw.chunks_exact(8)
                        .map(|word| u64::from_le_bytes(word.try_into().unwrap())).collect();
                    if words[0] != NativeSpawn::VERSION || words[1] != NativeSpawn::BYTES
                        || words[9] != 0 || words[4] == 0 || words[4] > 64 || words[8] == 0
                    { return Err(Error::InvalidArgs); }
                    for &handle in &[words[2], words[5], words[7], words[8]] {
                        u32::try_from(handle).map_err(|_| Error::BadHandle)?;
                    }
                    // A moved bootstrap must not consume any borrowed role,
                    // including the private supervisor endpoint.
                    if words[5] != 0 && [words[2], words[7], words[8]].contains(&words[5]) {
                        return Err(Error::InvalidArgs);
                    }
                    (words[2], words[3], words[4], words[5], words[6], words[7], words[8])
                } else { (a[0], a[1], a[2].min(64), a[3], a[4], a[5], 0) };
            let name = copy_in(&p, name_pointer, name_length)?;
            let name = core::str::from_utf8(&name).map_err(|_| Error::InvalidArgs)?;
            let cpu = if cpu_argument == u64::MAX {
                sched::ANY_CPU
            } else {
                u32::try_from(cpu_argument).map_err(|_| Error::InvalidArgs)?
            };
            if cpu != sched::ANY_CPU && cpu >= crate::smp::online() {
                return Err(Error::InvalidArgs);
            }
            let selected = if account_handle == 0 {
                None
            } else {
                Some(get_obj!(
                    p.handles.lock(),
                    u32::try_from(account_handle).map_err(|_| Error::BadHandle)?,
                    Account,
                    rights::WRITE
                )?)
            };
            let (image, boot, endpoint) = {
                let mut t = p.handles.lock();
                let image = get_obj!(t, image_handle as u32, Memory, rights::READ)?;
                let endpoint = if endpoint_handle == 0 { None } else {
                    Some(get_obj!(t, endpoint_handle as u32, Channel, rights::READ | rights::WRITE)?)
                };
                let boot = if boot_handle != 0 {
                    let e = t.get(boot_handle as u32)?;
                    if e.rights & rights::TRANSFER == 0 {
                        return Err(Error::AccessDenied);
                    }
                    Some(t.reserve_transfer(boot_handle as u32)?)
                } else {
                    None
                };
                (image, boot, endpoint)
            };
            let bootstrap = boot.as_ref().map(|(entry, _)| entry.clone());
            let child = if let Some(endpoint) = endpoint {
                process::spawn_supervised_in(name, &image, cpu, bootstrap, selected, endpoint, p.account.clone())
            } else { process::spawn_in(
                name,
                &image,
                cpu,
                bootstrap,
                selected,
            ) };
            if let Some((boot, token)) = boot {
                let restore = if child.is_err() {
                    Some(boot)
                } else {
                    drop(boot);
                    None
                };
                let left = p
                    .handles
                    .lock()
                    .finish_transfer(boot_handle as u32, token, restore);
                drop(left);
            }
            let child = child?;
            insert(&mut incoming, Object::Process(child))
        }
        sys::PROCESS_WAIT => {
            let c = get_obj!(p.handles.lock(), a[0] as u32, Process, rights::WAIT)?;
            let code = c
                .exit
                .wait(sched::deadline_from_ns(a[1]), |c| *c)
                .map_err(wait_err)?;
            Ok(code as u64)
        }
        sys::SYSTEM_THREADS => {
            let resource = get_obj!(p.handles.lock(), u32::try_from(a[0]).map_err(|_| Error::BadHandle)?, Resource, rights::READ)?;
            resource.check(Kind::System, 0, 1)?;
            crate::sched::dump_blocked();
            Ok(0)
        }
        sys::SYSTEM_MEMORY_INFO => {
            let resource = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::READ
            )?;
            resource.check(Kind::System, 0, 1)?;
            let (committed, used, pending) = crate::heap::stats();
            let counters = [
                crate::mem::free_bytes(),
                committed,
                used,
                crate::mem::stack_table_bytes(),
                (pending || crate::mem::stack_reclaim_pending()) as u64,
            ];
            let mut bytes = [0u8; 40];
            for (dst, value) in bytes.chunks_exact_mut(8).zip(counters) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
            copy_out(&p, a[1], &bytes)?;
            Ok(0)
        }
        sys::CHANNEL_COLLECT => {
            let resource = get_obj!(
                p.handles.lock(),
                u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                Resource,
                rights::WRITE
            )?;
            resource.check(Kind::System, 0, 1)?;
            Ok(crate::ipc::collect_cycles_settled() as u64)
        }
        sys::CHANNEL_CREATE => {
            let (x, y) = ChannelEnd::try_pair()?;
            let hx = incoming.one(Entry::new(Object::Channel(x)))?;
            let hy = incoming.one(Entry::new(Object::Channel(y)))?;
            Ok(hx | hy << 32)
        }
        sys::CHANNEL_WRITE => {
            let ch = get_obj!(p.handles.lock(), a[0] as u32, Channel, rights::WRITE)?;
            if a[2] > MSG_BYTES as u64 || a[4] > MSG_HANDLES as u64 {
                return Err(Error::InvalidArgs);
            }
            let bytes = copy_in(&p, a[1], a[2])?;
            let hs = copy_in(&p, a[3], a[4] * 4)?;
            let hs: Vec<u32> = hs
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
                .collect();
            // Take all the handles or none.
            let mut t = p.handles.lock();
            let handles = {
                for (i, &h) in hs.iter().enumerate() {
                    let e = t.get(h)?;
                    if e.rights & rights::TRANSFER == 0 || hs[..i].contains(&h) {
                        return Err(Error::AccessDenied);
                    }
                }
                hs.iter().map(|&h| t.remove(h).unwrap()).collect::<Vec<_>>()
            };
            match ch.write(Message::new(bytes, handles)) {
                Ok(()) => Ok(0),
                Err((e, m)) => {
                    // Give the handles back.
                    for (h, entry) in hs.into_iter().zip(m.handles) {
                        t.restore(h, entry);
                    }
                    Err(e)
                }
            }
        }
        sys::CHANNEL_READ_BYTES => {
            let ch = get_obj!(p.handles.lock(), a[0] as u32, Channel, rights::READ)?;
            if a[2] > MSG_BYTES as u64 { return Err(Error::InvalidArgs); }
            if a[2] == 0 { return Ok(0); }
            let (message, ended) = match ch.read_bytes(a[2] as usize, sched::deadline_from_ns(a[3])) {
                Ok(message) => message,
                Err(crate::ipc::ByteReadError::Wait(error)) => return Err(wait_err(error)),
                Err(crate::ipc::ByteReadError::Operation(error)) => return Err(error),
            };
            if let Err(error) = copy_out(&p, a[1], &message.bytes) {
                ch.unread(message, ended);
                return Err(error);
            }
            Ok(message.bytes.len() as u64)
        }
        sys::CHANNEL_READ => {
            let ch = get_obj!(p.handles.lock(), a[0] as u32, Channel, rights::READ)?;
            let m = match ch.read(a[2] as usize, a[4] as usize, sched::deadline_from_ns(a[5])) {
                Ok(m) => m,
                Err(ReadError::Wait(e)) => return Err(wait_err(e)),
                Err(ReadError::PeerClosed) => return Err(Error::PeerClosed),
                Err(ReadError::TooSmall(b, h)) => {
                    let _ = (b, h);
                    return Err(Error::BufferTooSmall);
                }
            };
            let (nb, nh) = (m.bytes.len(), m.handles.len());
            let mut ids = [0u8; MSG_HANDLES * 4];
            for (out, id) in ids.chunks_exact_mut(4).zip(incoming.ids.iter()).take(nh) {
                out.copy_from_slice(&id.to_le_bytes());
            }
            if let Err(error) = copy_out(&p, a[1], &m.bytes).and_then(|_| copy_out(&p, a[3], &ids[..nh * 4])) {
                ch.unread(m, true);
                return Err(error);
            }
            incoming.publish(m.handles)?;
            Ok(nb as u64 | (nh as u64) << 32)
        }
        sys::PERSONALITY_READ | sys::PERSONALITY_WRITE => personality_copy(&p, a, n == sys::PERSONALITY_WRITE),
        sys::PERSONALITY_NEXT => personality_next(&p, a),
        sys::CHANNEL_BIND => {
            let t = p.handles.lock();
            let ch = get_obj!(t, a[0] as u32, Channel, rights::READ)?;
            let n = get_obj!(t, a[1] as u32, Notification, rights::SIGNAL)?;
            drop(t);
            ch.bind(n, a[2]);
            Ok(0)
        }
        sys::NOTIFY_CREATE => insert(
            &mut incoming,
            Object::Notification(Arc::new(Notification::new()?)),
        ),
        sys::NOTIFY_SIGNAL => {
            let n = get_obj!(p.handles.lock(), a[0] as u32, Notification, rights::SIGNAL)?;
            n.signal(a[1]);
            Ok(0)
        }
        sys::NOTIFY_WAIT => {
            let n = get_obj!(p.handles.lock(), a[0] as u32, Notification, rights::WAIT)?;
            drop(p);
            n.wait(sched::deadline_from_ns(a[1])).map_err(wait_err)
        }
        sys::RESOURCE_SUB => {
            let (r, held_rights) = {
                let table = p.handles.lock();
                let entry = table.get(a[0] as u32)?;
                if entry.rights & rights::DUPLICATE == 0 {
                    return Err(Error::AccessDenied);
                }
                let Object::Resource(resource) = &entry.object else {
                    return Err(Error::WrongType);
                };
                (resource.clone(), entry.rights)
            };
            let s = r.sub(a[1], a[2])?;
            incoming.one(Entry::with_rights(
                Object::Resource(Arc::new(s)),
                held_rights,
            ))
        }
        sys::IOPORT_ENABLE => {
            let r = get_obj!(p.handles.lock(), a[0] as u32, Resource, rights::WRITE)?;
            crate::arch::enable_ports(&p, &r, a[1], a[2]).map(|_| 0)
        }
        sys::IRQ_MSI => {
            let t = p.handles.lock();
            let r = get_obj!(t, a[0] as u32, Resource, rights::WRITE)?;
            let n = get_obj!(t, a[1] as u32, Notification, rights::SIGNAL)?;
            drop(t);
            let cpu = if a[3] == u64::MAX {
                sched::pick_cpu()
            } else {
                u32::try_from(a[3]).map_err(|_| Error::InvalidArgs)?
            };
            let requester = match a[5] {
                0 => None,
                r if r & !(dross_abi::irq::REQUESTER | 0xffff) == 0 && r & dross_abi::irq::REQUESTER != 0 => Some(r as u16),
                _ => return Err(Error::InvalidArgs),
            };
            if requester.is_some_and(crate::iommu::bdf_kernel_owned) {
                return Err(Error::AccessDenied);
            }
            let irq = Arc::new(Interrupt::msi(cpu, n, a[2], requester)?);
            r.charge_msi(&irq)?;
            let mut out = [0u8; 12];
            out[..8].copy_from_slice(&irq.msi_address.to_le_bytes());
            out[8..].copy_from_slice(&irq.msi_data.to_le_bytes());
            copy_out(&p, a[4], &out)?;
            insert(&mut incoming, Object::Interrupt(irq))
        }
        sys::DMA_BUFFER => dma_buffer(&p, &mut incoming, a),
        sys::ADSP_INVENTORY => {
            if a[1..].iter().any(|&n| n != 0) { return Err(Error::InvalidArgs); }
            let authority = get_obj!(p.handles.lock(), u32::try_from(a[0]).map_err(|_| Error::BadHandle)?, Resource, rights::READ)?;
            if authority.kind != Kind::AdspInventory { return Err(Error::WrongType); }
            if authority.base != 1 || authority.size != 1 { return Err(Error::AccessDenied); }
            #[cfg(target_arch = "aarch64")]
            {
                let pending = crate::board::adsp_inventory_acquire(&authority)?;
                let entry = Entry::with_rights(Object::Memory(pending.memory()), rights::READ | rights::MAP);
                incoming.one_guarded(entry, || pending.complete_after_install())
            }
            #[cfg(not(target_arch = "aarch64"))]
            { Err(Error::NotSupported) }
        },
        sys::ADSP_START=>{
            #[cfg(target_arch="aarch64")]{
                let (authority_handle,initialized_handle,bundle_handle)=crate::board::qcom_adsp_start::input_handles(a)?;
                let (authority,initialized,bundle)={
                    let table=p.handles.lock();
                    let authority=get_obj!(table,authority_handle,Resource,rights::WRITE)?;
                    if authority.kind!=Kind::AdspStart{return Err(Error::WrongType);}
                    if authority.base!=1||authority.size!=1{return Err(Error::AccessDenied);}
                    let initialized=get_obj!(table,initialized_handle,AdspInitialized,rights::READ)?;
                    let bundle=get_obj!(table,bundle_handle,Memory,rights::READ)?;
                    (authority,initialized,bundle)
                };
                let mut pending=crate::board::qcom_adsp_start::start(&p,&authority,initialized,bundle)?;
                incoming.one_guarded(Entry::new(Object::AdspRunning(pending.session())),||pending.complete_after_install())
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::ADSP_CORE_STATE=>{
            if a[1..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let running=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,AdspRunning,rights::READ)?;
                running.core_state(&p).map(u64::from)
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::USB_SESSION_STEP => {
            if a.iter().any(|&v| v != 0) { return Err(Error::InvalidArgs); }
            #[cfg(target_arch = "aarch64")]
            { crate::board::qcom_power::usb_session_step(&p) }
            #[cfg(not(target_arch = "aarch64"))]
            { Err(Error::NotSupported) }
        },
        sys::PMIC=>{
            if a[4..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let authority=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,Resource,rights::READ)?;
                crate::board::qcom_pmic::call(&authority,a[1],a[2],a[3])
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::PMIC_CONTROL=>{
            if a[4..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let authority=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,Resource,rights::WRITE)?;
                crate::board::qcom_pmic::control(&authority,&p,a[1],a[2],a[3])
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::ADSP_SPEAKER_TONE=>{
            if a[1..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let running=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,AdspRunning,rights::READ)?;
                running.speaker_tone(&p)
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::ADSP_SPEAKER_PROBE=>{
            if a[1..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let running=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,AdspRunning,rights::READ)?;
                running.speaker_probe(&p)
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::ADSP_PREPARE=>{
            #[cfg(target_arch="aarch64")]{
                let (authority_handle,power_handle,metadata_handle)=crate::board::qcom_adsp_prepare::input_handles(a)?;
                let (authority,power,metadata)={
                    let table=p.handles.lock();
                    let authority=get_obj!(table,authority_handle,Resource,rights::WRITE)?;
                    if authority.kind!=Kind::AdspPrepare{return Err(Error::WrongType);}
                    if authority.base!=1||authority.size!=1{return Err(Error::AccessDenied);}
                    let power=get_obj!(table,power_handle,PowerLease,rights::WRITE)?.present(&p)?;
                    let metadata=get_obj!(table,metadata_handle,Memory,rights::READ)?;
                    (authority,power,metadata)
                };
                let mut pending=crate::board::qcom_adsp_prepare::prepare(&p,&authority,power,metadata)?;
                incoming.one_guarded(Entry::new(Object::AdspInitialized(pending.session())),||pending.complete_after_install())
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::RMTFS_PUBLISHER_BIND=>{
            #[cfg(target_arch="aarch64")]{
                let mut input=rmtfs::bind(&p,a)?;
                let mut pending=crate::board::qcom_rmtfs::bind(&p,&input.authority,input.lease,input.domain)?;
                incoming.one_guarded_consuming(Entry::new(Object::RmtfsIssuer(pending.issuer())),&mut input.reserved,||pending.complete_after_install())
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::RMTFS_BACKING_SEAL=>{
            #[cfg(target_arch="aarch64")]{
                let mut input=rmtfs::seal(&p,a)?;
                let mut pending=crate::board::qcom_rmtfs::seal(&p,input.issuer,input.images)?;
                incoming.one_guarded_consuming(Entry::new(Object::RmtfsBacking(pending.backing())),&mut input.reserved,||pending.complete_after_install())
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        // Bluetooth UART (phone/plans/bluetooth.md, stage 3), each a bounded
        // step under the caller's held profile 8 lease (qcom_bt_uart.rs).
        sys::UART_ATTACH=>{
            if a[1..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let lease=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,PowerLease,rights::WRITE)?.present(&p)?;
                crate::board::qcom_bt_uart::attach(&p,&lease)
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::UART_LINE=>{
            if a[2..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let lease=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,PowerLease,rights::WRITE)?.present(&p)?;
                crate::board::qcom_bt_uart::line(&p,&lease,a[1])
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::UART_SEND=>{
            if a[3]>1||a[4..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let lease=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,PowerLease,rights::WRITE)?.present(&p)?;
                let bytes=copy_in(&p,a[1],a[2].min(crate::board::qcom_bt_uart::SEND_MAX as u64))?;
                crate::board::qcom_bt_uart::send(&p,&lease,&bytes,a[3]==1)
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::UART_RECV=>{
            if a[3..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]{
                let lease=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,PowerLease,rights::WRITE)?.present(&p)?;
                let mut buffer=[0u8;crate::board::qcom_bt_uart::RECV_MAX];
                let want=a[2].min(buffer.len() as u64) as usize;
                let value=crate::board::qcom_bt_uart::recv(&p,&lease,&mut buffer[..want])?;
                if want>0{copy_out(&p,a[1],&buffer[..value as usize])?;}
                Ok(value)
            }
            #[cfg(not(target_arch="aarch64"))]{Err(Error::NotSupported)}
        },
        sys::WLAN_START => {
            // a[1] = 1: a[2] is the read-only network key module (SSID + PMK).
            if a[3..].iter().any(|&n| n != 0) || a[1] > 1 || (a[1] == 0 && a[2] != 0) {
                return Err(Error::InvalidArgs);
            }
            #[cfg(target_arch="aarch64")]
            {
                let (session,key)={
                    let t=p.handles.lock();
                    let session=get_obj!(t,u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,WlfwSession,rights::WRITE)?;
                    let key=if a[1]==1 {
                        let id=u32::try_from(a[2]).map_err(|_|Error::BadHandle)?;
                        let m=get_obj!(t,id,Memory,rights::READ)?;
                        if t.get(id)?.rights&rights::WRITE!=0||!m.is_immutable()||m.writable(){return Err(Error::AccessDenied);}
                        Some(m)
                    } else { None };
                    (session,key)
                };
                crate::board::qcom_wlfw::wlan_start(&session,&p,key)
            }
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        // Modem serve step and QRTR client ports on the WLFW session (abi 132-135).
        sys::MODEM_SERVE | sys::QRTR_OPEN => {
            if a[2..].iter().any(|&n| n != 0) {
                return Err(Error::InvalidArgs);
            }
            #[cfg(target_arch="aarch64")]
            {
                let session=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,WlfwSession,rights::WRITE)?;
                if n==sys::MODEM_SERVE {
                    crate::board::qcom_wlfw::modem_serve(&session,&p,a[1])
                } else {
                    crate::board::qcom_wlfw::qrtr_open(&session,&p,a[1])
                }
            }
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        sys::QRTR_SEND => {
            if a[4..].iter().any(|&n| n != 0) {
                return Err(Error::InvalidArgs);
            }
            #[cfg(target_arch="aarch64")]
            {
                let (session,request)={
                    let t=p.handles.lock();
                    let session=get_obj!(t,u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,WlfwSession,rights::WRITE)?;
                    let request=get_obj!(t,u32::try_from(a[2]).map_err(|_|Error::BadHandle)?,Memory,rights::READ)?;
                    (session,request)
                };
                crate::board::qcom_wlfw::qrtr_send(&session,&p,a[1],&request,a[3])
            }
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        sys::MEM_SEAL_FIRMWARE => {
            if a[3..].iter().any(|&n| n != 0) {
                return Err(Error::InvalidArgs);
            }
            #[cfg(target_arch="aarch64")]
            {
                // The modem-start authority, as MSS_START takes it: only the process that may start the modem seals
                // its firmware, so no other process can spend the caller's work or memory on it.
                let (authority,source)={
                    let t=p.handles.lock();
                    let authority=get_obj!(t,u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,Resource,rights::WRITE)?;
                    let source=get_obj!(t,u32::try_from(a[1]).map_err(|_|Error::BadHandle)?,Memory,rights::READ)?;
                    (authority,source)
                };
                if authority.kind!=Kind::MssStart {return Err(Error::WrongType)}
                if authority.base!=1||authority.size!=1 {return Err(Error::AccessDenied)}
                let (sealed,pin)=Memory::seal_firmware(&source,a[2],p.account.clone())
                    .inspect_err(|e|crate::println!("seal-firmware: refused {} bytes {e:?}",a[2]))?;
                let handle=incoming.one(Entry::with_rights(Object::Memory(Arc::new(sealed)),rights::READ|rights::MAP|rights::DUPLICATE|rights::TRANSFER))
                    .inspect_err(|e|crate::println!("seal-firmware: {pin:?} not handed out {e:?}"))?;
                // Printed only once the handle exists.
                crate::println!("seal-firmware: {pin:?}");
                Ok(handle)
            }
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        sys::QRTR_RECV => {
            if a[3..].iter().any(|&n| n != 0) {
                return Err(Error::InvalidArgs);
            }
            #[cfg(target_arch="aarch64")]
            {
                let (session,out)={
                    let t=p.handles.lock();
                    let session=get_obj!(t,u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,WlfwSession,rights::WRITE)?;
                    let out=get_obj!(t,u32::try_from(a[2]).map_err(|_|Error::BadHandle)?,Memory,rights::WRITE)?;
                    (session,out)
                };
                crate::board::qcom_wlfw::qrtr_receive(&session,&p,a[1],&out)
            }
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        sys::WLFW_DISCOVER => {
            let mut inputs=wlfw::inputs(&p,a)?;
            #[cfg(target_arch="aarch64")]
            {
                let acquisition=crate::board::qcom_wlfw::acquire(&p,&inputs.authority,inputs.wlan,inputs.board,inputs.backing)?;
                incoming.one_guarded_consuming(Entry::new(Object::WlfwSession(acquisition.session())),&mut inputs.reserved,||acquisition.complete_after_install())
            }
            #[cfg(not(target_arch="aarch64"))]
            {let _=inputs;Err(Error::NotSupported)}
        },
        sys::MSS_START => {
            #[cfg(target_arch="aarch64")]
            { mss::start(&p,a,crate::board::mss_start) }
            #[cfg(not(target_arch="aarch64"))]
            { Err(Error::NotSupported) }
        },
        sys::GPU_GX_CONTROL=>{
            if a[1..].iter().any(|&n|n!=0){return Err(Error::InvalidArgs);}
            #[cfg(target_arch="aarch64")]
            {
                let lease=get_obj!(p.handles.lock(),u32::try_from(a[0]).map_err(|_|Error::BadHandle)?,PowerLease,rights::WRITE)?.present(&p)?;
                crate::board::qcom_power::ensure_gx_retention(&lease,&p).map(|_|0)
            }
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        sys::PLATFORM_POWER_ACQUIRE => {
            if a[1..].iter().any(|&v|v!=0){return Err(Error::InvalidArgs);}
            let handle=u32::try_from(a[0]).map_err(|_|Error::BadHandle)?;
            // A handle to the lease itself (a driver's handoff) is authority too: the caller holds the lease from now on.
            #[cfg(target_arch = "aarch64")]
            if let Ok(lease)=get_obj!(p.handles.lock(),handle,PowerLease,rights::WRITE) {
                crate::board::qcom_power::adopt(&p,&lease)?;
                return insert(&mut incoming,Object::PowerLease(lease));
            }
            let authority=get_obj!(p.handles.lock(),handle,Resource,rights::WRITE)?;
            #[cfg(target_arch = "aarch64")]
            {
                let acquisition=crate::board::qcom_power::acquire(&p,&authority)?;
                let handle=insert(&mut incoming,Object::PowerLease(acquisition.handle()))?;
                if let Err(error)=acquisition.complete_after_install(){
                    let closed=p.handles.lock().remove(handle as u32);drop(closed);
                    return Err(error);
                }
                Ok(handle)
            }
            #[cfg(not(target_arch = "aarch64"))]
            {let _=authority;Err(Error::NotSupported)}
        }
        sys::DMA_MEMORY_NC_CREATE => {
            if a[2..].iter().any(|&v| v != 0) { return Err(Error::InvalidArgs); }
            let handle = u32::try_from(a[0]).map_err(|_| Error::BadHandle)?;
            let domain = get_obj!(p.handles.lock(), handle, Domain, rights::WRITE)?;
            #[cfg(target_arch = "aarch64")]
            {
                if !matches!(domain.as_ref(), Domain::Smmu(_)) { return Err(Error::NotSupported); }
                let memory = Memory::dma_noncached_in(a[1],p.account.clone())?;
                insert(&mut incoming,Object::Memory(Arc::new(memory)))
            }
            #[cfg(not(target_arch = "aarch64"))]
            { let _ = domain; Err(Error::NotSupported) }
        }
        sys::DMA_CACHE_SYNC => {
            if a[4] != 0 || a[5] != 0 { return Err(Error::InvalidArgs); }
            let memory = get_obj!(p.handles.lock(), a[0] as u32, Memory, rights::WRITE)?;
            memory.dma_cache_sync(a[1], a[2], a[3]).map(|_| 0)
        }
        // The ABI is reserved for the fixed PAS13 owner. Firmware execution is
        // unavailable until its watchdog and power/staging path are qualified.
        sys::AUTHENTICATE_ZAP => {
            #[cfg(target_arch="aarch64")]
            {authenticate_zap(&p,a,crate::board::qcom_pas::authenticate)}
            #[cfg(not(target_arch="aarch64"))]
            {Err(Error::NotSupported)}
        },
        sys::DEVICE_TRANSLATION_INVALIDATE => device_translation_invalidate(&p, a, crate::platform::device_translation_invalidate),
        sys::DEVICE_TIMESTAMP => device_timestamp(&p, a, crate::platform::device_timestamp),
        sys::AUDIO_CUTOFF => audio_cutoff(&p,a),
        sys::SIO_ADMAC_DENY => sio_admac_deny(&p,a),
        sys::SIO_ADMAC_GUARD => {
            use dross_abi::sio_admac_guard as g;
            crate::platform::sio_admac_deny_home()?;
            if a[1]!=g::Request::BYTES as u64||a[3]!=g::Reply::BYTES as u64||a[4..].iter().any(|&v|v!=0){return Err(Error::InvalidArgs);}
            let request=g::Request::decode(&copy_in(&p,a[0],a[1])?).ok_or(Error::InvalidArgs)?;
            let reply=crate::platform::sio_guard(&p,request)?;
            if let Err(e)=copy_out(&p,a[2],&reply.encode()){crate::platform::sio_guard_output_failed();return Err(e);}
            Ok(reply.epoch)
        },
        sys::PCIE_COLD_DENY => pcie_cold_deny(&p,a),
        sys::PCIE_DEPENDENT => crate::platform::pcie_dependent(&p,a),
        sys::DMA_DOMAIN_CREATE => {
            let r = get_obj!(p.handles.lock(), a[0] as u32, Resource, rights::WRITE)?;
            #[cfg(target_arch = "aarch64")]
            if r.kind == Kind::SocDma {
                r.check(Kind::SocDma, a[1], 1)?;
                match crate::iommu::platform_power_profile(a[1])? {
                    Some(crate::iommu::PlatformPowerProfile::Ufs)=>crate::board::qcom_power::require_ufs_owner(&p)?,
                    Some(crate::iommu::PlatformPowerProfile::Gpu)=>crate::board::qcom_power::require_gpu_owner(&p)?,
                    Some(crate::iommu::PlatformPowerProfile::Usb)=>crate::board::qcom_power::require_usb_owner(&p)?,
                    None=>{},
                }
                let domain=Domain::platform_for(&p,a[1])?;
                let restricted=domain.retained_pcie();
                let object=Object::Domain(domain);
                // TRANSFER lets a driver hand the view to its next run (owner.rs `adopt`); one handle, never duplicated.
                return if restricted {incoming.one(Entry::with_rights(object,rights::READ|rights::WRITE|rights::MAP|rights::TRANSFER))}
                    else {insert(&mut incoming,object)};
            }
            r.check(Kind::Iommu, 0, 1)?;
            if !crate::iommu::present() {
                return Err(Error::NotFound);
            }
            insert(&mut incoming, Object::Domain(Arc::new(Domain::new()?)))
        }
        sys::DMA_ATTACH => {
            let t = p.handles.lock();
            let d = get_obj!(t, a[0] as u32, Domain, rights::WRITE)?;
            let r = get_obj!(t, a[1] as u32, Resource, rights::WRITE)?;
            drop(t);
            r.check(Kind::Iommu, 0, 1)?;
            let bdf = u16::try_from(a[2]).map_err(|_| Error::InvalidArgs)?;
            if crate::iommu::bdf_kernel_owned(bdf) {
                return Err(Error::AccessDenied);
            }
            d.attach(bdf).map(|_| 0)
        }
        sys::DMA_MAP => {
            let t = p.handles.lock();
            let d = get_obj!(t, a[0] as u32, Domain, rights::MAP)?;
            // The Apps/UFS domain outlives its holder: only the process holding it now maps into it.
            #[cfg(target_arch = "aarch64")]
            if !d.held_by(&p) {
                return Err(Error::AccessDenied);
            }
            let e = t.get(a[1] as u32)?;
            let Object::Memory(m) = &e.object else {
                return Err(Error::WrongType);
            };
            let mut allowed = dma::READ | dma::WRITE;
            #[cfg(target_arch = "aarch64")]
            { allowed |= dma::EXECUTE | dma::PRIVILEGED; }
            if a[5] & !allowed != 0 {
                return Err(Error::InvalidArgs);
            }
            if e.rights & rights::MAP == 0
                || (a[5] & dma::READ != 0 && e.rights & rights::READ == 0)
                || (a[5] & dma::WRITE != 0 && (e.rights & rights::WRITE == 0 || !m.writable()))
            {
                return Err(Error::AccessDenied);
            }
            let m = m.clone();
            drop(t);
            // A device can't wait for a page: everything it may touch comes first. It writes frames themselves, so
            // they must be the memory's own, not shared copy-on-write.
            #[cfg(target_arch="aarch64")]
            if d.retained_pcie() {
                // This path accepts only already-owned contiguous backing;
                // it must not fault a pager or create COW/private pages first.
                return d.map_for(&p,m,a[2],a[3],a[4],a[5]).map(|_|0);
            }
            m.fault_in(a[2], a[3])?;
            if a[5] & dma::WRITE != 0 {
                m.ensure_private(a[2], a[3])?;
            }
            #[cfg(target_arch="aarch64")]
            return d.map_for(&p,m,a[2],a[3],a[4],a[5]).map(|_|0);
            #[cfg(not(target_arch="aarch64"))]
            d.map(m, a[2], a[3], a[4], a[5]).map(|_| 0)
        }
        sys::DMA_UNMAP => {
            let d = get_obj!(p.handles.lock(), a[0] as u32, Domain, rights::MAP)?;
            #[cfg(target_arch = "aarch64")]
            if !d.held_by(&p) {
                return Err(Error::AccessDenied);
            }
            d.unmap(a[1], a[2]).map(|_| 0)
        }
        sys::SPAWN_LINUX | sys::SPAWN_LINUX_IN | sys::SPAWN_LINUX_SERVED => {
            let (endpoint, a, served_account) = if n == sys::SPAWN_LINUX_SERVED {
                let t = p.handles.lock();
                let endpoint = get_obj!(
                    t,
                    u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                    Channel,
                    rights::READ | rights::WRITE | rights::TRANSFER
                )?;
                let account = if a[2] == 0 {
                    None
                } else {
                    Some(get_obj!(
                        t,
                        u32::try_from(a[2]).map_err(|_| Error::BadHandle)?,
                        Account,
                        rights::WRITE | rights::TRANSFER
                    )?)
                };
                drop(t);
                let bytes = copy_in(&p, a[1], 48)?;
                let mut args = [0; 6];
                for (arg, bytes) in args.iter_mut().zip(bytes.chunks_exact(8)) {
                    *arg = u64::from_le_bytes(bytes.try_into().unwrap());
                }
                (Some(endpoint), args, account)
            } else {
                (crate::supervisor::service(), a, None)
            };
            let (a, selected) = if n == sys::SPAWN_LINUX_IN {
                let account = get_obj!(
                    p.handles.lock(),
                    u32::try_from(a[0]).map_err(|_| Error::BadHandle)?,
                    Account,
                    rights::WRITE
                )?;
                let bytes = copy_in(&p, a[1], 48)?;
                let mut args = [0u64; 6];
                for (arg, bytes) in args.iter_mut().zip(bytes.chunks_exact(8)) {
                    *arg = u64::from_le_bytes(bytes.try_into().unwrap());
                }
                (args, Some(account))
            } else {
                (a, served_account)
            };
            let argv = copy_in(&p, a[1], a[2].min(64 << 10))?;
            let envp = copy_in(&p, a[3], a[4].min(64 << 10))?;
            let (image, boot) = {
                let mut t = p.handles.lock();
                let image = get_obj!(
                    t,
                    a[0] as u32,
                    Memory,
                    if n == sys::SPAWN_LINUX_SERVED {
                        rights::READ | rights::MAP | rights::TRANSFER
                    } else {
                        rights::READ
                    }
                )?;
                let boot = if a[5] != 0 {
                    if t.get(a[5] as u32)?.rights & rights::TRANSFER == 0 {
                        return Err(Error::AccessDenied);
                    }
                    Some(t.reserve_transfer(a[5] as u32)?)
                } else {
                    None
                };
                (image, boot)
            };
            let child = if let Some(endpoint) = endpoint {
                crate::supervisor::spawn_remote(
                    image,
                    &argv,
                    &envp,
                    boot.as_ref().map(|(entry, _)| entry.clone()),
                    selected,
                    endpoint,
                )
            } else {
                Err(Error::NotFound)
            };
            if let Some((boot, token)) = boot {
                let restore = if child.is_err() {
                    Some(boot)
                } else {
                    drop(boot);
                    None
                };
                let left = p
                    .handles
                    .lock()
                    .finish_transfer(a[5] as u32, token, restore);
                drop(left);
            }
            incoming.one(child?)
        }
        sys::HANDLE_FD => Err(Error::WrongType),
        sys::SYSTEM_SUSPEND => {
            let r = get_obj!(p.handles.lock(), a[0] as u32, Resource, rights::WRITE)?;
            r.check(Kind::System, 0, 1)?;
            if a[2] != dross_abi::pm::Request::BYTES as u64 || a[3..].iter().any(|&v| v != 0) {
                return Err(Error::InvalidArgs);
            }
            let request = dross_abi::pm::Request::decode(&copy_in(&p, a[1], a[2])?)?;
            crate::pm::system_suspend(request)
        }
        sys::SYSTEM_EXIT => {
            let r = get_obj!(p.handles.lock(), a[0] as u32, Resource, rights::WRITE)?;
            r.check(Kind::System, 0, 1)?;
            // a[2]: 0 ends the run (a test machine returns to its boot loader), 1 only finishes the disks, 2 powers off.
            if a[2] > 2 {
                return Err(Error::InvalidArgs);
            }
            #[cfg(feature = "apple-restart-qualification")]
            {
                if a[2] != 0 {
                    return Err(Error::NotSupported);
                }
                crate::power::off(a[1] == 0);
            }
            #[cfg(not(feature = "apple-restart-qualification"))]
            {
                crate::log_ring::flush();
                // Prepare only: the disks finish, and the caller asks a platform service to restart or power off.
                if a[2] == 1 {
                    println!("system: {} finished the disks before a platform power action", p.name);
                    crate::supervisor::unmount();
                    crate::log_ring::flush();
                    return Ok(0);
                }
                if a[2] == 2 {
                    println!("system: power off requested by {}", p.name);
                    crate::supervisor::unmount();
                    crate::log_ring::flush();
                    crate::power::soft_off();
                }
                println!("system: exit requested by {} with code {}", p.name, a[1]);
                crate::supervisor::unmount();
                crate::power::off(a[1] == 0)
            }
        }
        _ => Err(Error::BadSyscall),
    }
}
