//! Capability-controlled address spaces. Mapping operations execute in the kernel.
use crate::{account::Account, memory::Memory};
use alloc::sync::Arc;
use dross_abi::{Error, vm};
use dross_rt::{Handle, sys};
pub const FORK_SHARED: u64 = 1 << 16;
pub struct AddressSpace {
    process: Handle,
}
impl AddressSpace {
    pub fn new(process: Handle) -> Self {
        Self { process }
    }
    pub fn handle(&self) -> Handle {
        self.process
    }
    pub fn map(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        length: u64,
        address: u64,
        flags: u64,
    ) -> Result<u64, Error> {
        self.map_restricted(
            memory,
            offset,
            length,
            address,
            flags,
            vm::READ | vm::WRITE | vm::EXECUTE,
        )
    }
    pub fn map_restricted(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        length: u64,
        address: u64,
        flags: u64,
        max_flags: u64,
    ) -> Result<u64, Error> {
        self.map_inner(memory, offset, length, address, flags, max_flags, false)
    }
    pub fn map_replace_restricted(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        length: u64,
        address: u64,
        flags: u64,
        max_flags: u64,
    ) -> Result<u64, Error> {
        self.map_inner(memory, offset, length, address, flags, max_flags, true)
    }
    fn map_inner(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        length: u64,
        address: u64,
        mut flags: u64,
        max_flags: u64,
        replace: bool,
    ) -> Result<u64, Error> {
        if memory.file().is_some() {
            flags |= FORK_SHARED;
        }
        let args = [offset, length, address, flags, max_flags, replace as u64];
        sys::raw(
            82,
            [
                self.process.0 as u64,
                memory.handle()?.0 as u64,
                args.as_ptr() as u64,
                0,
                0,
                0,
            ],
        )
    }
    pub fn reserve(&self, length: u64, address: u64, replace: bool) -> Result<u64, Error> {
        sys::process_vm(
            self.process,
            dross_abi::task::RESERVE,
            address,
            length,
            replace as u64,
        )
    }
    pub fn protect(&self, address: u64, length: u64, flags: u64) -> Result<(), Error> {
        sys::process_vm(
            self.process,
            dross_abi::task::PROTECT,
            address,
            length,
            flags,
        )
        .map(|_| ())
    }
    pub fn unmap_range(&self, address: u64, length: u64) -> Result<(), Error> {
        sys::process_vm(self.process, dross_abi::task::UNMAP, address, length, 0).map(|_| ())
    }
    pub fn unmap(&self, address: u64, length: u64) -> Result<(), Error> {
        self.unmap_range(address, length)
    }
    pub fn lookup_mapping(&self, address: u64) -> Option<(Arc<Memory>, u64, u64, u64)> {
        let mut info = [0; 3];
        let raw = sys::raw(
            83,
            [
                self.process.0 as u64,
                address,
                info.as_mut_ptr() as u64,
                0,
                0,
                0,
            ],
        )
        .ok()?;
        let memory = Arc::new(Memory::adopt(Handle(raw as u32)).ok()?);
        Some((memory, info[0], info[1], info[2]))
    }
    pub fn lookup(&self, address: u64) -> Option<(Arc<Memory>, u64)> {
        self.lookup_mapping(address).map(|(m, off, _, _)| (m, off))
    }
    pub fn fork_into(&self, target: &Self, _: Arc<Account>) -> Result<(), Error> {
        sys::process_copy_space(self.process, target.process, false)
    }
    pub fn vfork_into(&self, target: &Self) -> Result<(), Error> {
        sys::process_copy_space(self.process, target.process, true)
    }
    pub fn replace_from(&self, source: &Self) -> Result<(), Error> {
        crate::sched::current_call()
            .stage_replacement(source.process)
            .map_err(|_| Error::InvalidArgs)
    }
    pub fn sizes(&self) -> (u64, u64) {
        sys::process_info(self.process)
            .map(|v| (v.virtual_bytes, v.mapped_bytes))
            .unwrap_or((0, 0))
    }
    pub fn read(&self, address: u64, buffer: &mut [u8]) -> Result<(), Error> {
        for (index, chunk) in buffer.chunks_mut(60 * 1024).enumerate() {
            sys::raw(
                84,
                [
                    self.process.0 as u64,
                    address + (index * 60 * 1024) as u64,
                    chunk.as_mut_ptr() as u64,
                    chunk.len() as u64,
                    0,
                    0,
                ],
            )?;
        }
        Ok(())
    }
    pub fn write(&self, address: u64, buffer: &[u8]) -> Result<(), Error> {
        for (index, chunk) in buffer.chunks(60 * 1024).enumerate() {
            sys::raw(
                85,
                [
                    self.process.0 as u64,
                    address + (index * 60 * 1024) as u64,
                    chunk.as_ptr() as u64,
                    chunk.len() as u64,
                    0,
                    0,
                ],
            )?;
        }
        Ok(())
    }
}
