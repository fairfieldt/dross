// SPDX-License-Identifier: GPL-2.0-or-later
//! Trusted-owner BO backing only: no UAT publication, GPU execution or app protocol.
//! Complete private 16 KiB chunks compose one exact-sized ordinary Memory view.
//! Physical spans stay inside the owner. Drop never closes handles or unpins DMA;
//! prepare failures return their backing for explicit unpublished rollback or custody.
use alloc::vec::Vec;
use dross_abi::{Error, dma::private, rights, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

pub(crate) const MAX_BO_BYTES: u64 = 1 << 30;
const MAX_CHUNKS: usize = (MAX_BO_BYTES / private::MAX_ALLOCATION) as usize;
const PHYSICAL_LIMIT: u64 = 1 << 40;

/// An owner-only contiguous physical span, never a public BO descriptor field.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub offset: u64,
    pub physical: u64,
    pub bytes: u64,
}
struct Chunk {
    memory: Option<Handle>,
    span: Span,
    pinned: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Unpublished,
    MayBeVisible,
    Releasing,
    Released,
}

/// Syscall boundary separated for host failure/ownership tests. Its success
/// contracts are the actual private DMA and MEM_COMPOSE ABI, not success stubs.
pub(crate) trait Backend {
    fn allocate(&mut self, scope: Handle, bytes: u64) -> Result<(Handle, u64), Error>;
    fn compose(&mut self, parts: &[Handle]) -> Result<Handle, Error>;
    fn size(&mut self, memory: Handle) -> Result<u64, Error>;
    fn reclaim(&mut self, scope: Handle, memory: Handle) -> Result<(), Error>;
    fn close(&mut self, memory: Handle) -> Result<(), Error>;
    /// Pin a client's Memory in `scope`; fills one physical address per
    /// 16 KiB granule and returns the count. Reclaim ends the pin.
    fn import(
        &mut self,
        _scope: Handle,
        _memory: Handle,
        _granules: &mut [u64],
    ) -> Result<usize, Error> {
        Err(Error::NotSupported)
    }
}
pub(crate) struct Native;
impl Backend for Native {
    fn allocate(&mut self, scope: Handle, bytes: u64) -> Result<(Handle, u64), Error> {
        sys::dma_private_buffer_create(scope, bytes)
    }
    fn compose(&mut self, parts: &[Handle]) -> Result<Handle, Error> {
        sys::mem_compose(parts)
    }
    fn size(&mut self, memory: Handle) -> Result<u64, Error> {
        sys::mem_size(memory)
    }
    fn reclaim(&mut self, scope: Handle, memory: Handle) -> Result<(), Error> {
        sys::dma_private_buffer_reclaim(scope, memory)
    }
    fn close(&mut self, memory: Handle) -> Result<(), Error> {
        sys::close(memory)
    }
    fn import(
        &mut self,
        scope: Handle,
        memory: Handle,
        granules: &mut [u64],
    ) -> Result<usize, Error> {
        sys::dma_private_import(scope, memory, granules)
    }
}

#[must_use = "retain BO custody or explicitly release with proof; Drop does not unpin"]
pub(crate) struct Buffer {
    scope: Handle,
    bytes: u64,
    memory: Option<Handle>,
    chunks: Vec<Chunk>,
    phase: Phase,
    ready: bool,
    /// `memory` is a client's Memory pinned by import; its chunks own no handles.
    imported: bool,
}
#[must_use = "a failed prepare can own private pins; retain or explicitly roll it back"]
pub(crate) struct PrepareFailure {
    pub error: Error,
    pub backing: Buffer,
}
impl core::fmt::Debug for PrepareFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PrepareFailure")
            .field("error", &self.error)
            .field("bytes", &self.backing.bytes)
            .field("chunks", &self.backing.chunks.len())
            .finish()
    }
}

pub(crate) fn chunk_count(bytes: u64) -> Result<usize, Error> {
    if bytes == 0 || bytes % private::GRANULE != 0 || bytes > MAX_BO_BYTES {
        return Err(Error::InvalidArgs);
    }
    usize::try_from((bytes - 1) / private::MAX_ALLOCATION + 1).map_err(|_| Error::OutOfRange)
}
impl Buffer {
    /// `bytes` is the already-rounded, complete BO grant. Partial final chunks
    /// are exact 16 KiB multiples; no extra tail RAM is exposed by composition.
    pub fn prepare(
        backend: &mut impl Backend,
        scope: Handle,
        bytes: u64,
    ) -> Result<Self, PrepareFailure> {
        let mut backing = Self {
            scope,
            bytes,
            memory: None,
            chunks: Vec::new(),
            phase: Phase::Unpublished,
            ready: false,
            imported: false,
        };
        let result = (|| {
            let count = chunk_count(bytes)?;
            if count > MAX_CHUNKS {
                return Err(Error::OutOfRange);
            }
            backing
                .chunks
                .try_reserve_exact(count)
                .map_err(|_| Error::NoMemory)?;
            let mut handles = Vec::new();
            handles
                .try_reserve_exact(count)
                .map_err(|_| Error::NoMemory)?;
            let mut offset = 0;
            while offset < bytes {
                let length = (bytes - offset).min(private::MAX_ALLOCATION);
                let (memory, physical) = backend.allocate(scope, length)?;
                // Retain the handle before validating any returned data. Even a
                // surprising result cannot become an automatic DMA reclaim.
                backing.chunks.push(Chunk {
                    memory: Some(memory),
                    span: Span {
                        offset,
                        physical,
                        bytes: length,
                    },
                    pinned: true,
                });
                if physical < 1 << 32
                    || physical % private::GRANULE != 0
                    || physical
                        .checked_add(length)
                        .is_none_or(|end| end > PHYSICAL_LIMIT)
                    || backing.chunks[..backing.chunks.len() - 1]
                        .iter()
                        .any(|chunk| {
                            physical < chunk.span.physical + chunk.span.bytes
                                && chunk.span.physical < physical + length
                        })
                {
                    return Err(Error::OutOfRange);
                }
                if backend.size(memory)? != length {
                    return Err(Error::InvalidArgs);
                }
                handles.push(memory);
                offset += length;
            }
            let memory = backend.compose(&handles)?;
            backing.memory = Some(memory);
            if backend.size(memory)? != bytes {
                return Err(Error::InvalidArgs);
            }
            backing.ready = true;
            Ok(())
        })();
        match result {
            Ok(()) => Ok(backing),
            Err(error) => Err(PrepareFailure { error, backing }),
        }
    }
    /// A BO over `bytes` of a client's Memory from `offset`, both whole
    /// granules. `memory` becomes this buffer's handle and is pinned until
    /// release; the GPU then reaches exactly those granules.
    pub fn import(
        backend: &mut impl Backend,
        scope: Handle,
        memory: Handle,
        offset: u64,
        bytes: u64,
    ) -> Result<Self, PrepareFailure> {
        let mut backing = Self {
            scope,
            bytes,
            memory: Some(memory),
            chunks: Vec::new(),
            phase: Phase::Unpublished,
            ready: false,
            imported: true,
        };
        let result = (|| {
            chunk_count(bytes)?;
            if offset % private::GRANULE != 0 {
                return Err(Error::InvalidArgs);
            }
            let total = backend.size(memory)?;
            if offset.checked_add(bytes).is_none_or(|end| end > total)
                || total > private::MAX_IMPORT
            {
                return Err(Error::InvalidArgs);
            }
            let mut granules = Vec::new();
            granules
                .try_reserve_exact((total / private::GRANULE) as usize)
                .map_err(|_| Error::NoMemory)?;
            granules.resize((total / private::GRANULE) as usize, 0);
            let count = backend.import(scope, memory, &mut granules)?;
            // Pinned from here: every later failure keeps the pin for explicit rollback.
            backing.chunks.try_reserve(1).map_err(|_| Error::NoMemory)?;
            backing.chunks.push(Chunk {
                memory: None,
                span: Span {
                    offset: 0,
                    physical: 0,
                    bytes: 0,
                },
                pinned: true,
            });
            if count != granules.len() {
                return Err(Error::InvalidArgs);
            }
            let first = (offset / private::GRANULE) as usize;
            let last = first + (bytes / private::GRANULE) as usize;
            let mut spans: Vec<Span> = Vec::new();
            for (index, &physical) in granules[first..last].iter().enumerate() {
                if physical < 1 << 32
                    || physical % private::GRANULE != 0
                    || physical
                        .checked_add(private::GRANULE)
                        .is_none_or(|end| end > PHYSICAL_LIMIT)
                {
                    return Err(Error::OutOfRange);
                }
                let at = index as u64 * private::GRANULE;
                match spans.last_mut() {
                    Some(span) if span.physical + span.bytes == physical => {
                        span.bytes += private::GRANULE
                    }
                    _ => {
                        spans.try_reserve(1).map_err(|_| Error::NoMemory)?;
                        spans.push(Span {
                            offset: at,
                            physical,
                            bytes: private::GRANULE,
                        });
                    }
                }
            }
            backing
                .chunks
                .try_reserve(spans.len())
                .map_err(|_| Error::NoMemory)?;
            backing.chunks.clear();
            backing.chunks.extend(spans.into_iter().map(|span| Chunk {
                memory: None,
                span,
                pinned: true,
            }));
            backing.ready = true;
            Ok(())
        })();
        match result {
            Ok(()) => Ok(backing),
            Err(error) => Err(PrepareFailure { error, backing }),
        }
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    /// Ordinary Memory only. Duplicate it for a client; do not transfer the
    /// owner's original handle or include private chunk/scope/physical fields.
    pub fn memory(&self) -> Result<Handle, Error> {
        if !matches!(self.phase, Phase::Unpublished | Phase::MayBeVisible) {
            return Err(Error::Busy);
        }
        if !self.ready {
            return Err(Error::InvalidArgs);
        }
        self.memory.ok_or(Error::InvalidArgs)
    }
    pub fn spans(&self) -> Result<impl Iterator<Item = Span> + '_, Error> {
        self.memory()?;
        if self.chunks.iter().any(|chunk| !chunk.pinned) {
            return Err(Error::Busy);
        }
        Ok(self.chunks.iter().map(|chunk| chunk.span))
    }
    /// Call before the first possible UAT/firmware publication, including a
    /// publication whose acceptance could become unknown. There is no undo.
    pub fn owner_mark_may_be_visible(&mut self) -> Result<(), Error> {
        if self.phase != Phase::Unpublished {
            return Err(Error::Busy);
        }
        self.memory()?;
        self.phase = Phase::MayBeVisible;
        Ok(())
    }
    /// Explicit proof: this newly allocated backing was never GPU reachable.
    /// Failure retains all remaining handles/pins and its release proof for retry.
    pub fn rollback_unpublished(&mut self, backend: &mut impl Backend) -> Result<(), Error> {
        if self.phase != Phase::Unpublished {
            return Err(Error::AccessDenied);
        }
        self.phase = Phase::Releasing;
        self.finish_release(backend)
    }
    /// Trusted owner has stopped all relevant writers, removed mappings and
    /// proved quiescence/reset for this backing. Closing an app is not proof.
    pub fn owner_release_after_quiescence(
        &mut self,
        backend: &mut impl Backend,
    ) -> Result<(), Error> {
        if self.phase == Phase::Released {
            return Ok(());
        }
        self.phase = Phase::Releasing;
        self.finish_release(backend)
    }
    pub fn retry_proven_release(&mut self, backend: &mut impl Backend) -> Result<(), Error> {
        if self.phase != Phase::Releasing {
            return Err(Error::AccessDenied);
        }
        self.finish_release(backend)
    }
    fn finish_release(&mut self, backend: &mut impl Backend) -> Result<(), Error> {
        if self.imported {
            // One pin covers the whole imported Memory.
            if self.chunks.iter().any(|chunk| chunk.pinned) {
                backend.reclaim(self.scope, self.memory.ok_or(Error::BadHandle)?)?;
                self.chunks
                    .iter_mut()
                    .for_each(|chunk| chunk.pinned = false);
            }
            if let Some(memory) = self.memory {
                backend.close(memory)?;
                self.memory = None;
            }
            self.phase = Phase::Released;
            self.ready = false;
            return Ok(());
        }
        for chunk in &mut self.chunks {
            if chunk.pinned {
                backend.reclaim(self.scope, chunk.memory.ok_or(Error::BadHandle)?)?;
                chunk.pinned = false;
            }
        }
        if let Some(memory) = self.memory {
            backend.close(memory)?;
            self.memory = None;
        }
        for chunk in &mut self.chunks {
            if let Some(memory) = chunk.memory {
                backend.close(memory)?;
                chunk.memory = None;
            }
        }
        self.phase = Phase::Released;
        self.ready = false;
        Ok(())
    }
}

fn readonly_composition(buffer: &Buffer) -> Result<(), Error> {
    let mut aliases = Vec::new();
    aliases
        .try_reserve_exact(buffer.chunks.len())
        .map_err(|_| Error::NoMemory)?;
    let mut view = None;
    let check = (|| {
        for chunk in &buffer.chunks {
            aliases.push(sys::dup(
                chunk.memory.ok_or(Error::BadHandle)?,
                rights::READ | rights::MAP | rights::TRANSFER,
            )?);
        }
        let composed = sys::mem_compose(&aliases)?;
        view = Some(composed);
        match sys::vm_map(composed, 0, buffer.bytes, 0, vm::READ | vm::WRITE) {
            Err(Error::AccessDenied) => {}
            Ok(address) => {
                sys::vm_unmap(address, buffer.bytes)?;
                return Err(Error::AccessDenied);
            }
            Err(error) => return Err(error),
        }
        let address = sys::vm_map(composed, 0, buffer.bytes, 0, vm::READ)?;
        sys::vm_unmap(address, buffer.bytes)?;
        Ok(())
    })();
    let mut cleanup = Ok(());
    if let Some(view) = view {
        if let Err(error) = sys::close(view) {
            cleanup = Err(error);
        }
    }
    for alias in aliases {
        if let Err(error) = sys::close(alias) {
            cleanup = Err(error);
        }
    }
    check.and(cleanup)
}
fn check_buffer(buffer: &Buffer) -> Result<(), Error> {
    let memory = buffer.memory()?;
    if sys::mem_size(memory)? != buffer.bytes {
        return Err(Error::InvalidArgs);
    }
    readonly_composition(buffer)?;
    let address = sys::vm_map(memory, 0, buffer.bytes, 0, vm::READ | vm::WRITE)?;
    let check = (|| {
        // SAFETY: exclusive CPU access to fresh complete owned chunks. This
        // check never publishes their physical spans to a UAT or firmware.
        let bytes =
            unsafe { core::slice::from_raw_parts_mut(address as *mut u8, buffer.bytes as usize) };
        if bytes.iter().any(|byte| *byte != 0) {
            return Err(Error::InvalidArgs);
        }
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (index as u8)
                .wrapping_mul(31)
                .wrapping_add((index >> 24) as u8);
        }
        if bytes.iter().enumerate().any(|(index, byte)| {
            *byte
                != (index as u8)
                    .wrapping_mul(31)
                    .wrapping_add((index >> 24) as u8)
        }) {
            return Err(Error::InvalidArgs);
        }
        for span in buffer.spans()? {
            if span.physical < 1 << 32 || span.offset + span.bytes > buffer.bytes {
                return Err(Error::OutOfRange);
            }
        }
        Ok(())
    })();
    check.and(sys::vm_unmap(address, buffer.bytes))
}

/// Native CPU-only acceptance callable by main after reading the real hardware
/// bootstrap. It never starts AGX or publishes these allocations to a device.
pub(crate) fn check(boot: &Bootstrap) -> Result<(), Error> {
    if boot.value_u64("chip") != Some(0x8112) {
        return Err(Error::NotSupported);
    }
    let scope = boot.handle("dma").ok_or(Error::NotFound)?;
    let mut backend = Native;
    for size in [
        64 << 20,
        128 << 20,
        256 << 20,
        (64 << 20) + private::GRANULE,
    ] {
        let mut buffer = match Buffer::prepare(&mut backend, scope, size) {
            Ok(buffer) => buffer,
            Err(mut failed) => {
                let rollback = failed.backing.rollback_unpublished(&mut backend);
                println!(
                    "agx BO: prepare failed {:?}; explicit unpublished rollback {:?}",
                    failed.error, rollback
                );
                return Err(rollback.err().unwrap_or(failed.error));
            }
        };
        let checked = check_buffer(&buffer);
        let released = buffer.rollback_unpublished(&mut backend);
        checked?;
        released?;
        println!(
            "agx BO: {size} composed bytes, zero/pattern/rights and explicit unpublished release passed"
        );
    }
    println!("agx BO:64/128/256MiB and exact trailing16KiB checks passed; no GPU publication");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::{BTreeMap, BTreeSet};
    const SCOPE: Handle = Handle(9000);
    #[derive(Default)]
    struct Mock {
        next: u32,
        sizes: BTreeMap<Handle, u64>,
        pins: BTreeSet<Handle>,
        allocations: Vec<(Handle, u64)>,
        composed: Vec<Vec<Handle>>,
        reclaims: Vec<Handle>,
        closes: Vec<Handle>,
        fail_allocate: Option<usize>,
        fail_compose: bool,
        bad_chunk_size: bool,
        bad_composed_size: bool,
        bad_physical: bool,
        overlap_physical: bool,
        fail_reclaim_once: Option<Handle>,
        fail_close_once: Option<Handle>,
    }
    impl Mock {
        fn handle(&mut self, size: u64) -> Handle {
            self.next += 1;
            let handle = Handle(self.next);
            self.sizes.insert(handle, size);
            handle
        }
    }
    impl Backend for Mock {
        fn allocate(&mut self, scope: Handle, bytes: u64) -> Result<(Handle, u64), Error> {
            assert_eq!(scope, SCOPE);
            assert!(
                bytes != 0 && bytes <= private::MAX_ALLOCATION && bytes % private::GRANULE == 0
            );
            if self.fail_allocate == Some(self.allocations.len()) {
                return Err(Error::NoMemory);
            }
            let handle = self.handle(bytes);
            self.allocations.push((handle, bytes));
            self.pins.insert(handle);
            let physical = if self.bad_physical {
                u64::MAX
            } else if self.overlap_physical {
                1 << 35
            } else {
                (1 << 35) + handle.0 as u64 * (32 << 20)
            };
            Ok((handle, physical))
        }
        fn compose(&mut self, parts: &[Handle]) -> Result<Handle, Error> {
            if self.fail_compose {
                return Err(Error::NoResources);
            }
            self.composed.push(parts.to_vec());
            let bytes = parts.iter().map(|h| self.sizes[h]).sum::<u64>()
                + if self.bad_composed_size {
                    private::GRANULE
                } else {
                    0
                };
            Ok(self.handle(bytes))
        }
        fn size(&mut self, memory: Handle) -> Result<u64, Error> {
            Ok(self.sizes[&memory]
                + if self.bad_chunk_size && self.pins.contains(&memory) {
                    private::GRANULE
                } else {
                    0
                })
        }
        fn reclaim(&mut self, scope: Handle, memory: Handle) -> Result<(), Error> {
            assert_eq!(scope, SCOPE);
            self.reclaims.push(memory);
            if self.fail_reclaim_once == Some(memory) {
                self.fail_reclaim_once = None;
                return Err(Error::Busy);
            }
            assert!(self.pins.remove(&memory), "no double reclaim");
            Ok(())
        }
        fn import(
            &mut self,
            scope: Handle,
            memory: Handle,
            granules: &mut [u64],
        ) -> Result<usize, Error> {
            assert_eq!(scope, SCOPE);
            assert!(self.pins.insert(memory), "one pin per import");
            // Granules 0..4 contiguous, then a gap, then 2 contiguous.
            for (index, granule) in granules.iter_mut().enumerate() {
                let base = if index < 4 { 1 << 35 } else { 1 << 36 };
                *granule = base + index as u64 * private::GRANULE;
            }
            Ok(granules.len())
        }
        fn close(&mut self, memory: Handle) -> Result<(), Error> {
            self.closes.push(memory);
            if self.fail_close_once == Some(memory) {
                self.fail_close_once = None;
                return Err(Error::Busy);
            }
            assert!(
                !self.pins.contains(&memory),
                "no close before explicit unpin"
            );
            assert!(self.sizes.remove(&memory).is_some());
            Ok(())
        }
    }

    #[test]
    fn exact_boundary_and_normal_wgpu_sizes_compose_noncontiguous_chunks_in_order() {
        for bytes in [
            private::GRANULE,
            private::MAX_ALLOCATION - private::GRANULE,
            private::MAX_ALLOCATION,
            private::MAX_ALLOCATION + private::GRANULE,
            64 << 20,
            128 << 20,
            256 << 20,
            MAX_BO_BYTES,
        ] {
            let mut backend = Mock::default();
            let mut buffer = Buffer::prepare(&mut backend, SCOPE, bytes).unwrap();
            assert_eq!(buffer.bytes(), bytes);
            assert_eq!(backend.size(buffer.memory().unwrap()), Ok(bytes));
            assert_eq!(backend.composed.len(), 1);
            assert_eq!(backend.allocations.len(), chunk_count(bytes).unwrap());
            let spans: Vec<_> = buffer.spans().unwrap().collect();
            let mut offset = 0;
            for span in spans {
                assert_eq!(span.offset, offset);
                assert_eq!(span.bytes, (bytes - offset).min(private::MAX_ALLOCATION));
                assert_eq!(span.physical % private::GRANULE, 0);
                offset += span.bytes;
            }
            assert_eq!(offset, bytes);
            assert!(backend.reclaims.is_empty() && backend.closes.is_empty());
            buffer.rollback_unpublished(&mut backend).unwrap();
            assert!(backend.pins.is_empty() && backend.sizes.is_empty());
        }
    }
    #[test]
    fn invalid_sizes_fail_before_allocating_or_composing() {
        for bytes in [
            0,
            1,
            private::GRANULE - 1,
            MAX_BO_BYTES + private::GRANULE,
            u64::MAX,
        ] {
            let mut backend = Mock::default();
            let mut failed = Buffer::prepare(&mut backend, SCOPE, bytes).err().unwrap();
            assert_eq!(failed.error, Error::InvalidArgs);
            assert!(backend.allocations.is_empty() && backend.composed.is_empty());
            failed.backing.rollback_unpublished(&mut backend).unwrap();
            assert!(backend.reclaims.is_empty() && backend.closes.is_empty());
        }
    }
    #[test]
    fn allocation_and_compose_failures_return_all_backing_without_implicit_reclaim() {
        let mut backend = Mock {
            fail_allocate: Some(2),
            ..Mock::default()
        };
        let failed = Buffer::prepare(&mut backend, SCOPE, 64 << 20)
            .err()
            .unwrap();
        assert_eq!(failed.error, Error::NoMemory);
        assert_eq!(failed.backing.chunks.len(), 2);
        assert_eq!(backend.pins.len(), 2);
        drop(failed);
        assert_eq!(
            backend.pins.len(),
            2,
            "Drop does not supply a quiescence proof"
        );
        assert!(backend.reclaims.is_empty() && backend.closes.is_empty());
        let mut backend = Mock {
            fail_compose: true,
            ..Mock::default()
        };
        let mut failed = Buffer::prepare(&mut backend, SCOPE, 256 << 20)
            .err()
            .unwrap();
        assert_eq!(failed.error, Error::NoResources);
        assert_eq!(failed.backing.chunks.len(), 16);
        assert_eq!(backend.pins.len(), 16);
        assert!(backend.reclaims.is_empty());
        failed.backing.rollback_unpublished(&mut backend).unwrap();
        assert!(backend.pins.is_empty() && backend.sizes.is_empty());
    }
    #[test]
    fn invalid_backend_results_retain_every_known_handle_for_explicit_cleanup() {
        for mut backend in [
            Mock {
                bad_chunk_size: true,
                ..Mock::default()
            },
            Mock {
                bad_composed_size: true,
                ..Mock::default()
            },
            Mock {
                bad_physical: true,
                ..Mock::default()
            },
            Mock {
                overlap_physical: true,
                ..Mock::default()
            },
        ] {
            let mut failed = Buffer::prepare(&mut backend, SCOPE, 64 << 20)
                .err()
                .unwrap();
            assert!(!failed.backing.chunks.is_empty());
            assert!(!backend.pins.is_empty());
            assert!(backend.reclaims.is_empty() && backend.closes.is_empty());
            assert_eq!(failed.backing.memory(), Err(Error::InvalidArgs));
            assert_eq!(
                failed.backing.owner_mark_may_be_visible(),
                Err(Error::InvalidArgs)
            );
            failed.backing.rollback_unpublished(&mut backend).unwrap();
            assert!(backend.pins.is_empty() && backend.sizes.is_empty());
        }
    }
    #[test]
    fn possible_or_unknown_publication_refuses_unpublished_rollback_and_drop_keeps_pins() {
        let mut backend = Mock::default();
        let mut buffer = Buffer::prepare(&mut backend, SCOPE, 128 << 20).unwrap();
        buffer.owner_mark_may_be_visible().unwrap();
        assert_eq!(
            buffer.rollback_unpublished(&mut backend),
            Err(Error::AccessDenied)
        );
        assert_eq!(
            buffer.retry_proven_release(&mut backend),
            Err(Error::AccessDenied)
        );
        drop(buffer);
        assert_eq!(backend.pins.len(), 8);
        assert!(backend.reclaims.is_empty() && backend.closes.is_empty());
    }
    #[test]
    fn partial_reclaim_keeps_state_and_retries_without_reclaiming_an_earlier_span_twice() {
        let mut backend = Mock::default();
        let mut buffer = Buffer::prepare(&mut backend, SCOPE, 64 << 20).unwrap();
        let first = buffer.chunks[0].memory.unwrap();
        backend.fail_reclaim_once = buffer.chunks[1].memory;
        buffer.owner_mark_may_be_visible().unwrap();
        assert_eq!(
            buffer.owner_release_after_quiescence(&mut backend),
            Err(Error::Busy)
        );
        assert_eq!(backend.pins.len(), 3);
        assert_eq!(buffer.memory(), Err(Error::Busy));
        assert!(matches!(buffer.spans(), Err(Error::Busy)));
        assert_eq!(buffer.owner_mark_may_be_visible(), Err(Error::Busy));
        assert_eq!(
            buffer.rollback_unpublished(&mut backend),
            Err(Error::AccessDenied)
        );
        buffer.retry_proven_release(&mut backend).unwrap();
        assert_eq!(backend.reclaims.iter().filter(|&&h| h == first).count(), 1);
        assert!(backend.pins.is_empty() && backend.sizes.is_empty());
        assert_eq!(buffer.phase, Phase::Released);
        buffer.owner_release_after_quiescence(&mut backend).unwrap();
    }
    #[test]
    fn close_failure_keeps_the_last_ordinary_view_and_release_proof_for_retry() {
        let mut backend = Mock::default();
        let mut buffer = Buffer::prepare(&mut backend, SCOPE, 64 << 20).unwrap();
        let memory = buffer.memory().unwrap();
        backend.fail_close_once = Some(memory);
        assert_eq!(buffer.rollback_unpublished(&mut backend), Err(Error::Busy));
        assert!(backend.pins.is_empty());
        assert_eq!(buffer.memory, Some(memory));
        let unpins = backend.reclaims.len();
        buffer.retry_proven_release(&mut backend).unwrap();
        assert_eq!(backend.reclaims.len(), unpins);
        assert!(backend.sizes.is_empty());
    }

    #[test]
    fn imports_map_a_granule_range_as_coalesced_spans_and_release_one_pin() {
        let mut backend = Mock::default();
        let memory = backend.handle(6 * private::GRANULE);
        let mut buffer = Buffer::import(
            &mut backend,
            SCOPE,
            memory,
            private::GRANULE,
            5 * private::GRANULE,
        )
        .unwrap();
        let spans: Vec<_> = buffer.spans().unwrap().collect();
        assert_eq!(spans.len(), 2);
        assert_eq!(
            (spans[0].offset, spans[0].physical, spans[0].bytes),
            (0, (1 << 35) + private::GRANULE, 3 * private::GRANULE)
        );
        assert_eq!(
            (spans[1].offset, spans[1].bytes),
            (3 * private::GRANULE, 2 * private::GRANULE)
        );
        assert_eq!(buffer.memory().unwrap(), memory);
        buffer.owner_release_after_quiescence(&mut backend).unwrap();
        assert_eq!(backend.reclaims, [memory]);
        assert_eq!(backend.closes, [memory]);
        assert!(backend.pins.is_empty());
    }

    #[test]
    fn imports_refuse_partial_granules_and_ranges_past_the_memory() {
        for (offset, bytes) in [
            (1, private::GRANULE),
            (0, private::GRANULE + 1),
            (private::GRANULE, 6 * private::GRANULE),
        ] {
            let mut backend = Mock::default();
            let memory = backend.handle(6 * private::GRANULE);
            let mut failed = Buffer::import(&mut backend, SCOPE, memory, offset, bytes)
                .err()
                .unwrap();
            assert_eq!(failed.error, Error::InvalidArgs);
            assert!(backend.pins.is_empty(), "refused before any pin");
            failed.backing.rollback_unpublished(&mut backend).unwrap();
            assert_eq!(backend.closes, [memory]);
        }
    }
}
