// SPDX-License-Identifier: GPL-2.0-only
//! One bootstrap-issued writable PMGR page, one live Process/slot at a time
//! and one nondelegable Memory derivation per claim. When the owner exits or
//! closes its slot, a later holder of the grant may claim the page again (a
//! restarted owner service). No PMGR MMIO is performed by this ledger.
use crate::{
    memory::Memory,
    object::{Entry, Object},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use bootinfo::apple_pmgr::{BASE, PAGE_BYTES};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, rights};
use spin::{Mutex, Once};
pub(crate) struct Writer {
    process: Arc<Process>,
    resource: Arc<Resource>,
    slot: u32,
    _memory: Arc<Memory>,
    closed: AtomicBool,
}
impl Writer {
    pub(crate) fn owner(&self, p: &Arc<Process>, r: &Arc<Resource>, h: u32) -> bool {
        Arc::ptr_eq(&self.process, p) && Arc::ptr_eq(&self.resource, r) && self.slot == h
    }
    pub(crate) fn belongs(&self, p: &Arc<Process>) -> bool {
        Arc::ptr_eq(&self.process, p)
    }
    pub(crate) fn live(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && !self.process.is_dying()
    }
    fn close(&self, p: &Process, h: u32, e: &Entry) {
        if core::ptr::eq(p, &*self.process)
            && h == self.slot
            && matches!(&e.object,Object::Resource(r) if Arc::ptr_eq(r,&self.resource))
        {
            self.closed.store(true, Ordering::Release);
        }
    }
}
pub(crate) struct Ledger {
    issued: Once<Arc<Resource>>,
    owner: Mutex<Option<&'static Writer>>,
}
pub(crate) static LEDGER: Ledger = Ledger::new();
impl Ledger {
    const fn new() -> Self {
        Self {
            issued: Once::new(),
            owner: Mutex::new(None),
        }
    }
    pub(crate) fn issue(&self) -> Option<Arc<Resource>> {
        let mut mine = false;
        let r = self.issued.call_once(|| {
            mine = true;
            Arc::new(Resource {
                kind: Kind::Physical,
                base: BASE,
                size: PAGE_BYTES,
            })
        });
        mine.then(|| r.clone())
    }
    pub(crate) fn map(
        &'static self,
        p: &Arc<Process>,
        h: u32,
        phys: u64,
        size: u64,
    ) -> Result<Option<Entry>, Error> {
        if !self.issued.is_completed()
            || phys >= BASE + PAGE_BYTES
            || phys.checked_add(size).is_none_or(|end| end <= BASE)
        {
            return Ok(None);
        }
        // Any overlap is checked, including a broad/root Physical alias. There
        // was no writable derivation before issue: bootstrap records it first.
        let mut handles = p.handles.lock();
        let e = handles.get_mut(h)?;
        let Object::Resource(r) = &e.object else {
            return Err(Error::WrongType);
        };
        // Existing read-only physical grants remain observation authority.
        // MEM_PHYSICAL preserves this rights ceiling in its derived Memory.
        if e.rights & rights::WRITE == 0 {
            return Ok(None);
        }
        if phys != BASE || size != PAGE_BYTES {
            return Err(Error::AccessDenied);
        }
        if !Arc::ptr_eq(r, self.issued.get().unwrap())
            || e.rights & (rights::READ | rights::WRITE) != (rights::READ | rights::WRITE)
            || p.is_dying()
        {
            return Err(Error::AccessDenied);
        }
        let mut slot = self.owner.lock();
        // A dead claim's mappings went with its address space; sessions bound
        // to its Writer see it not live and fail closed. Each claim leaks one
        // small Writer, which those sessions may still reference.
        if slot.is_some_and(|w| w.live()) {
            return Err(Error::Busy);
        }
        // No Memory or source-capability transfer/duplicate can escape this
        // claim. Device Memory has no reclaiming physical-frame destructor.
        let memory = Arc::new(Memory::device(BASE, PAGE_BYTES));
        let writer = alloc::boxed::Box::leak(alloc::boxed::Box::new(Writer {
            process: p.clone(),
            resource: r.clone(),
            slot: h,
            _memory: memory.clone(),
            closed: AtomicBool::new(false),
        }));
        e.rights &= !(rights::TRANSFER | rights::DUPLICATE);
        *slot = Some(writer);
        Ok(Some(Entry::with_rights(
            Object::Memory(memory),
            rights::READ | rights::WRITE | rights::MAP,
        )))
    }
    pub(crate) fn authenticate(&self, p: &Arc<Process>, h: u32) -> Result<&'static Writer, Error> {
        let handles = p.handles.lock();
        let e = handles.get(h)?;
        let Object::Resource(r) = &e.object else {
            return Err(Error::WrongType);
        };
        if e.rights & (rights::READ | rights::WRITE) != (rights::READ | rights::WRITE) {
            return Err(Error::AccessDenied);
        }
        let writer = self
            .owner
            .lock()
            .as_ref()
            .copied()
            .ok_or(Error::NotSupported)?;
        if !writer.owner(p, r, h) || !writer.live() {
            return Err(Error::AccessDenied);
        }
        Ok(writer)
    }
    /// A PROCESS_MAP does not transfer a handle. Check the actual target too.
    /// Device windows preserve their physical extent; RAM slices/compositions
    /// cannot contain a device. Address-space copying already rejects !is_ram.
    pub(crate) fn permit_mapping(
        &self,
        p: &Arc<Process>,
        memory: &Memory,
        held_rights: u32,
    ) -> Result<(), Error> {
        // Map/protect/VM_MEMORY preserve held_rights, so a read-only alias can
        // neither gain WRITE now nor derive it through an address-space lookup.
        if held_rights & rights::WRITE == 0 {
            return Ok(());
        }
        if !memory.uncached() {
            return Ok(());
        }
        let phys = memory.page_phys(0);
        if phys >= BASE + PAGE_BYTES
            || phys
                .checked_add(memory.size())
                .is_some_and(|end| end <= BASE)
        {
            return Ok(());
        }
        let owner = self.owner.lock();
        if owner.as_ref().is_some_and(|w| w.belongs(p) && w.live()) {
            Ok(())
        } else {
            Err(Error::AccessDenied)
        }
    }
    pub(crate) fn closed(&self, p: &Process, h: u32, e: &Entry) {
        if let Some(w) = *self.owner.lock() {
            w.close(p, h, e);
        }
    }
    #[cfg(feature = "audit-test")]
    pub(crate) fn fixture() -> &'static Self {
        alloc::boxed::Box::leak(alloc::boxed::Box::new(Self::new()))
    }
}
pub(crate) fn map(p: &Arc<Process>, h: u32, phys: u64, size: u64) -> Result<Option<Entry>, Error> {
    LEDGER.map(p, h, phys, size)
}
pub(crate) fn closed(p: &Process, h: u32, e: &Entry) {
    LEDGER.closed(p, h, e)
}

pub(crate) fn permit_mapping(
    p: &Arc<Process>,
    memory: &Memory,
    held_rights: u32,
) -> Result<(), Error> {
    LEDGER.permit_mapping(p, memory, held_rights)
}
