// SPDX-License-Identifier: GPL-2.0-or-later
//! Exactly one owned allocation, CREATE and MAP. No release/attach/unmap API.
use dross_abi::{dma, rights, sys as number, vm};
use dross_rt::{
    Error, Handle,
    owned::{Memory, OwnedHandle},
    sys,
};
use pcid::apple::link::retained_map::{self, GRANULE, GROUP, IOVA};

pub trait Calls {
    type Authority;
    type Memory;
    type Domain;
    fn authority_info(&mut self, authority: &Self::Authority) -> Result<[u64; 6], Error>;
    fn allocate(&mut self) -> Result<Self::Memory, Error>;
    fn memory_info(&mut self, memory: &Self::Memory) -> Result<[u64; 6], Error>;
    fn create(&mut self, authority: &Self::Authority) -> Result<Self::Domain, Error>;
    fn domain_info(&mut self, domain: &Self::Domain) -> Result<[u64; 6], Error>;
    fn map(&mut self, domain: &Self::Domain, memory: &Self::Memory) -> Result<(), Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Fresh,
    Allocating,
    Prepared,
    CreateAttempted,
    Created,
    MapAttempted,
    Mapped,
}
impl State {
    fn retain(self) -> bool {
        matches!(
            self,
            Self::CreateAttempted | Self::Created | Self::MapAttempted | Self::Mapped
        )
    }
}
pub struct Caller<C: Calls> {
    calls: C,
    authority: Option<C::Authority>,
    memory: Option<C::Memory>,
    domain: Option<C::Domain>,
    state: State,
}
impl<C: Calls> Caller<C> {
    pub fn new(authority: C::Authority, mut calls: C) -> Result<Self, Error> {
        if !retained_map::authority(&calls.authority_info(&authority)?) {
            return Err(Error::AccessDenied);
        }
        Ok(Self {
            calls,
            authority: Some(authority),
            memory: None,
            domain: None,
            state: State::Fresh,
        })
    }
    /// The SocDma grant, until a domain is created from it.
    pub fn authority(&self) -> Option<&C::Authority> {
        self.authority.as_ref()
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn prepare(&mut self) -> Result<(), Error> {
        if self.state != State::Fresh {
            return Err(Error::Busy);
        }
        self.state = State::Allocating;
        self.memory = Some(self.calls.allocate()?);
        let info = self.calls.memory_info(self.memory.as_ref().unwrap())?;
        // Actual successful MEM_CREATE(CONTIGUOUS) supplies aligned private
        // charged backing. OBJECT_INFO additionally requires writable RAM.
        if info != [1, rights::ALL as u64, GRANULE, 5, 0, 0] {
            return Err(Error::AccessDenied);
        }
        self.state = State::Prepared;
        Ok(())
    }
    pub fn create(&mut self) -> Result<(), Error> {
        if self.state != State::Prepared {
            return Err(Error::Busy);
        }
        self.state = State::CreateAttempted;
        self.domain = Some(self.calls.create(self.authority.as_ref().unwrap())?);
        // OBJECT_INFO kind0 is the legacy generic label; it is not type proof.
        // The actual CREATE result and subsequent kernel MAP establish type.
        // READ|WRITE|MAP, and TRANSFER so a restarting service can hand the domain to its
        // next run (kernel d7b8458a); nothing else.
        let info = self.calls.domain_info(self.domain.as_ref().unwrap())?;
        if info != [0, 0xb, 0, 0, 0, 0] && info != [0, 0xb | 0x10, 0, 0, 0, 0] {
            return Err(Error::AccessDenied);
        }
        self.state = State::Created;
        Ok(())
    }
    pub fn map(&mut self) -> Result<(), Error> {
        if self.state != State::Created {
            return Err(Error::Busy);
        }
        self.state = State::MapAttempted;
        self.calls
            .map(self.domain.as_ref().unwrap(), self.memory.as_ref().unwrap())?;
        self.state = State::Mapped;
        Ok(())
    }
}
impl<C: Calls> Drop for Caller<C> {
    fn drop(&mut self) {
        if self.state.retain() {
            // Even an accidental Rust drop after CREATE must not close live
            // custody or imply teardown. The process retains these slots until
            // death; the kernel's group retains tables/backing through reset.
            if let Some(value) = self.memory.take() {
                core::mem::forget(value);
            }
            if let Some(value) = self.domain.take() {
                core::mem::forget(value);
            }
            if let Some(value) = self.authority.take() {
                core::mem::forget(value);
            }
        }
    }
}

impl Caller<Syscalls> {
    /// One further owned contiguous region at `iova`, after the fixed probe map
    /// and before any endpoint bus mastering.
    /// The domain, to hand to the next run of the service (DRIVER-RESTART.md).
    pub fn take_domain(&mut self) -> Option<OwnedHandle> {
        self.domain.take()
    }
    pub fn map_extra(&mut self, memory: &Memory, length: u64, iova: u64) -> Result<(), Error> {
        if self.state != State::Mapped {
            return Err(Error::Busy);
        }
        let domain = self.domain.as_ref().ok_or(Error::BadHandle)?;
        sys::raw(
            number::DMA_MAP,
            [
                domain.as_handle().as_raw().0 as u64,
                memory.as_handle().as_raw().0 as u64,
                0,
                length,
                iova,
                dma::READ | dma::WRITE,
            ],
        )
        .map(|_| ())
    }
}

/// Fixed syscall transport; the A64 fixture substitutes only the DMA backend,
/// retaining the same packing, return handling and actual owned Memory code.
pub trait Raw {
    fn raw(&mut self, number: u64, args: [u64; 6]) -> Result<u64, Error>;
}
#[derive(Default)]
pub struct NativeKernel;
impl Raw for NativeKernel {
    fn raw(&mut self, number: u64, args: [u64; 6]) -> Result<u64, Error> {
        sys::raw(number, args)
    }
}
#[derive(Default)]
pub struct Syscalls<K: Raw = NativeKernel> {
    pub kernel: K,
}
impl<K: Raw> Syscalls<K> {
    fn info(&mut self, handle: Handle) -> Result<[u64; 6], Error> {
        let mut words = [0; 6];
        self.kernel.raw(
            number::OBJECT_INFO,
            [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
        )?;
        Ok(words)
    }
}
impl<K: Raw> Calls for Syscalls<K> {
    type Authority = OwnedHandle;
    type Memory = Memory;
    type Domain = OwnedHandle;
    fn authority_info(&mut self, authority: &OwnedHandle) -> Result<[u64; 6], Error> {
        self.info(authority.as_handle().as_raw())
    }
    fn allocate(&mut self) -> Result<Memory, Error> {
        Memory::create(GRANULE, vm::CONTIGUOUS)
    }
    fn memory_info(&mut self, memory: &Memory) -> Result<[u64; 6], Error> {
        self.info(memory.as_handle().as_raw())
    }
    fn create(&mut self, authority: &OwnedHandle) -> Result<OwnedHandle, Error> {
        let raw = self.kernel.raw(
            number::DMA_DOMAIN_CREATE,
            [authority.as_handle().as_raw().0 as u64, GROUP, 0, 0, 0, 0],
        )?;
        let handle = u32::try_from(raw).map_err(|_| Error::BadHandle)?;
        if handle == 0 {
            return Err(Error::BadHandle);
        }
        // SAFETY: a successful actual CREATE returns one fresh Domain slot.
        // The explicit fixture backend instead returns one owned fixture slot.
        Ok(unsafe { OwnedHandle::from_raw(Handle(handle)) })
    }
    fn domain_info(&mut self, domain: &OwnedHandle) -> Result<[u64; 6], Error> {
        self.info(domain.as_handle().as_raw())
    }
    fn map(&mut self, domain: &OwnedHandle, memory: &Memory) -> Result<(), Error> {
        self.kernel
            .raw(
                number::DMA_MAP,
                [
                    domain.as_handle().as_raw().0 as u64,
                    memory.as_handle().as_raw().0 as u64,
                    0,
                    GRANULE,
                    IOVA,
                    dma::READ | dma::WRITE,
                ],
            )
            .map(|_| ())
    }
}

#[cfg(test)]
#[path = "dma_call_tests.rs"]
mod tests;
