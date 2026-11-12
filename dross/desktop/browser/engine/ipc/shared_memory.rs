use super::{invalid, object_info, NativeError};
use dross_rt::abi::{rights, vm};
use dross_rt::owned::{Mapping, Memory, OwnedHandle, Untyped};
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

pub(super) const SHARED_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE;
const BLOB_RIGHTS: u32 = rights::READ | rights::MAP | rights::TRANSFER;
const PAGE: usize = 4096;

pub(super) fn allocation_size(length: usize) -> Result<usize, NativeError> {
    length
        .max(1)
        .checked_add(PAGE - 1)
        .map(|length| length & !(PAGE - 1))
        .filter(|&length| length <= isize::MAX as usize)
        .ok_or_else(|| invalid("native IPC memory length overflows address space"))
}

fn create(length: usize) -> Result<(Memory, Mapping), NativeError> {
    let bytes = allocation_size(length)?;
    let memory = Memory::create(bytes as u64, vm::READ | vm::WRITE)?;
    let mapping = memory.map(0, bytes as u64, vm::READ | vm::WRITE)?;
    Ok((memory, mapping))
}

fn receive(
    handle: OwnedHandle<Untyped>,
    length: usize,
    expected: u32,
    writable: bool,
) -> Result<(Memory, Mapping), NativeError> {
    let bytes = allocation_size(length)?;
    let info = object_info(&handle)?;
    if info[0] != 1
        || info[1] != expected as u64
        || info[2] != bytes as u64
        || info[3] & 4 == 0
        || info[3] & 2 != 0
        || (writable && info[3] & 1 == 0)
    {
        return Err(invalid("invalid native IPC Memory type, rights, or length"));
    }
    // SAFETY: OBJECT_INFO validated the real Memory object, not a protocol tag.
    let memory = unsafe { Memory::from_raw(handle.into_raw()) };
    let permissions = vm::READ | if writable { vm::WRITE } else { 0 };
    let mapping = memory.map(0, bytes as u64, permissions)?;
    Ok((memory, mapping))
}

pub(super) fn make_blob(data: &[u8]) -> Result<OwnedHandle<Untyped>, NativeError> {
    let (memory, mapping) = create(data.len())?;
    // SAFETY: freshly created backing and mapping have no other users.
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), mapping.as_mut_ptr().unwrap(), data.len())
    };
    // No writable mapping or capability survives a successful send. Failure to
    // remove our mapping is an error, rather than an allegedly read-only blob.
    mapping
        .unmap()
        .map_err(|failure| NativeError::from(failure.error))?;
    Ok(memory.try_duplicate(BLOB_RIGHTS)?.into_untyped())
}

pub(super) fn read_blob(
    handle: OwnedHandle<Untyped>,
    length: usize,
) -> Result<Vec<u8>, NativeError> {
    let (_memory, mapping) = receive(handle, length, BLOB_RIGHTS, false)?;
    let mut data = Vec::new();
    data.try_reserve_exact(length)
        .map_err(|_| dross_rt::Error::NoMemory)?;
    // SAFETY: the mapped RAM range covers length initialized bytes, and the
    // destination has sufficient uninitialized capacity. The data is copied;
    // received Memory is never exposed as a Rust-owned Vec allocation.
    unsafe {
        std::ptr::copy_nonoverlapping(mapping.as_ptr(), data.as_mut_ptr(), length);
        data.set_len(length);
    }
    Ok(data)
}

struct Region {
    memory: Memory,
    mapping: Mapping,
    length: usize,
}

// SAFETY: native mappings address the shared process address space and the
// kernel serializes capability operations. Mutation still requires the unsafe
// sole-reader/writer contract exposed by ipc-channel's shared-memory API.
unsafe impl Send for Region {}
unsafe impl Sync for Region {}

#[derive(Clone)]
pub struct OsIpcSharedMemory {
    region: Arc<Region>,
}

impl OsIpcSharedMemory {
    pub fn from_byte(byte: u8, length: usize) -> Self {
        let (memory, mapping) = create(length).expect("native shared-memory allocation");
        // SAFETY: this new writable mapping has not been shared.
        unsafe { std::ptr::write_bytes(mapping.as_mut_ptr().unwrap(), byte, length) };
        let memory = memory
            .try_duplicate(SHARED_RIGHTS)
            .expect("native shared-memory rights");
        Self {
            region: Arc::new(Region {
                memory,
                mapping,
                length,
            }),
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        let memory = Self::from_byte(0, bytes.len());
        // SAFETY: this new allocation has not been shared.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                memory.region.mapping.as_mut_ptr().unwrap(),
                bytes.len(),
            )
        };
        memory
    }

    /// # Safety
    /// The caller must guarantee that no other reader or writer accesses these
    /// bytes, including other mappings, clones, processes, and devices.
    pub unsafe fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: caller establishes exclusive access to the mapped bytes.
        unsafe {
            std::slice::from_raw_parts_mut(
                self.region.mapping.as_mut_ptr().unwrap(),
                self.region.length,
            )
        }
    }

    pub fn take(self) -> Option<Vec<u8>> {
        Some(self.deref().to_vec())
    }

    pub(super) fn duplicate(&self) -> Result<OwnedHandle<Untyped>, NativeError> {
        Ok(self
            .region
            .memory
            .try_duplicate(SHARED_RIGHTS)?
            .into_untyped())
    }

    pub(super) fn receive(
        handle: OwnedHandle<Untyped>,
        length: usize,
    ) -> Result<Self, NativeError> {
        let (memory, mapping) = receive(handle, length, SHARED_RIGHTS, true)?;
        Ok(Self {
            region: Arc::new(Region {
                memory,
                mapping,
                length,
            }),
        })
    }
}

impl Deref for OsIpcSharedMemory {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: the Region owns the mapping, which covers length bytes.
        unsafe { std::slice::from_raw_parts(self.region.mapping.as_ptr(), self.region.length) }
    }
}

impl PartialEq for OsIpcSharedMemory {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl fmt::Debug for OsIpcSharedMemory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.deref().fmt(formatter)
    }
}
