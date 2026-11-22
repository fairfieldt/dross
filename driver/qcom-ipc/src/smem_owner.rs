//! Kernel-private APPS/modem allocator publication. No broad writable SMEM grant.
//! qcom_smem_alloc_private and R11 msm_smem; custody/epoch are caller obligations.
use crate::{
    Error, Result,
    smem::{Item, Partition},
};
use alloc::{vec, vec::Vec};
use core::{mem::ManuallyDrop, ops::Range};
const SMEM_BYTES: usize = 0x20_0000;
const MAX_ENTRIES: usize = 512;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostItem {
    Smp2p428,
    GlinkDescriptor478,
    GlinkTx479,
}
impl HostItem {
    pub fn id(self) -> u16 {
        match self {
            Self::Smp2p428 => 428,
            Self::GlinkDescriptor478 => 478,
            Self::GlinkTx479 => 479,
        }
    }
    pub fn bytes(self) -> usize {
        match self {
            Self::Smp2p428 => 340,
            Self::GlinkDescriptor478 => 32,
            Self::GlinkTx479 => 16384,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Purpose {
    ReadOnly,
    MssPreparation,
    AuthenticatedGlink,
}
/// A platform receipt, never derivable from initialized SMEM metadata alone.
pub struct Epoch {
    id: u64,
    purpose: Purpose,
}
impl Epoch {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn is_authenticated_glink(&self) -> bool {
        self.purpose == Purpose::AuthenticatedGlink
    }
    /// # Safety
    /// Actual exclusive MSS/reset owner has quiesced the previous remote epoch,
    /// holds its reset/power resources, and will boot only this fresh epoch. A
    /// failed/denied read or absent GLINK item is not proof of stopped execution.
    pub unsafe fn mss_preparation(id: u64) -> Result<Self> {
        if id == 0 {
            return Err(Error::Range);
        }
        Ok(Self { id, purpose: Purpose::MssPreparation })
    }
    /// # Safety
    /// Actual current MSS authentication4 + fresh SMP2P ready have been observed,
    /// active power held, and this is the first host GLINK attach in that epoch.
    pub unsafe fn authenticated_glink(id: u64) -> Result<Self> {
        if id == 0 {
            return Err(Error::Range);
        }
        Ok(Self { id, purpose: Purpose::AuthenticatedGlink })
    }
}
/// The kernel-private backend owns scoped volatile NC access while continuously
/// holding actual SDM845 hwlock3 (source PA1f43000, APPS token1). It admits only
/// the APPS/modem partition, allocator headers and this operation's unpublished
/// new payload. It never exposes metadata writes as user Memory WRITE rights.
/// # Safety
/// Every method retains that real lock and mapping/epoch custody. read32/write32
/// perform aligned volatile LE accesses, never a vectorized Device-memory copy.
pub unsafe trait LockedMemory {
    fn read32(&mut self, smem_offset: usize) -> Result<u32>;
    fn write32(&mut self, smem_offset: usize, value: u32) -> Result<()>;
    fn release_barrier(&mut self);
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Payload {
    kind: HostItem,
    item: Item,
    epoch: u64,
    new: bool,
}
impl Payload {
    pub fn kind(self) -> HostItem {
        self.kind
    }
    pub fn offset(self) -> usize {
        self.item.offset
    }
    pub fn bytes(self) -> usize {
        self.item.size
    }
    pub fn epoch(self) -> u64 {
        self.epoch
    }
    pub fn newly_allocated(self) -> bool {
        self.new
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Healthy,
    Uncertain,
}
/// M pins the scoped mapping, G is the actual hardware-lock RAII owner. They
/// release only after definitive publication/readback; uncertain Drop retains
/// both until platform reset. Existing payload contents are never cleared here.
pub struct LockedPartition<M: LockedMemory, G> {
    memory: ManuallyDrop<M>,
    guard: ManuallyDrop<G>,
    part: Partition,
    epoch: Epoch,
    state: State,
    outputs: Vec<Payload>,
}
impl<M: LockedMemory, G> LockedPartition<M, G> {
    /// # Safety
    /// `part` came from source-validated global/header/footer reads for this exact
    /// current boot, then its allocator was captured under the still-held G lock.
    /// M and G refer to that same mapping, lock3 and kernel authority. No recursive
    /// lock acquisition, other host writer or premature handoff is permitted.
    pub unsafe fn new(memory: M, guard: G, part: Partition, epoch: Epoch) -> Result<Self> {
        // First physical inventory established this exact selected partition. A new
        // firmware geometry requires source/physical requalification before writes.
        if part.offset != 0xb9000
            || part.size != 0x7c000
            || part.host0 != 0
            || part.host1 != 1
            || part.cacheline != 32
            || part.offset + part.size > SMEM_BYTES - 4096
        {
            return Err(Error::Range);
        }
        let mut owner = Self {
            memory: ManuallyDrop::new(memory),
            guard: ManuallyDrop::new(guard),
            part,
            epoch,
            state: State::Healthy,
            outputs: Vec::new(),
        };
        owner.capture()?;
        Ok(owner)
    }
    /// # Safety
    /// Same actual scoped NC mapping/continuous lock3 custody as new(), but no
    /// remote quiescence receipt is required: this owner permits only reads.
    pub unsafe fn new_readonly(memory: M, guard: G, part: Partition) -> Result<Self> {
        unsafe { Self::new(memory, guard, part, Epoch { id: 0, purpose: Purpose::ReadOnly }) }
    }
    pub fn state(&self) -> State {
        self.state
    }
    fn read_header(&mut self, at: usize, bytes: usize, data: &mut [u8], valid: &mut Vec<Range<usize>>) -> Result<()> {
        if at & 3 != 0
            || bytes & 3 != 0
            || at < self.part.offset
            || at.checked_add(bytes).is_none_or(|v| v > self.part.offset + self.part.size)
        {
            return Err(Error::Range);
        }
        for off in (at..at + bytes).step_by(4) {
            data[off..off + 4].copy_from_slice(&self.memory.read32(off)?.to_le_bytes());
        }
        valid.push(at..at + bytes);
        Ok(())
    }
    /// Capture allocator metadata only. Holes/payloads stay zero-filled RAM and
    /// sparse parsing refuses to interpret those uncaptured bytes as metadata.
    fn capture(&mut self) -> Result<(Vec<u8>, Vec<Range<usize>>)> {
        let end = self.part.offset + self.part.size;
        let mut data = vec![0; end];
        let mut valid = Vec::new();
        self.read_header(self.part.offset, 32, &mut data, &mut valid)?;
        let p = self.part.offset;
        let u32at = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        if &data[p..p + 4] != b"$PRT" || data[p + 4..p + 8] != [0, 0, 1, 0] || u32at(p + 8) != self.part.size {
            return Err(Error::Malformed);
        }
        let low = u32at(p + 12);
        let high = u32at(p + 16);
        if low < 32 || low & 7 != 0 || high < low || high > self.part.size || high & 7 != 0 {
            return Err(Error::Range);
        }
        let mut at = p + 32;
        let mut count = 0;
        while at < p + low {
            count += 1;
            if count > MAX_ENTRIES || p + low - at < 16 {
                return Err(Error::Range);
            }
            self.read_header(at, 16, &mut data, &mut valid)?;
            if data[at..at + 2] != [0xa5, 0xa5] {
                return Err(Error::Malformed);
            }
            let size = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
            let hpad = u16::from_le_bytes(data[at + 10..at + 12].try_into().unwrap()) as usize;
            let next = at
                .checked_add(16)
                .and_then(|v| v.checked_add(hpad))
                .and_then(|v| v.checked_add(size))
                .ok_or(Error::Range)?;
            if next <= at || next > p + low || next & 7 != 0 {
                return Err(Error::Range);
            }
            at = next;
        }
        let hsize = 32;
        let mut at = end - hsize;
        while at > p + high {
            count += 1;
            if count > MAX_ENTRIES {
                return Err(Error::Range);
            }
            self.read_header(at, 16, &mut data, &mut valid)?;
            if data[at..at + 2] != [0xa5, 0xa5] {
                return Err(Error::Malformed);
            }
            let size = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
            let start = at.checked_sub(size).ok_or(Error::Range)?;
            if start < p + high {
                return Err(Error::Range);
            }
            at = start.checked_sub(hsize).ok_or(Error::Range)?;
        }
        Ok((data, valid))
    }
    /// Read-only lookup of the fixed payloads this session may see: the two peer items (435, 480) and the IPA's
    /// v3.5.1 shared-memory item 497, which Linux `ipa_smem_init` maps identity through the IPA's SMMU and which
    /// the modem fills itself. This never allocates or grants WRITE; the kernel still scopes/pins views. Item 497
    /// is 8192 bytes and must be uncached, as Linux requires of the region the modem writes.
    pub fn find_remote(&mut self, id: u16) -> Result<Option<Item>> {
        if self.state != State::Healthy {
            return Err(Error::Uncertain);
        }
        let expected = match (self.epoch.purpose, id) {
            (Purpose::MssPreparation | Purpose::ReadOnly, 435) => 340,
            (Purpose::AuthenticatedGlink | Purpose::ReadOnly, 480) => 16384,
            (Purpose::ReadOnly, 497) => 0x2000,
            _ => return Err(Error::Correlation),
        };
        let (data, valid) = self.capture()?;
        let item = self.part.item_sparse(&data, &valid, id)?;
        if item.is_some_and(|v| v.cached || v.size != expected) {
            return Err(Error::Range);
        }
        Ok(item)
    }
    pub fn ensure(&mut self, kind: HostItem) -> Result<()> {
        if self.state != State::Healthy {
            return Err(Error::Uncertain);
        }
        if self.epoch.purpose == Purpose::ReadOnly
            || (kind == HostItem::Smp2p428) != (self.epoch.purpose == Purpose::MssPreparation)
        {
            return Err(Error::Correlation);
        }
        if self.outputs.iter().any(|p| p.kind == kind) {
            return Err(Error::Duplicate);
        }
        let (data, valid) = self.capture()?;
        if let Some(item) = self.part.item_sparse(&data, &valid, kind.id())? {
            if item.cached || item.size != kind.bytes() {
                return Err(Error::Length);
            }
            self.outputs.push(Payload { kind, item, epoch: self.epoch.id, new: false });
            return Ok(());
        }
        let plan = self.part.plan_allocation_sparse(&data, &valid, kind.id(), kind.bytes())?;
        if self.memory.read32(plan.publish_offset)? != plan.old_free {
            self.state = State::Uncertain;
            return Err(Error::Uncertain);
        }
        // From this first write onward, any failure quarantines lock + mapping. Only
        // unpublished new data is zeroed; existing peer-owned indices remain intact.
        self.state = State::Uncertain;
        for n in (0..16).step_by(4) {
            self.memory
                .write32(plan.header_offset + n, u32::from_le_bytes(plan.header[n..n + 4].try_into().unwrap()))?;
        }
        for at in (plan.data.start..plan.data.end).step_by(4) {
            self.memory.write32(at, 0)?;
        }
        self.memory.release_barrier();
        self.memory.write32(plan.publish_offset, plan.new_free)?;
        self.memory.release_barrier();
        if self.memory.read32(plan.publish_offset)? != plan.new_free {
            return Err(Error::Uncertain);
        }
        for n in (0..16).step_by(4) {
            if self.memory.read32(plan.header_offset + n)?
                != u32::from_le_bytes(plan.header[n..n + 4].try_into().unwrap())
            {
                return Err(Error::Uncertain);
            }
        }
        self.outputs.push(Payload {
            kind,
            item: Item { offset: plan.data.start, size: kind.bytes(), cached: false },
            epoch: self.epoch.id,
            new: true,
        });
        self.state = State::Healthy;
        Ok(())
    }
    /// The kernel may create scoped payload capabilities only after this result.
    /// It retains allocator metadata and the hardware lock as private resources.
    pub fn finish(mut self) -> Result<Vec<Payload>> {
        if self.state != State::Healthy {
            return Err(Error::Uncertain);
        }
        Ok(core::mem::take(&mut self.outputs))
    }
}
impl<M: LockedMemory, G> Drop for LockedPartition<M, G> {
    fn drop(&mut self) {
        if self.state == State::Healthy {
            unsafe {
                // Release the hardware lock while its mapping is still owned.
                ManuallyDrop::drop(&mut self.guard);
                ManuallyDrop::drop(&mut self.memory);
            }
        }
    }
}
