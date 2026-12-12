//! Native memory objects; no guest virtual address is dereferenced here.
use crate::{account::Account, object::Cap};
use alloc::{sync::Arc, vec::Vec};
use dross_abi::{Error, rights, vm};
use dross_rt::{Handle, sys};
pub struct Memory {
    cap: Arc<Cap>,
    file: Option<Arc<crate::linux::unix::mount::OpenFile>>,
    /// Flat backing pieces of a growing memfd, shared with its earlier mappings.
    parts: Option<Vec<Arc<Memory>>>,
}
impl Memory {
    pub fn from_cap(cap: Arc<Cap>) -> Self {
        Self { cap, file: None, parts: None }
    }
    pub fn adopt(handle: Handle) -> Result<Self, Error> {
        Ok(Self::from_cap(Cap::adopt(handle)?))
    }
    /// Boot modules can be borrowed for the server lifetime; other sources
    /// need an owned snapshot because a read-only handle can still have writers.
    pub fn readonly_bytes(&self) -> Result<&'static [u8], Error> {
        if self.cap.info.flags & 8 != 0 {
            let at = sys::vm_map(self.handle()?, 0, self.size(), 0, vm::READ)?;
            // The mapping intentionally lasts until this server exits. The kernel
            // marks only immutable boot modules and views of them with this bit.
            return Ok(unsafe {
                core::slice::from_raw_parts(at as *const u8, self.size() as usize)
            });
        }
        let size = usize::try_from(self.size()).map_err(|_| Error::OutOfRange)?;
        let mut snapshot = Vec::new();
        snapshot
            .try_reserve_exact(size)
            .map_err(|_| Error::NoMemory)?;
        snapshot.resize(size, 0);
        self.read(0, &mut snapshot)?;
        Ok(alloc::boxed::Box::leak(snapshot.into_boxed_slice()))
    }
    pub fn cap(&self) -> Arc<Cap> {
        self.cap.clone()
    }
    pub fn handle(&self) -> Result<Handle, Error> {
        self.cap.handle()
    }
    pub fn size(&self) -> u64 {
        self.cap.info.size
    }
    pub fn writable(&self) -> bool {
        self.cap.info.flags & 1 != 0 && self.cap.info.rights & rights::WRITE != 0
    }
    pub fn is_ram(&self) -> bool {
        self.cap.info.flags & 4 != 0
    }
    pub fn is_paged(&self) -> bool {
        self.cap.info.flags & 2 != 0
    }
    /// A boot module, or a slice or view of one: no handle anywhere can change it (OBJECT_INFO flag bit 3).
    pub fn is_immutable(&self) -> bool {
        self.cap.info.flags & 8 != 0
    }
    /// A pager filled it and has gone (OBJECT_INFO flag bit 4): what is stored in it reaches no file any more.
    pub fn pager_gone(&self) -> bool {
        self.cap.info.flags & 16 != 0
    }
    pub fn file(&self) -> Option<&Arc<crate::linux::unix::mount::OpenFile>> {
        self.file.as_ref()
    }
    pub fn anonymous(size: u64, contiguous: bool, below_4g: bool) -> Result<Self, Error> {
        Self::anonymous_in(size, contiguous, below_4g, crate::account::current())
    }
    pub fn anonymous_in(
        size: u64,
        contiguous: bool,
        below_4g: bool,
        account: Arc<Account>,
    ) -> Result<Self, Error> {
        let flags =
            if contiguous { vm::CONTIGUOUS } else { 0 } | if below_4g { vm::BELOW_4G } else { 0 };
        Self::adopt(sys::mem_create_in(account.handle(), size, flags)?)
    }
    pub fn anonymous_preemptible(
        size: u64,
        contiguous: bool,
        below_4g: bool,
        account: Arc<Account>,
    ) -> Result<Self, Error> {
        Self::anonymous_in(size, contiguous, below_4g, account)
    }
    pub fn anonymous_paged(size: u64) -> Result<Self, Error> {
        Self::anonymous_paged_in(size, crate::account::current())
    }
    pub fn anonymous_paged_in(size: u64, account: Arc<Account>) -> Result<Self, Error> {
        Self::adopt(sys::mem_create_in(account.handle(), size, 1 << 10)?)
    }
    pub fn anonymous_paged_preemptible(size: u64) -> Result<Self, Error> {
        Self::anonymous_paged(size)
    }
    pub fn slice(&self, offset: u64, length: u64) -> Result<Option<Self>, Error> {
        let handle = sys::raw(80, [self.handle()?.0 as u64, offset, length, 0, 0, 0])?;
        let mut memory = Self::adopt(Handle(handle as u32))?;
        memory.file = self.file.clone();
        Ok(Some(memory))
    }
    pub fn file_view(
        parts: Vec<Arc<Memory>>,
        file: Arc<crate::linux::unix::mount::OpenFile>,
    ) -> Result<Self, Error> {
        let handles = parts
            .iter()
            .map(|m| m.handle().map(|h| h.0 as u64))
            .collect::<Result<Vec<_>, _>>()?;
        let keepalive = file.endpoint().cap().handle()?;
        let raw = sys::raw(
            81,
            [
                handles.as_ptr() as u64,
                handles.len() as u64,
                keepalive.0 as u64,
                0,
                0,
                0,
            ],
        )?;
        let mut memory = Self::adopt(Handle(raw as u32))?;
        memory.file = Some(file);
        Ok(memory)
    }
    /// Append backing without copying the prefix or changing its existing aliases.
    pub fn append_shared(prefix: Arc<Self>, tail: Arc<Self>) -> Result<Self, Error> {
        let mut parts = prefix.parts.clone().unwrap_or_else(|| alloc::vec![prefix]);
        parts.push(tail);
        let handles = parts.iter().map(|m| m.handle().map(|h| h.0 as u64))
            .collect::<Result<Vec<_>, _>>()?;
        let raw = sys::raw(81, [handles.as_ptr() as u64, handles.len() as u64, 0, 0, 0, 0])?;
        let mut memory = Self::adopt(Handle(raw as u32))?;
        memory.parts = Some(parts);
        Ok(memory)
    }
    pub fn read(&self, offset: u64, buffer: &mut [u8]) -> Result<(), Error> {
        if offset
            .checked_add(buffer.len() as u64)
            .is_none_or(|end| end > self.size())
        {
            return Err(Error::OutOfRange);
        }
        for (index, chunk) in buffer.chunks_mut(60 * 1024).enumerate() {
            sys::raw(
                96,
                [
                    self.handle()?.0 as u64,
                    offset + (index * 60 * 1024) as u64,
                    chunk.as_mut_ptr() as u64,
                    chunk.len() as u64,
                    0,
                    0,
                ],
            )?;
        }
        Ok(())
    }
    pub fn write(&self, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        if !self.writable() {
            return Err(Error::AccessDenied);
        }
        if offset
            .checked_add(bytes.len() as u64)
            .is_none_or(|end| end > self.size())
        {
            return Err(Error::OutOfRange);
        }
        for (index, chunk) in bytes.chunks(60 * 1024).enumerate() {
            sys::raw(
                97,
                [
                    self.handle()?.0 as u64,
                    offset + (index * 60 * 1024) as u64,
                    chunk.as_ptr() as u64,
                    chunk.len() as u64,
                    0,
                    0,
                ],
            )?;
        }
        Ok(())
    }
    pub fn copy_from(
        &self,
        offset: u64,
        source: &Memory,
        source_offset: u64,
        length: u64,
    ) -> Result<(), Error> {
        if offset
            .checked_add(length)
            .is_none_or(|end| end > self.size())
            || source_offset
                .checked_add(length)
                .is_none_or(|end| end > source.size())
        {
            return Err(Error::OutOfRange);
        }
        let mut buffer = alloc::vec![0;length.min(60*1024)as usize];
        let mut done = 0;
        while done < length {
            let n = (length - done).min(buffer.len() as u64) as usize;
            source.read(source_offset + done, &mut buffer[..n])?;
            self.write(offset + done, &buffer[..n])?;
            done += n as u64;
        }
        Ok(())
    }
    pub fn read_only(mut self) -> Result<Self, Error> {
        let mask = self.cap.info.rights & !rights::WRITE;
        let new = if self.cap.info.rights & rights::DUPLICATE != 0 {
            sys::dup(self.handle()?, mask)?
        } else {
            let at = sys::vm_map(self.handle()?, 0, self.size(), 0, vm::READ)?;
            let result = sys::vm_memory(at);
            let _ = sys::vm_unmap(at, self.size());
            result?.0
        };
        self.cap = Cap::adopt(new)?;
        Ok(self)
    }
}
