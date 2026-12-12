//! Advisory coordination belongs to an open endpoint, never a caller PID/inode.
use alloc::vec::Vec;
use dross_rt::owned::Memory;
use dross_rt::protocol::filesystem::{
    LockMode, LockRange, MAX_LOCK_RANGES, MAX_SHARED_REGION_BYTES, MAX_SHARED_REGIONS, code,
    lock_domain,
};

const MAX_LOCKS: usize = 4096;
/// The pinned memory all shared-write regions may take, together. Less on a 32-bit machine, which may have 112 MB in all.
#[cfg(target_pointer_width = "64")]
const MAX_SHARED_BYTES: u64 = 64 << 20;
#[cfg(target_pointer_width = "32")]
const MAX_SHARED_BYTES: u64 = 8 << 20;
struct Owner {
    id: i32,
    inode: u64,
    readable: bool,
    writable: bool,
    shared_write: bool,
    locks: [Vec<LockRange>; 2],
    generation: Option<u64>,
}
struct Group {
    inode: u64,
    generation: u64,
    bytes: u32,
    regions: Vec<(u32, Memory)>,
}
pub struct Coordination {
    owners: Vec<Owner>,
    groups: Vec<Group>,
    next_generation: u64,
    shared_bytes: u64,
}
impl Coordination {
    pub fn new() -> Self {
        Self {
            owners: Vec::new(),
            groups: Vec::new(),
            next_generation: 1,
            shared_bytes: 0,
        }
    }
    pub fn open(
        &mut self,
        id: i32,
        inode: u64,
        readable: bool,
        writable: bool,
        shared_write: bool,
    ) -> Result<(), i32> {
        self.owners.try_reserve(1).map_err(|_| code::LIMIT)?;
        self.owners.push(Owner {
            id,
            inode,
            readable,
            writable,
            shared_write,
            locks: [Vec::new(), Vec::new()],
            generation: None,
        });
        Ok(())
    }
    fn owner(&self, id: i32) -> Result<usize, i32> {
        self.owners
            .iter()
            .position(|o| o.id == id)
            .ok_or(code::INVALID)
    }
    pub fn readable(&self, id: i32) -> bool {
        self.owner(id).is_ok_and(|at| self.owners[at].readable)
    }
    pub fn close(&mut self, id: i32) {
        if let Ok(at) = self.owner(id) {
            let generation = self.owners.swap_remove(at).generation;
            self.retire(generation);
        }
    }
    fn retire(&mut self, generation: Option<u64>) {
        if let Some(generation) = generation {
            if !self.owners.iter().any(|o| o.generation == Some(generation)) {
                if let Some(at) = self.groups.iter().position(|g| g.generation == generation) {
                    let group = self.groups.swap_remove(at);
                    self.shared_bytes -= u64::from(group.bytes) * group.regions.len() as u64;
                    // Memory handles close here. Existing mappings keep only the
                    // old backing, never the next generation's new Memory.
                }
            }
        }
    }
    pub fn release_shared(&mut self, id: i32) -> Result<(), i32> {
        let at = self.owner(id)?;
        let generation = self.owners[at].generation.take();
        self.owners[at].locks[lock_domain::SHARED as usize].clear();
        self.retire(generation);
        Ok(())
    }
    fn validate(
        &self,
        id: i32,
        domain: u32,
        ranges: &[LockRange],
        acquire: bool,
    ) -> Result<usize, i32> {
        let at = self.owner(id)?;
        if domain > lock_domain::SHARED || ranges.len() > MAX_LOCK_RANGES {
            return Err(code::INVALID);
        }
        let owner = &self.owners[at];
        if domain == lock_domain::SHARED && !ranges.is_empty() && owner.generation.is_none() {
            return Err(code::INVALID);
        }
        for (i, range) in ranges.iter().enumerate() {
            if range.end().is_none() || ranges[..i].iter().any(|other| range.overlaps(*other)) {
                return Err(code::INVALID);
            }
            let allowed = if !acquire {
                owner.readable || owner.writable
            } else if domain == lock_domain::FILE {
                match range.mode {
                    LockMode::Shared => owner.readable,
                    LockMode::Exclusive => owner.writable,
                }
            } else {
                range.mode == LockMode::Shared || owner.shared_write
            };
            if !allowed {
                return Err(code::DENIED);
            }
        }
        Ok(at)
    }
    pub fn conflict(&self, id: i32, domain: u32, ranges: &[LockRange]) -> Result<bool, i32> {
        let at = self.validate(id, domain, ranges, false)?;
        let owner = &self.owners[at];
        Ok(self.owners.iter().any(|other| {
            other.id != id
                && other.inode == owner.inode
                && (domain == lock_domain::FILE || other.generation == owner.generation)
                && ranges.iter().any(|wanted| {
                    other.locks[domain as usize].iter().any(|held| {
                        wanted.overlaps(*held)
                            && (wanted.mode == LockMode::Exclusive
                                || held.mode == LockMode::Exclusive)
                    })
                })
        }))
    }
    pub fn set(&mut self, id: i32, domain: u32, ranges: &[LockRange]) -> Result<(), i32> {
        let at = self.validate(id, domain, ranges, true)?;
        if self.conflict(id, domain, ranges)? {
            return Err(code::BUSY);
        }
        let old = self.owners[at].locks[domain as usize].len();
        let total: usize = self
            .owners
            .iter()
            .map(|o| o.locks.iter().map(Vec::len).sum::<usize>())
            .sum();
        if total - old + ranges.len() > MAX_LOCKS {
            return Err(code::LIMIT);
        }
        let mut replacement = Vec::new();
        replacement
            .try_reserve_exact(ranges.len())
            .map_err(|_| code::LIMIT)?;
        replacement.extend_from_slice(ranges);
        self.owners[at].locks[domain as usize] = replacement;
        Ok(())
    }
    pub fn region(
        &mut self,
        id: i32,
        index: u32,
        bytes: u32,
        extend: bool,
    ) -> Result<(Memory, u64, bool), i32> {
        if index >= MAX_SHARED_REGIONS
            || bytes == 0
            || bytes > MAX_SHARED_REGION_BYTES
            || bytes % 4096 != 0
        {
            return Err(code::INVALID);
        }
        let at = self.owner(id)?;
        let owner = &self.owners[at];
        if !owner.readable && !owner.shared_write {
            return Err(code::DENIED);
        }
        let (inode, writable) = (owner.inode, owner.shared_write);
        let mut readonly_new = false;
        let group = if let Some(group) = self.groups.iter().position(|g| g.inode == inode) {
            if self.groups[group].bytes != bytes {
                return Err(code::INVALID);
            }
            group
        } else {
            // Read-only WAL recovery still needs a shared checkpoint lock even
            // when there is no index. An empty coordination group conveys no
            // writable Memory authority and consumes no index backing.
            readonly_new = !writable;
            let next = self.next_generation.checked_add(1).ok_or(code::LIMIT)?;
            self.groups.try_reserve(1).map_err(|_| code::LIMIT)?;
            self.groups.push(Group {
                inode,
                generation: self.next_generation,
                bytes,
                regions: Vec::new(),
            });
            self.next_generation = next;
            self.groups.len() - 1
        };
        self.owners[at].generation = Some(self.groups[group].generation);
        if readonly_new {
            return Err(code::DENIED);
        }
        // Attachment deliberately survives a missing page or later admission
        // error, preserving this generation while the caller obtains slot locks.
        let region = if let Some(region) = self.groups[group]
            .regions
            .iter()
            .position(|(i, _)| *i == index)
        {
            region
        } else {
            if !extend {
                return Err(code::NOT_FOUND);
            }
            if !writable {
                return Err(code::DENIED);
            }
            if self.shared_bytes + u64::from(bytes) > MAX_SHARED_BYTES {
                return Err(code::LIMIT);
            }
            self.groups[group]
                .regions
                .try_reserve(1)
                .map_err(|_| code::LIMIT)?;
            let memory = Memory::create(u64::from(bytes), 0).map_err(|_| code::LIMIT)?;
            self.groups[group].regions.push((index, memory));
            self.shared_bytes += u64::from(bytes);
            self.groups[group].regions.len() - 1
        };
        let rights = dross_rt::abi::rights::READ
            | dross_rt::abi::rights::MAP
            | dross_rt::abi::rights::TRANSFER
            | dross_rt::abi::rights::DUPLICATE
            | if writable {
                dross_rt::abi::rights::WRITE
            } else {
                0
            };
        let memory = self.groups[group].regions[region]
            .1
            .try_duplicate(rights)
            .map_err(|_| code::LIMIT)?;
        Ok((memory, self.groups[group].generation, writable))
    }
}
