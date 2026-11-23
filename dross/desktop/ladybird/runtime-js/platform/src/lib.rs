//! Native capability ownership and VM operations shared by Ladybird's Rust ports.
//! Raw descriptor interoperability preserves the 32-bit native handle, never a Unix fd.
use core::{ffi::c_void, marker::PhantomData, mem::ManuallyDrop};
use dross_rt::{Handle, Error, sys, abi::{rights, event}};
use std::io;

pub const PAGE_SIZE: usize = 4096;
pub const READ: u32 = 1;
pub const WRITE: u32 = 2;
pub const EXECUTE: u32 = 4;

unsafe extern "C" {
    pub fn dross_vm_reserve(hint: *mut c_void, length: usize) -> *mut c_void;
    pub fn dross_vm_commit(address: *mut c_void, length: usize, protection: u32) -> i32;
    pub fn dross_vm_protect(address: *mut c_void, length: usize, protection: u32) -> i32;
    pub fn dross_vm_decommit(address: *mut c_void, length: usize) -> i32;
    pub fn dross_vm_release(address: *mut c_void, length: usize) -> i32;
    pub fn dross_vm_sync_instruction_cache(address: *const c_void, length: usize) -> i32;
    pub fn dross_vm_sync_execution() -> i32;
    fn dross_random_bytes(address: *mut u8, length: usize) -> i32;
}

/// Reserve and lazily back a fresh region. Failure releases any partial ownership.
pub fn map_zeroed(size: usize, protection: u32) -> *mut u8 {
    unsafe {
        let address = dross_vm_reserve(core::ptr::null_mut(), size);
        if address.is_null() { return core::ptr::null_mut(); }
        if dross_vm_commit(address, size, protection) != 0 {
            assert_eq!(dross_vm_release(address, size), 0);
            return core::ptr::null_mut();
        }
        address.cast()
    }
}

pub fn io_error(error: Error) -> io::Error {
    use io::ErrorKind::*;
    let kind = match error {
        Error::AccessDenied => PermissionDenied,
        Error::NoMemory => OutOfMemory,
        Error::PeerClosed => BrokenPipe,
        Error::TimedOut => TimedOut,
        Error::ShouldWait => WouldBlock,
        Error::InvalidArgs | Error::BadHandle => InvalidInput,
        _ => Other,
    };
    io::Error::new(kind, format!("native Ladybird capability: {error:?}"))
}

#[derive(Debug)]
pub struct OwnedHandle(Handle);
#[derive(Clone, Copy, Debug)]
pub struct BorrowedHandle<'a> { raw: Handle, owner: PhantomData<&'a OwnedHandle> }

impl OwnedHandle {
    /// Caller transfers exactly one live native capability, including its rights.
    pub unsafe fn from_raw(raw: i32) -> Self { Self(Handle(raw as u32)) }
    pub fn into_raw(self) -> i32 { ManuallyDrop::new(self).0.0 as i32 }
    pub fn as_raw(&self) -> i32 { self.0.0 as i32 }
    pub fn borrow(&self) -> BorrowedHandle<'_> { BorrowedHandle { raw: self.0, owner: PhantomData } }
    pub fn try_clone(&self) -> io::Result<Self> { self.borrow().try_clone_to_owned() }
    /// Observe the actual peer lifetime; errors never mean the peer disappeared.
    pub fn peer_closed(&self) -> io::Result<bool> {
        let queue = sys::event_queue_create(1).map_err(io_error)?;
        let owner = OwnedHandle(queue);
        sys::object_subscribe(queue, self.0, event::PEER_CLOSED, 1).map_err(io_error)?;
        let result = match sys::event_queue_wait(queue, sys::clock()) {
            Ok(value) => Ok(value.observed & event::PEER_CLOSED != 0),
            Err(Error::TimedOut | Error::ShouldWait) => Ok(false),
            Err(error) => Err(io_error(error)),
        };
        drop(owner);
        result
    }
}
impl Drop for OwnedHandle { fn drop(&mut self) { let _ = sys::close(self.0); } }
impl<'a> BorrowedHandle<'a> {
    /// The real owner must keep this native capability open for the borrow.
    pub unsafe fn borrow_raw(raw: i32) -> Self { Self { raw: Handle(raw as u32), owner: PhantomData } }
    pub fn as_raw(self) -> i32 { self.raw.0 as i32 }
    pub fn try_clone_to_owned(self) -> io::Result<OwnedHandle> {
        // HANDLE_DUP intersects the mask with source rights, preserving attenuation.
        sys::dup(self.raw, rights::ALL).map(OwnedHandle).map_err(io_error)
    }
}

/// A shared native Memory object. Mappings borrow its ownership and never
/// manufacture authority absent from the received handle.
pub struct Memory(OwnedHandle);
impl Memory {
    pub fn create(size: usize) -> io::Result<Self> {
        let size = size.checked_add(PAGE_SIZE - 1).ok_or(io::ErrorKind::InvalidInput)? & !(PAGE_SIZE - 1);
        if size == 0 { return Err(io::ErrorKind::InvalidInput.into()); }
        sys::mem_create(size as u64, 0).map(|h| Self(OwnedHandle(h))).map_err(io_error)
    }
    pub fn from_handle(handle: OwnedHandle) -> io::Result<Self> {
        sys::mem_size(handle.0).map_err(io_error)?;
        Ok(Self(handle))
    }
    pub fn size(&self) -> io::Result<usize> {
        sys::mem_size(self.0.0).map_err(io_error)?.try_into().map_err(|_| io::ErrorKind::InvalidData.into())
    }
    pub fn map(&self, writable: bool) -> io::Result<Mapping<'_>> {
        let length = self.size()?;
        let flags = dross_rt::abi::vm::READ | if writable { dross_rt::abi::vm::WRITE } else { 0 };
        let address = sys::vm_map(self.0.0, 0, length as u64, 0, flags).map_err(io_error)?;
        Ok(Mapping { address: address as usize, length, writable, owner: PhantomData })
    }
    pub fn readonly_handle(&self) -> io::Result<OwnedHandle> {
        sys::dup(self.0.0, rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER).map(OwnedHandle).map_err(io_error)
    }
    pub fn into_handle(self) -> OwnedHandle { self.0 }
    /// Snapshot bytes before handing the sole read-only authority to the peer.
    pub fn copy_readonly(bytes: &[u8]) -> io::Result<OwnedHandle> {
        let memory = Self::create(bytes.len())?;
        // SAFETY: The fresh Memory has never been shared or mapped elsewhere.
        { let mut mapping = memory.map(true)?; (unsafe { mapping.bytes_mut()? })[..bytes.len()].copy_from_slice(bytes); }
        memory.readonly_handle()
    }
}

pub struct Mapping<'a> {
    address: usize,
    length: usize,
    writable: bool,
    owner: PhantomData<&'a Memory>,
}
impl Mapping<'_> {
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: This owns the mapping and borrows the backing Memory.
        unsafe { core::slice::from_raw_parts(self.address as *const u8, self.length) }
    }
    /// # Safety
    /// The caller must exclude every other mapping/reference to this backing
    /// for the duration of the mutable borrow, including other processes.
    pub unsafe fn bytes_mut(&mut self) -> io::Result<&mut [u8]> {
        if !self.writable { return Err(io::ErrorKind::PermissionDenied.into()); }
        // SAFETY: Mutable borrow is exclusive to this mapping. A caller may share
        // native backing externally; data-race-free use remains its protocol's job.
        Ok(unsafe { core::slice::from_raw_parts_mut(self.address as *mut u8, self.length) })
    }
}
impl Drop for Mapping<'_> {
    fn drop(&mut self) { let _ = sys::vm_unmap(self.address as u64, self.length as u64); }
}

/// A transferable lifetime token plus its local monitor. Neither end can send
/// data: peer closure depends on the last kernel reference, including in-flight
/// IPC attachments and duplicates held in other processes.
pub fn lifeline() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (a, b) = sys::channel_create().map_err(io_error)?;
    let (a, b) = (OwnedHandle(a), OwnedHandle(b));
    let token = sys::dup(a.0, rights::WAIT | rights::DUPLICATE | rights::TRANSFER).map_err(io_error)?;
    let token = OwnedHandle(token);
    let monitor = sys::dup(b.0, rights::WAIT).map_err(io_error)?;
    Ok((token, OwnedHandle(monitor)))
}

/// getrandom 0.4's documented custom ABI. Failure is explicit; the C runtime
/// clears failed requests and never substitutes a clock or deterministic seed.
#[unsafe(no_mangle)]
pub unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), getrandom::Error> {
    if unsafe { dross_random_bytes(dest, len) } == 0 { Ok(()) } else { Err(getrandom::Error::UNEXPECTED) }
}

/// Instruction features common to every CPU available to this native process.
/// Unknown features and unavailable queries fail closed.
#[cfg(target_arch = "aarch64")]
pub fn aarch64_cpu_feature(feature: &str) -> bool {
    use dross_rt::abi::cpu_features::{self, aarch64};
    let bit = match feature {
        "neon" => aarch64::NEON,
        "lse" => aarch64::LSE,
        "rdm" => aarch64::RDM,
        _ => return false,
    };
    sys::cpu_features(cpu_features::AARCH64).is_ok_and(|features| features & bit != 0)
}
