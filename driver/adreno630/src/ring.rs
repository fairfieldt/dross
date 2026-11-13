// SPDX-License-Identifier: GPL-2.0-only
//! Single-owner A630 CP ring and fence lifecycle. Wire packets follow Linux
//! v6.12 a6xx_submit/a6xx_flush; no arbitrary client PM4 is accepted.
use crate::pm4::{self, Buffer};
use core::mem::ManuallyDrop;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Ready,
    Submitted,
    Faulted,
    Stopped,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    State,
    Mapping,
    Destination,
    RingFull,
    CorruptReadPointer,
    Packet(pm4::Error),
    Platform,
    Timeout,
    Device(u32),
}

/// The native backend owns the ring, fence, shadow and destination mappings.
/// All cache/device operations must apply to those exact scoped mappings.
pub trait Io {
    fn ring_words(&self) -> usize;
    fn read_pointer(&mut self) -> u32;
    fn write_pointer(&mut self) -> u32;
    fn write_ring(&mut self, index: usize, value: u32);
    fn publish(&mut self);
    /// MMIO CP_RB_WPTR word register0x807. Must follow a full device barrier.
    fn commit(&mut self, write_pointer: u32);
    fn fence_buffer(&self) -> Buffer;
    /// Invalidate the fence's cache line then perform a device-visible read.
    fn read_fence(&mut self) -> u32;
    fn shadow_iova(&self) -> u64;
    fn writable_destination(&self, destination: Buffer) -> bool;
    /// Hold GMU GPU_SET OOB (legacy set16/ack24) during ring MMIO access.
    fn begin_access(&mut self) -> Result<(), Error>;
    fn end_access(&mut self);
    fn fault(&mut self) -> Option<u32>;
    fn now_ns(&mut self) -> u64;
    fn pause(&mut self);
    /// Stop SQE/IRQs and prove the GPU and scoped DMA domain quiescent before
    /// any backing Memory object can be freed. Failure retains ownership.
    fn stop_and_quiesce(&mut self) -> Result<(), Error>;
}

/// Holds mappings across all submissions. Fault/timeout quarantines the entire
/// backend until the supervisor resets hardware; Drop cannot free live DMA.
pub struct Owner<I: Io> {
    io: ManuallyDrop<I>,
    state: State,
    write: usize,
    sequence: u32,
}
impl<I: Io> Owner<I> {
    /// Adopt an initialized, empty hardware ring.
    ///
    /// # Safety
    /// GMU power/HFI initialization, the A630 GPU register sequence, validated
    /// SQE firmware, CP_ME_INIT, signed-ZAP PAS authentication and
    /// CP_SET_SECURE_MODE(0) must have completed. GPU stream0 maps only this
    /// owner's buffers. Ring/shadow/fence must be initialized and remain alive.
    pub unsafe fn from_initialized(io: I) -> Result<Self, Error> {
        // The backend already owns a live DMA master; even invalid metadata
        // must not accidentally drop/free it on this constructor's error path.
        let mut io = ManuallyDrop::new(io);
        let words = io.ring_words();
        if words < 1024 || !words.is_power_of_two() || words > 1 << 20 || io.shadow_iova() & 3 != 0 {
            return Err(Error::Mapping);
        }
        io.begin_access()?;
        let read = io.read_pointer();
        let write = io.write_pointer();
        io.end_access();
        if read as usize >= words || read != write {
            return Err(Error::CorruptReadPointer);
        }
        // Never confuse an old firmware completion with this owner's first job.
        let sequence = io.read_fence();
        Ok(Self { io, state: State::Ready, write: write as usize, sequence })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn submit_write(&mut self, destination: Buffer, offset: u64, values: &[u32]) -> Result<u32, Error> {
        if self.state != State::Ready {
            return Err(Error::State);
        }
        if !self.io.writable_destination(destination) {
            return Err(Error::Destination);
        }
        // Fixed finite memory-write workload; there are no user-supplied loops,
        // indirect command buffers, register writes or page-table commands.
        if values.len() > 1013 {
            return Err(Error::Packet(pm4::Error::TooLarge));
        }
        let mut packet = [0u32; 1024];
        let n = pm4::write(destination, offset, values, &mut packet).map_err(Error::Packet)?;
        let sequence = self.sequence.wrapping_add(1);
        let fence = self.io.fence_buffer();
        let n = n + pm4::fence(fence, 0, sequence, &mut packet[n..]).map_err(Error::Packet)?;
        // Patched A630 SQE supports WHERE_AM_I to update the privileged RPTR
        // shadow. This is emitted after every flush, as upstream requires.
        let address = self.io.shadow_iova();
        if address.checked_add(4).is_none() {
            return Err(Error::Mapping);
        }
        packet[n..n + 3].copy_from_slice(&[
            pm4::packet(0x62, 2).map_err(Error::Packet)?,
            address as u32,
            (address >> 32) as u32,
        ]);
        let total = n + 3;
        self.io.begin_access()?;
        let read = self.io.read_pointer() as usize;
        let words = self.io.ring_words();
        if read >= words {
            self.state = State::Faulted;
            return Err(Error::CorruptReadPointer);
        }
        if (read + words - self.write - 1) % words < total {
            self.io.end_access();
            return Err(Error::RingFull);
        }
        for (n, value) in packet[..total].iter().copied().enumerate() {
            self.io.write_ring((self.write + n) % words, value);
        }
        self.write = (self.write + total) % words;
        self.io.publish();
        self.io.commit(self.write as u32);
        self.sequence = sequence;
        self.state = State::Submitted;
        Ok(sequence)
    }
    /// Wait under the same GMU power hold acquired for submission. A timeout
    /// does not release the hold or mappings: recovery must stop/reset hardware.
    pub fn complete(&mut self, timeout_ns: u64) -> Result<(), Error> {
        if self.state != State::Submitted {
            return Err(Error::State);
        }
        let started = self.io.now_ns();
        loop {
            if let Some(status) = self.io.fault() {
                self.state = State::Faulted;
                return Err(Error::Device(status));
            }
            if self.io.read_fence() == self.sequence {
                self.io.end_access();
                self.state = State::Ready;
                return Ok(());
            }
            if self.io.now_ns().wrapping_sub(started) >= timeout_ns {
                self.state = State::Faulted;
                return Err(Error::Timeout);
            }
            self.io.pause();
        }
    }
    pub fn stop(&mut self) -> Result<(), Error> {
        if self.state != State::Ready {
            return Err(Error::State);
        }
        match self.io.stop_and_quiesce() {
            Ok(()) => {
                self.state = State::Stopped;
                Ok(())
            }
            Err(error) => {
                self.state = State::Faulted;
                Err(error)
            }
        }
    }
    pub fn into_stopped(self) -> Result<I, Self> {
        if self.state != State::Stopped {
            return Err(self);
        }
        let mut this = ManuallyDrop::new(self);
        // SAFETY: the backend proved no more DMA before state became Stopped.
        Ok(unsafe { ManuallyDrop::take(&mut this.io) })
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    struct Fake {
        ring: [u32; 1024],
        read: u32,
        write: u32,
        fence: u32,
        clock: u64,
        held: bool,
        published: bool,
        complete: bool,
        fault: Option<u32>,
        stopped: bool,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                ring: [0; 1024],
                read: 0,
                write: 0,
                fence: u32::MAX,
                clock: 0,
                held: false,
                published: false,
                complete: true,
                fault: None,
                stopped: false,
            }
        }
    }
    impl Io for Fake {
        fn ring_words(&self) -> usize {
            1024
        }
        fn read_pointer(&mut self) -> u32 {
            assert!(self.held);
            self.read
        }
        fn write_pointer(&mut self) -> u32 {
            assert!(self.held);
            self.write
        }
        fn write_ring(&mut self, i: usize, v: u32) {
            assert!(self.held);
            self.ring[i] = v;
            self.published = false;
        }
        fn publish(&mut self) {
            self.published = true;
        }
        fn commit(&mut self, w: u32) {
            assert!(self.held && self.published);
            self.read = w;
            self.write = w;
            if self.complete {
                self.fence = self.ring[(w as usize + 1024 - 4) % 1024];
            }
        }
        fn fence_buffer(&self) -> Buffer {
            Buffer::new(0x2000, 4096).unwrap()
        }
        fn read_fence(&mut self) -> u32 {
            self.fence
        }
        fn shadow_iova(&self) -> u64 {
            0x3000
        }
        fn writable_destination(&self, b: Buffer) -> bool {
            b.extent() == (0x4000, 4096)
        }
        fn begin_access(&mut self) -> Result<(), Error> {
            assert!(!self.held);
            self.held = true;
            Ok(())
        }
        fn end_access(&mut self) {
            assert!(self.held);
            self.held = false;
        }
        fn fault(&mut self) -> Option<u32> {
            self.fault
        }
        fn now_ns(&mut self) -> u64 {
            self.clock
        }
        fn pause(&mut self) {
            self.clock = self.clock.wrapping_add(1);
        }
        fn stop_and_quiesce(&mut self) -> Result<(), Error> {
            assert!(!self.held);
            self.stopped = true;
            Ok(())
        }
    }
    fn owner() -> Owner<Fake> {
        unsafe { Owner::from_initialized(Fake::new()) }.unwrap()
    }
    #[test]
    fn sequence_wrap_cache_flush_fence_and_safe_retirement() {
        let mut owner = owner();
        assert_eq!(owner.submit_write(Buffer::new(0x4000, 4096).unwrap(), 0, &[0x12345678]).unwrap(), 0);
        assert_eq!(owner.state(), State::Submitted);
        assert_eq!(owner.io.ring[5], 4 | (1 << 31));
        owner.complete(10).unwrap();
        assert_eq!(owner.state(), State::Ready);
        owner.stop().unwrap();
        assert!(owner.into_stopped().ok().unwrap().stopped);
    }
    #[test]
    fn adopts_completed_bootstrap_cursor_and_refuses_pending_ring() {
        let mut io = Fake::new();
        io.read = 17;
        io.write = 17;
        let mut owner = unsafe { Owner::from_initialized(io) }.unwrap();
        owner.submit_write(Buffer::new(0x4000, 4096).unwrap(), 0, &[1]).unwrap();
        assert_eq!(owner.io.ring[17], pm4::packet(0x3d, 3).unwrap());
        owner.complete(10).unwrap();
        owner.stop().unwrap();
        let mut io = Fake::new();
        io.read = 17;
        io.write = 20;
        assert!(matches!(unsafe { Owner::from_initialized(io) }, Err(Error::CorruptReadPointer)));
    }
    #[test]
    fn stalled_fence_retains_power_and_dma() {
        let mut owner = owner();
        owner.io.complete = false;
        owner.submit_write(Buffer::new(0x4000, 4096).unwrap(), 0, &[1]).unwrap();
        assert_eq!(owner.complete(5), Err(Error::Timeout));
        assert_eq!(owner.state(), State::Faulted);
        assert!(owner.io.held);
        assert_eq!(owner.stop(), Err(Error::State));
        assert!(owner.into_stopped().is_err());
    }
    #[test]
    fn refuse_unowned_destination_and_corrupt_hardware_read_pointer() {
        let mut owner = owner();
        assert_eq!(owner.submit_write(Buffer::new(0x5000, 4096).unwrap(), 0, &[1]), Err(Error::Destination));
        owner.io.read = 1024;
        assert_eq!(owner.submit_write(Buffer::new(0x4000, 4096).unwrap(), 0, &[1]), Err(Error::CorruptReadPointer));
        assert_eq!(owner.state(), State::Faulted);
    }
}
