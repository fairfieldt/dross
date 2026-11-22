// SPDX-License-Identifier: GPL-2.0-only
//! Actual kernel-only lock3 and sparse APPS/modem allocation. Unwired.
use alloc::{sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use wcn3990::{
    self as wlan,
    smem::{Item, Smem},
    smem_owner::{Epoch, HostItem, LockedMemory, LockedPartition, Payload},
};
static LOCAL_LOCK: AtomicBool = AtomicBool::new(false);
fn barrier() {
    #[cfg(not(test))]
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) }
    #[cfg(test)]
    core::sync::atomic::fence(Ordering::SeqCst);
}
struct Mapping {
    base: u64,
}
impl Mapping {
    fn read(&self, o: usize) -> wlan::Result<u32> {
        if o & 3 != 0 || o >= 0x200000 {
            return Err(wlan::Error::Range);
        }
        Ok(u32::from_le(unsafe {
            ((self.base + o as u64) as *const u32).read_volatile()
        }))
    }
    fn write(&self, o: usize, v: u32) -> wlan::Result<()> {
        if o & 3 != 0 || !(0xb9000..0x135000).contains(&o) {
            return Err(wlan::Error::Range);
        }
        unsafe { ((self.base + o as u64) as *mut u32).write_volatile(v.to_le()) }
        Ok(())
    }
}
struct Lock {
    _mapping: Arc<Mapping>,
    released: Arc<AtomicBool>,
}
impl Lock {
    #[cfg(not(test))]
    fn address() -> u64 {
        crate::mem::map_mmio(0x1f43000, 4096)
    }
    fn take(mapping: Arc<Mapping>) -> wlan::Result<Self> {
        if LOCAL_LOCK
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(wlan::Error::Busy);
        }
        let end = crate::time::now_ns().saturating_add(10_000_000);
        for _ in 0..100000 {
            let owner = lock_read();
            // Exact R11 trylock: never adopt a pre-existing APPS token as our owner.
            if owner != 1 {
                lock_write(1);
                barrier();
                if lock_read() == 1 {
                    return Ok(Self {
                        _mapping: mapping,
                        released: Arc::new(AtomicBool::new(false)),
                    });
                }
            }
            if crate::time::now_ns() >= end {
                break;
            }
            core::hint::spin_loop();
        }
        LOCAL_LOCK.store(false, Ordering::Release);
        Err(wlan::Error::Busy)
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        if lock_read() != 1 {
            return;
        }
        lock_write(0);
        barrier();
        if lock_read() == 1 {
            return;
        }
        self.released.store(true, Ordering::Release);
        LOCAL_LOCK.store(false, Ordering::Release)
    }
}
#[cfg(not(test))]
fn lock_read() -> u32 { dross_abi::io::read32(Lock::address()) }
#[cfg(not(test))]
fn lock_write(value: u32) { dross_abi::io::write32(Lock::address(), value) }
#[cfg(test)]
fn lock_read() -> u32 { adsp_tests::lock_read() }
#[cfg(test)]
fn lock_write(value: u32) { adsp_tests::lock_write(value) }
struct Access(Arc<Mapping>);
unsafe impl LockedMemory for Access {
    fn read32(&mut self, o: usize) -> wlan::Result<u32> {
        if !((o < 208) || (o >= 0x1ff000) || (0xb9000..0x135000).contains(&o)) {
            return Err(wlan::Error::Range);
        }
        self.0.read(o)
    }
    fn write32(&mut self, o: usize, v: u32) -> wlan::Result<()> {
        self.0.write(o, v)
    }
    fn release_barrier(&mut self) {
        barrier()
    }
}
pub(super) struct CrashReason {
    pub text: Option<Vec<u8>>,
    pub place: &'static str,
    pub ids: Vec<(&'static str, Vec<(u16, bool)>)>,
}
pub(super) struct Allocated {
    pub host: Vec<Payload>,
    pub remote: Option<Item>,
    _mapping: Arc<Mapping>,
}
/// No user Memory or physical address is returned. Epoch must be created by the
/// actual current MSS owner, not by an allocation snapshot or a request field.
pub(super) struct Session {
    mapping: Arc<Mapping>,
    /// The modem's outbound SMP2P item, once it exists: (offset, size, cached), published by `remote_known`.
    remote_at: [AtomicUsize; 3],
    remote_known: AtomicBool,
}
impl Session {
    /// # Safety
    /// Actual admitted no-map SMEM range has a sole NC kernel alias installed by
    /// fixed paging_mss::map_mss(Smem); no WB alias exists. The caller owns MSS
    /// lifecycle/BootGuard and every subsequent typed payload view remains pinned.
    pub(super) unsafe fn new(base: u64) -> wlan::Result<Self> {
        if base != crate::paging::DEVICE_MAP + 0x86000000 {
            return Err(wlan::Error::Range);
        }
        Ok(Self {
            mapping: Arc::new(Mapping { base }),
            remote_at: [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)],
            remote_known: AtomicBool::new(false),
        })
    }
    pub(super) fn snapshot_remote(
        &self,
        epoch: u64,
    ) -> qcom_mss::Result<Option<qcom_mss::smp2p::Snapshot>> {
        // Finding the item takes the SMEM lock, reads the header and the 4 KiB table footer word by word through
        // the uncached mapping and walks the partition: about 0.8 ms on the 6T, every ownership check
        // (results/oneplus-6t/port-20261112/console-11.log). SMEM allocations are never moved or freed within a
        // boot, so once the modem has allocated item 435 its place is kept; until then every call looks again.
        if !self.remote_known.load(Ordering::Acquire) {
            let scope = self
                .lookup_remote(435)
                .map_err(|_| qcom_mss::Error::Backend)?;
            let Some(item) = scope.remote else {
                return Ok(None);
            };
            self.remote_at[0].store(item.offset, Ordering::Relaxed);
            self.remote_at[1].store(item.size, Ordering::Relaxed);
            self.remote_at[2].store(item.cached as usize, Ordering::Relaxed);
            self.remote_known.store(true, Ordering::Release);
        }
        let item = Item {
            offset: self.remote_at[0].load(Ordering::Relaxed),
            size: self.remote_at[1].load(Ordering::Relaxed),
            cached: self.remote_at[2].load(Ordering::Relaxed) != 0,
        };
        // The session's mapping pins the uncached SMEM alias for as long as the view lives.
        let view = unsafe {
            qcom_mss::smp2p_volatile::Remote::new(
                (self.mapping.base + item.offset as u64) as *const u8,
                item.size,
                &*self.mapping,
                epoch,
            )
        }?;
        Ok(view.snapshot()?)
    }
    /// The modem's crash text: SMEM item 421, which Linux qcom_q6v5 prints after
    /// the fatal SMP2P bit, from the global partition or else the APPS-MSS pair.
    /// Reads the header, the table and those partitions only, without the
    /// remote lock (as qcom_smem_get does), and writes nothing. When neither
    /// holds it, the item ids of both are returned instead.
    pub(super) fn crash_reason(&self, limit: usize) -> wlan::Result<CrashReason> {
        let mut data = vec![0; 0x200000];
        let header = [0..208, 0x1ff000..0x200000];
        for r in header.clone() {
            for o in r.step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
        }
        let smem = Smem::parse_sparse(&data, &header)?;
        let parts = [("global", smem.global_geometry()?), ("pair", smem.partition_geometry(1)?)];
        let mut report = CrashReason { text: None, place: "", ids: Vec::new() };
        for (place, part) in parts {
            let Some(part) = part else { continue };
            if place == "pair" && (part.host0 == 0xfffe || part.host1 == 0xfffe) {
                continue;
            }
            let range = part.offset..part.offset + part.size;
            if range.start & 3 != 0 || range.end > 0x1ff000 {
                return Err(wlan::Error::Range);
            }
            for o in range.clone().step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
            let valid = [header[0].clone(), range, header[1].clone()];
            if let Some(item) = part.item_sparse(&data, &valid, 421)? {
                let text = &data[item.offset..item.offset + item.size];
                let end = text.iter().position(|&b| b == 0).unwrap_or(text.len()).min(limit);
                report.text = Some(text[..end].to_vec());
                report.place = place;
                return Ok(report);
            }
            report.ids.push((place, part.item_ids_sparse(&data, &valid)?));
        }
        Ok(report)
    }
    /// Allocate (or find) the IPA's shared-memory item 497, 8192 uncached bytes of the APPS/modem partition, under
    /// the same hardware lock and owner discipline as the link's own items and with the IPA's dedicated epoch: only
    /// `HostItem::Ipa497` is reachable from it. A new item's payload starts on a page boundary, so its pages hold
    /// no other allocation; an existing one is returned as it is. Returns the item after the allocator published
    /// and the item was read back. The item is never freed (SMEM has no free).
    pub(super) fn allocate_ipa(&self) -> wlan::Result<Item> {
        let lock = Lock::take(self.mapping.clone())?;
        let released = lock.released.clone();
        let mut data = vec![0; 0x200000];
        for r in [0..208, 0x1ff000..0x200000] {
            for o in r.step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
        }
        let valid = [0..208, 0x1ff000..0x200000];
        let p = Smem::parse_sparse(&data, &valid)?.partition_geometry(1)?.ok_or(wlan::Error::Missing)?;
        // SAFETY: the IPA owner holds its lease and authenticated firmware, and this is its first SMEM allocation
        // in this boot; the fixed nonzero id carries no authority beyond choosing item 497.
        let epoch = unsafe { Epoch::ipa_memory(1) }?;
        // SAFETY: the lock is held from here to `finish`, and Access is this session's fixed NC mapping.
        let mut owner = unsafe { LockedPartition::new(Access(self.mapping.clone()), lock, p, epoch) }?;
        // Its payload must start on a page of its own: the IPA translates the pages that contain it, so nothing
        // of a neighbouring allocation may share them. padding_hdr is what makes that true of a fresh item.
        owner.ensure_padded(HostItem::Ipa497, 4096)?;
        let host = owner.finish()?;
        if !released.load(Ordering::Acquire) {
            return Err(wlan::Error::Uncertain);
        }
        host.iter().find(|h| h.kind() == HostItem::Ipa497).map(|h| h.item()).ok_or(wlan::Error::Missing)
    }
    /// One item of the APPS/modem partition, found under the SMEM hardware lock and read only: no allocation,
    /// no payload write, no new epoch. The IPA's v3.5.1 SMEM item (497) is looked up this way; Linux's
    /// `qcom_smem_alloc` only allocates it when it is missing, which needs an allocating epoch this kernel does
    /// not yet grant to the IPA (see qcom_ipa_mem).
    pub(super) fn find(&self, id: u16) -> wlan::Result<Option<Item>> {
        let lock = Lock::take(self.mapping.clone())?;
        let released = lock.released.clone();
        let mut data = vec![0; 0x200000];
        for r in [0..208, 0x1ff000..0x200000] {
            for o in r.step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
        }
        let valid = [0..208, 0x1ff000..0x200000];
        let Some(p) = Smem::parse_sparse(&data, &valid)?.partition_geometry(1)? else { return Ok(None) };
        // SAFETY: the hardware lock is held from here to `finish`, and Access is this session's fixed NC mapping.
        let mut owner = unsafe { LockedPartition::new_readonly(Access(self.mapping.clone()), lock, p) }?;
        let item = owner.find_remote(id)?;
        let _ = owner.finish()?;
        if !released.load(Ordering::Acquire) {
            return Err(wlan::Error::Uncertain);
        }
        Ok(item)
    }
    fn lookup_remote(&self, id: u16) -> wlan::Result<Allocated> {
        let lock = Lock::take(self.mapping.clone())?;
        let released = lock.released.clone();
        let mut data = vec![0; 0x200000];
        for r in [0..208, 0x1ff000..0x200000] {
            for o in r.step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
        }
        let valid = [0..208, 0x1ff000..0x200000];
        let p = Smem::parse_sparse(&data, &valid)?
            .partition_geometry(1)?
            .ok_or(wlan::Error::Missing)?;
        let mut owner =
            unsafe { LockedPartition::new_readonly(Access(self.mapping.clone()), lock, p) }?;
        let remote = owner.find_remote(id)?;
        let host = owner.finish()?;
        if !released.load(Ordering::Acquire) {
            return Err(wlan::Error::Uncertain);
        }
        Ok(Allocated {
            host,
            remote,
            _mapping: self.mapping.clone(),
        })
    }
    /// QCOM_IPC ALLOCATE: one host item of the modem pair, found or allocated under the hardware lock, as
    /// `allocate` does for the kernel's own session. Returns its SMEM offset; an item that exists is returned as is.
    pub(super) fn ensure(&self, kind: HostItem) -> wlan::Result<usize> {
        let lock = Lock::take(self.mapping.clone())?;
        let released = lock.released.clone();
        let mut data = vec![0; 0x200000];
        for r in [0..208, 0x1ff000..0x200000] {
            for o in r.step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
        }
        let valid = [0..208, 0x1ff000..0x200000];
        let p = Smem::parse_sparse(&data, &valid)?.partition_geometry(1)?.ok_or(wlan::Error::Missing)?;
        // The epoch names which items the owner may allocate; the service, not this call, keeps the remote's order.
        // SAFETY: a fixed nonzero id, as an Epoch carries no authority beyond choosing the item set.
        let epoch = unsafe {
            if kind == HostItem::Smp2p428 { Epoch::mss_preparation(1) } else { Epoch::authenticated_glink(1) }
        }?;
        // SAFETY: the lock is held from here to `finish`; Access is this session's fixed mapping.
        let mut owner = unsafe { LockedPartition::new(Access(self.mapping.clone()), lock, p, epoch) }?;
        owner.ensure(kind)?;
        let host = owner.finish()?;
        if !released.load(Ordering::Acquire) {
            return Err(wlan::Error::Uncertain);
        }
        host.iter().find(|h| h.kind() == kind).map(|h| h.offset()).ok_or(wlan::Error::Missing)
    }
    pub(super) fn allocate(&self, epoch: Epoch) -> wlan::Result<Allocated> {
        let lock = Lock::take(self.mapping.clone())?;
        let released = lock.released.clone();
        // Current-boot global/version and table footer only; never sweep XPU holes.
        let mut data = vec![0; 0x200000];
        for r in [0..208, 0x1ff000..0x200000] {
            for o in r.step_by(4) {
                data[o..o + 4].copy_from_slice(&self.mapping.read(o)?.to_le_bytes())
            }
        }
        let valid = [0..208, 0x1ff000..0x200000];
        let p = Smem::parse_sparse(&data, &valid)?
            .partition_geometry(1)?
            .ok_or(wlan::Error::Missing)?;
        let authenticated = epoch.is_authenticated_glink();
        let mut owner =
            unsafe { LockedPartition::new(Access(self.mapping.clone()), lock, p, epoch) }?;
        let remote = owner.find_remote(if authenticated { 480 } else { 435 })?;
        if authenticated {
            owner.ensure(HostItem::GlinkDescriptor478)?;
            owner.ensure(HostItem::GlinkTx479)?
        } else {
            owner.ensure(HostItem::Smp2p428)?
        }
        let host = owner.finish()?;
        if !released.load(Ordering::Acquire) {
            return Err(wlan::Error::Uncertain);
        }
        Ok(Allocated {
            host,
            remote,
            _mapping: self.mapping.clone(),
        })
    }
}

/// Host item428 receipt. Peer messages cannot manufacture `published` ownership.
pub(super) struct Smp2p {
    scope: Allocated,
    epoch: u64,
    published: bool,
}
impl Smp2p {
    pub(super) fn from_scope(scope: Allocated, epoch: u64) -> wlan::Result<Self> {
        if scope.host.len() != 1
            || scope.host[0].kind() != HostItem::Smp2p428
            || scope.host[0].epoch() != epoch
        {
            return Err(wlan::Error::Correlation);
        }
        Ok(Self {
            scope,
            epoch,
            published: false,
        })
    }
    pub(super) fn initialize(&mut self) -> qcom_mss::Result<()> {
        if self.published {
            return Err(qcom_mss::Error::State);
        }
        let p = self.scope.host[0];
        let mut local = unsafe {
            qcom_mss::smp2p_volatile::Local::new(
                (self.scope._mapping.base + p.offset() as u64) as *mut u8,
                p.bytes(),
                &self.scope,
                self.epoch,
            )
        }?;
        if local.publish_initial()? {
            kick_smp2p()
        }
        self.published = true;
        Ok(())
    }
    pub(super) fn observe(
        &mut self,
        session: &Session,
        receiver: &mut qcom_mss::smp2p::Receiver,
    ) -> qcom_mss::Result<qcom_mss::smp2p::Effects> {
        if !self.published {
            return Err(qcom_mss::Error::State);
        }
        let p = self.scope.host[0];
        let mut local = unsafe {
            qcom_mss::smp2p_volatile::Local::resume_published(
                (self.scope._mapping.base + p.offset() as u64) as *mut u8,
                p.bytes(),
                &self.scope,
                self.epoch,
            )
        }?;
        let flags = self
            .scope
            ._mapping
            .read(p.offset() + 16)
            .map_err(|_| qcom_mss::Error::Backend)?;
        let remote = session.snapshot_remote(self.epoch)?;
        let effects = receiver.observe(self.epoch, remote, flags)?;
        let mut changed = local.negotiate_features(effects.negotiated_features)?;
        if let Some(flags) = effects.ack_flags {
            changed |= local.acknowledge_restart(flags & 2 != 0)?
        }
        if changed {
            kick_smp2p()
        }
        Ok(effects)
    }
}
/// One ring of the APCS IPC register (QCOM_IPC RING): the bits a caller may name are checked by the caller.
pub(super) fn ring(mask: u32) {
    barrier();
    let address = crate::mem::map_mmio(0x17990000, 4096) + 12;
    dross_abi::io::write32(address, mask);
    dross_abi::io::write32(address, 0);
    barrier()
}
fn kick_smp2p() {
    barrier();
    let address = crate::mem::map_mmio(0x17990000, 4096) + 12;
    dross_abi::io::write32(address, 1 << 14);
    dross_abi::io::write32(address, 0);
    barrier()
}

/// Fused scoped FIFO operations. No writable descriptor or allocator page is
/// exported even when payload boundaries share those physical pages.
pub(super) struct Glink {
    scope: Allocated,
    epoch: Epoch,
    tx: Payload,
    desc: Payload,
    rx: Option<Item>,
    head: u32,
    tail: u32,
    uncertain: bool,
}
impl Glink {
    /// Called only after actual auth4+fresh ready, with this epoch's live power.
    pub(super) fn attach(session: &Session, epoch: Epoch) -> wlan::Result<Self> {
        if !epoch.is_authenticated_glink() {
            return Err(wlan::Error::Correlation);
        }
        let id = epoch.id();
        let scope = session.allocate(unsafe { Epoch::authenticated_glink(id) }?)?;
        let tx = *scope
            .host
            .iter()
            .find(|p| p.kind() == HostItem::GlinkTx479)
            .ok_or(wlan::Error::Missing)?;
        let desc = *scope
            .host
            .iter()
            .find(|p| p.kind() == HostItem::GlinkDescriptor478)
            .ok_or(wlan::Error::Missing)?;
        let mut edge = unsafe {
            wcn3990::glink_edge::Descriptor::new(
                (scope._mapping.base + desc.offset() as u64) as *mut u8,
                desc.bytes(),
                &scope,
                &epoch,
            )
        }?;
        edge.activate()?;
        let rx = scope.remote;
        Ok(Self {
            scope,
            epoch,
            tx,
            desc,
            rx,
            head: 0,
            tail: 0,
            uncertain: false,
        })
    }
    fn edge(&self) -> wlan::Result<wcn3990::glink_edge::Descriptor<'_>> {
        if self.uncertain {
            return Err(wlan::Error::Uncertain);
        }
        unsafe {
            wcn3990::glink_edge::Descriptor::resume_active(
                (self.scope._mapping.base + self.desc.offset() as u64) as *mut u8,
                self.desc.bytes(),
                &self.scope,
                &self.epoch,
                self.head,
                self.tail,
            )
        }
    }
    pub(super) fn indices(&mut self) -> wlan::Result<wcn3990::glink_edge::Indices> {
        let r = self.edge().and_then(|mut e| e.indices());
        if r.is_err() {
            self.uncertain = true
        }
        r
    }
    pub(super) fn refresh_rx(&mut self, session: &Session) -> wlan::Result<bool> {
        let remote = session.lookup_remote(480)?.remote;
        if self.rx.is_some() && remote != self.rx {
            self.uncertain = true;
            return Err(wlan::Error::Uncertain);
        }
        self.rx = remote;
        Ok(remote.is_some())
    }
    pub(super) fn rx_available(&mut self)->wlan::Result<usize>{
        let indices=self.indices()?;
        if self.rx.is_none(){return Ok(0)}
        Ok(((indices.rx_head+16384-self.tail)%16384)as usize)
    }
    pub(super) fn kick(&mut self)->wlan::Result<()>{self.indices()?;kick_glink();Ok(())}
    pub(super) fn read_notification(&mut self)->wlan::Result<()>{
        self.write_reserved(&[13,0,0,0,0,0,0,0],8)
    }
    pub(super) fn write(&mut self,bytes:&[u8])->wlan::Result<()>{self.write_reserved(bytes,16)}
    fn write_reserved(&mut self, bytes: &[u8], reserve:usize) -> wlan::Result<()> {
        let indices = self.indices()?;
        let used = (self.head + 16384 - indices.tx_tail) % 16384;
        let padded = bytes.len().checked_add(7).ok_or(wlan::Error::Range)? & !7;
        if bytes.is_empty() || padded > 16384usize.saturating_sub(used as usize + reserve) {
            return Err(wlan::Error::Busy);
        }
        self.uncertain = true;
        for n in 0..padded {
            let at = self.tx.offset() + (self.head as usize + n) % 16384;
            unsafe {
                ((self.scope._mapping.base + at as u64) as *mut u8)
                    .write_volatile(bytes.get(n).copied().unwrap_or(0))
            }
        }
        barrier();
        let next = (self.head + padded as u32) % 16384;
        // Use the retained receipt directly while the outer operation is uncertain.
        let mut edge = unsafe {
            wcn3990::glink_edge::Descriptor::resume_active(
                (self.scope._mapping.base + self.desc.offset() as u64) as *mut u8,
                32,
                &self.scope,
                &self.epoch,
                self.head,
                self.tail,
            )
        }?;
        edge.publish_tx_head(next)?;
        self.head = next;
        barrier();
        kick_glink();
        self.uncertain = false;
        Ok(())
    }
    pub(super) fn peek(&mut self, offset: usize, count: usize) -> wlan::Result<Vec<u8>> {
        let indices = self.indices()?;
        let available = (indices.rx_head + 16384 - self.tail) % 16384;
        if offset
            .checked_add(count)
            .is_none_or(|n| n > available as usize)
        {
            return Err(wlan::Error::Length);
        }
        let rx = self.rx.ok_or(wlan::Error::Busy)?;
        let mut bytes = vec![0; count];
        for (n, b) in bytes.iter_mut().enumerate() {
            let at = rx.offset + (self.tail as usize + offset + n) % 16384;
            *b = unsafe { ((self.scope._mapping.base + at as u64) as *const u8).read_volatile() }
        }
        barrier();
        Ok(bytes)
    }
    pub(super) fn consume(&mut self, count: usize) -> wlan::Result<()> {
        let indices = self.indices()?;
        let available = (indices.rx_head + 16384 - self.tail) % 16384;
        if count == 0 || count & 7 != 0 || count > available as usize {
            return Err(wlan::Error::Length);
        }
        let next = (self.tail + count as u32) % 16384;
        self.uncertain = true;
        barrier();
        let mut edge = unsafe {
            wcn3990::glink_edge::Descriptor::resume_active(
                (self.scope._mapping.base + self.desc.offset() as u64) as *mut u8,
                32,
                &self.scope,
                &self.epoch,
                self.head,
                self.tail,
            )
        }?;
        edge.publish_rx_tail(next)?;
        self.tail = next;
        self.uncertain = false;
        Ok(())
    }
}
fn kick_glink() {
    barrier();
    let address = crate::mem::map_mmio(0x17990000, 4096) + 12;
    dross_abi::io::write32(address, 1 << 12);
    dross_abi::io::write32(address, 0);
    barrier()
}

/// Separate read-only view for the fixed ADSP inventory. This deliberately does
/// not implement LockedMemory, widen Access's modem write scope, create an
/// Epoch, allocate SMEM items or expose payload views.
struct AdspReadOnly<'a, V: Fn() -> Result<(), dross_abi::Error>> {
    mapping: Arc<Mapping>,
    verify: &'a V,
}
impl<V: Fn() -> Result<(), dross_abi::Error>> super::qcom_adsp_inventory_model::ReadOnly for AdspReadOnly<'_, V> {
    fn verify(&self) -> Result<(), dross_abi::Error> {
        (self.verify)()?;
        if !LOCAL_LOCK.load(Ordering::Acquire) || lock_read() != 1 { return Err(dross_abi::Error::Busy); }
        Ok(())
    }
    fn read32(&mut self, scope: super::qcom_adsp_inventory_model::ReadScope, offset: usize) -> Result<u32, dross_abi::Error> {
        if !scope.permits(offset) { return Err(dross_abi::Error::AccessDenied); }
        #[cfg(test)]
        adsp_tests::record_read(offset);
        self.mapping.read(offset).map_err(|_| dross_abi::Error::InvalidArgs)
    }
}
#[cfg(test)]
pub(super) fn adsp_inventory(
    readonly: &crate::paging::smem_readonly::Mapping,
    verify: impl Fn() -> Result<(), dross_abi::Error>,
) -> Result<super::qcom_adsp_inventory_model::wire::Snapshot, dross_abi::Error> {
    adsp_inventory_diagnosed(readonly, verify, &mut super::qcom_adsp_inventory_model::Diagnostic::default())
}
pub(super) fn adsp_inventory_diagnosed(
    readonly: &crate::paging::smem_readonly::Mapping,
    verify: impl Fn() -> Result<(), dross_abi::Error>,
    diagnostic: &mut super::qcom_adsp_inventory_model::Diagnostic,
) -> Result<super::qcom_adsp_inventory_model::wire::Snapshot, dross_abi::Error> {
    verify()?;
    diagnostic.phase = super::qcom_adsp_inventory_model::Phase::Lock;
    let mapping = Arc::new(Mapping { base: readonly.base() });
    // This is the actual existing singleton/hardware owner, not a second
    // lock token or a read-only parser pretending it owns allocation metadata.
    let lock = Lock::take(mapping.clone()).map_err(|_| dross_abi::Error::Busy)?;
    let released = lock.released.clone();
    let result = super::qcom_adsp_inventory_model::capture(&mut AdspReadOnly { mapping, verify: &verify }, diagnostic);
    drop(lock);
    diagnostic.released = released.load(Ordering::Acquire);
    if !diagnostic.released { diagnostic.phase = super::qcom_adsp_inventory_model::Phase::LockRelease; return Err(dross_abi::Error::Busy); }
    if let Err(error) = verify() { diagnostic.phase = super::qcom_adsp_inventory_model::Phase::AfterRelease; return Err(error); }
    result
}

#[cfg(test)]
#[path = "qcom_adsp_inventory_tests.rs"]
mod adsp_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use wlan::smem::Partition;
    fn fixture() -> (Glink, Vec<u32>) {
        let mut words = vec![0u32; 0x200000 / 4];
        let base = words.as_mut_ptr() as u64;
        let bytes = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, 0x200000) };
        let p = 0xb9000;
        bytes[p..p + 4].copy_from_slice(b"$PRT");
        bytes[p + 6..p + 8].copy_from_slice(&1u16.to_le_bytes());
        bytes[p + 8..p + 12].copy_from_slice(&0x7c000u32.to_le_bytes());
        bytes[p + 12..p + 16].copy_from_slice(&32u32.to_le_bytes());
        bytes[p + 16..p + 20].copy_from_slice(&0x7c000u32.to_le_bytes());
        let mapping = Arc::new(Mapping { base });
        let part = Partition {
            offset: p,
            size: 0x7c000,
            host0: 0,
            host1: 1,
            cacheline: 32,
        };
        let epoch = unsafe { Epoch::authenticated_glink(1) }.unwrap();
        let mut owner =
            unsafe { LockedPartition::new(Access(mapping.clone()), (), part, epoch) }.unwrap();
        owner.ensure(HostItem::GlinkDescriptor478).unwrap();
        owner.ensure(HostItem::GlinkTx479).unwrap();
        let host = owner.finish().unwrap();
        let desc = host[0];
        let tx = host[1];
        let scope = Allocated {
            host,
            remote: Some(Item {
                offset: 0xc0000,
                size: 16384,
                cached: false,
            }),
            _mapping: mapping,
        };
        let epoch = unsafe { Epoch::authenticated_glink(1) }.unwrap();
        let mut edge = unsafe {
            wlan::glink_edge::Descriptor::new(
                (base + desc.offset() as u64) as *mut u8,
                32,
                &scope,
                &epoch,
            )
        }
        .unwrap();
        edge.activate().unwrap();
        (
            Glink {
                rx: scope.remote,
                scope,
                epoch,
                tx,
                desc,
                head: 0,
                tail: 0,
                uncertain: false,
            },
            words,
        )
    }
    #[test]
    fn scoped_fifo_wraps_payload_and_preserves_peer_indices() {
        let (mut edge, mut words) = fixture();
        let d = edge.desc.offset() / 4;
        words[d] = 16368;
        words[d + 1] = 16376;
        words[d + 2] = 16376;
        words[d + 3] = 8;
        edge.head = 16376;
        edge.tail = 16376;
        edge.write(&[0x5a; 16]).unwrap();
        assert_eq!(edge.head, 8);
        assert_eq!(words[d], 16368);
        assert_eq!(words[d + 3], 8);
        let tx = edge.tx.offset();
        let data = unsafe { core::slice::from_raw_parts(words.as_ptr() as *const u8, 0x200000) };
        assert_eq!(&data[tx + 16376..tx + 16384], &[0x5a; 8]);
        assert_eq!(&data[tx..tx + 8], &[0x5a; 8]);
        let data =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr() as *mut u8, 0x200000) };
        data[0xc0000 + 16376..0xc0000 + 16384].fill(0x11);
        data[0xc0000..0xc0008].fill(0x22);
        assert_eq!(
            edge.peek(0, 16).unwrap(),
            [0x11; 8].into_iter().chain([0x22; 8]).collect::<Vec<_>>()
        );
        edge.consume(16).unwrap();
        assert_eq!(words[d + 2], 8);
        assert_eq!(words[d + 3], 8);
    }
    #[test]
    fn scoped_fifo_backpressure_and_foreign_writer_never_replay() {
        let (mut edge, mut words) = fixture();
        let d = edge.desc.offset() / 4;
        words[d] = 8;
        assert_eq!(edge.write(&[1; 8]), Err(wlan::Error::Busy));
        assert_eq!(words[d + 1], 0);
        words[d] = 0;
        edge.write(&[2; 8]).unwrap();
        words[d + 1] = 16;
        assert_eq!(edge.write(&[3; 8]), Err(wlan::Error::Uncertain));
        assert!(edge.uncertain);
        assert_eq!(words[d + 1], 16);
    }
}

#[path="qcom_adsp_smem.rs"]
pub(super) mod adsp;
