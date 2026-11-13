// SPDX-License-Identifier: GPL-2.0-only
//! Private, finite CPU bridge. All timing is explicitly modeled. No hardware
//! capture constructor, public audio endpoint, codec access or timer authority.
//! 4096 frames is a model block, not an established ADMAC period size.
extern crate alloc;
use audiod::protection::{self as guard, FeedbackStamp, ModelDecision, OwnerConfig, Profile};
use sha2::{Digest, Sha256};
#[path = "client.rs"]
pub mod client;
#[path = "service.rs"]
pub mod service;
#[cfg(any(test, feature = "feedback-native"))]
#[path = "tests.rs"]
pub mod tests;

// Little-endian fixed envelope: magic, epoch, sequence, start/end nanoseconds,
// first sample frame, absolute deadline, four millibel gains, profile, frames,
// rate, channels, bits, modeled-provenance tag, custody ordinal, SHA256(samples).
// Profile 1 fixes IV.md's LW I/V, RW I/V, LT I/V, RT I/V lane order and
// sample/32768 * (3.75 A, 14 V) scaling. No peer-selectable calibration exists.
pub const REQUEST_BYTES: usize = 176;
pub const REPLY_BYTES: usize = REQUEST_BYTES + 16;
pub const MODEL_BYTES: usize = guard::SAMPLES * 2;
/// How long after a block's nominal end its decision may arrive. It covers the
/// owner's wake-up and a kernel stall on its CPU (64 ms measured while Wi-Fi's
/// PCIe link mapped DMA at boot, which at 20 ms cut the speakers for the rest of
/// that boot), and stays well inside the 246 ms the kernel allows after each
/// capture before it cuts: a decision this late still renews before the
/// previous deadline (about 160 ms after the block).
pub const BUDGET_NS: u64 = 100_000_000;
const MAGIC: u64 = 0x314c444d46414956; // VIAFMDL1, modeled only
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Closed,
    Metadata,
    Sequence,
    Clock,
    Deadline,
    Busy,
    Custody,
    Shape,
    Mutation,
    Capability,
    Ipc,
    Model,
}

/// Explicit software clock experiment; not a receipt from a hardware owner.
#[derive(Clone, Copy)]
pub struct ModeledEpoch {
    epoch: u64,
    origin_ns: u64,
    config: OwnerConfig,
}
impl ModeledEpoch {
    pub fn new(epoch: u64, origin_ns: u64, config: OwnerConfig) -> Result<Self, Error> {
        if epoch == 0
            || config
                .amp_gain_mb()
                .iter()
                .any(|g| !(1100..=1850).contains(g) || (g - 1100) % 50 != 0)
        {
            return Err(Error::Metadata);
        }
        let value = Self {
            epoch,
            origin_ns,
            config,
        };
        value.request(3, [0; 32])?;
        Ok(value)
    }
    fn boundary(self, frame: u64) -> Result<u64, Error> {
        self.origin_ns
            .checked_add(
                frame.checked_mul(1_000_000_000).ok_or(Error::Clock)? / guard::RATE_HZ as u64,
            )
            .ok_or(Error::Clock)
    }
    fn request(self, ordinal: usize, digest: [u8; 32]) -> Result<Request, Error> {
        let first_frame = ordinal as u64 * guard::FRAMES as u64;
        let start = self.boundary(first_frame)?;
        let end = self.boundary(first_frame + guard::FRAMES as u64)?;
        let deadline = end
            .checked_add(BUDGET_NS)
            .filter(|v| *v != u64::MAX)
            .ok_or(Error::Clock)?;
        Ok(Request {
            stamp: FeedbackStamp {
                profile: Profile::J41348kS16,
                epoch: self.epoch,
                sequence: ordinal as u64 + 1,
                capture_started_ns: start,
                capture_completed_ns: end,
                rate_hz: guard::RATE_HZ,
                channels: guard::CHANNELS,
                frames: guard::FRAMES,
                sample_bits: guard::SAMPLE_BITS,
                amp_gain_mb: self.config.amp_gain_mb(),
            },
            first_frame,
            deadline,
            ordinal,
            digest,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub(crate) stamp: FeedbackStamp,
    first_frame: u64,
    deadline: u64,
    ordinal: usize,
    digest: [u8; 32],
}
impl Request {
    pub fn deadline_ns(self) -> u64 {
        self.deadline
    }
    pub fn encode(self) -> [u8; REQUEST_BYTES] {
        let s = self.stamp;
        let words = [
            MAGIC,
            s.epoch,
            s.sequence,
            s.capture_started_ns,
            s.capture_completed_ns,
            self.first_frame,
            self.deadline,
            s.amp_gain_mb[0] as u64,
            s.amp_gain_mb[1] as u64,
            s.amp_gain_mb[2] as u64,
            s.amp_gain_mb[3] as u64,
            1,
            s.frames as u64,
            s.rate_hz as u64,
            s.channels as u64,
            s.sample_bits as u64,
            1,
            self.ordinal as u64,
        ];
        let mut out = [0; REQUEST_BYTES];
        for (chunk, word) in out.chunks_exact_mut(8).zip(words) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        out[144..].copy_from_slice(&self.digest);
        out
    }
    fn decode(bytes: &[u8], session: ModeledEpoch, ordinal: usize) -> Result<Self, Error> {
        if bytes.len() != REQUEST_BYTES {
            return Err(Error::Shape);
        }
        let digest = bytes[144..].try_into().unwrap();
        let expected = session.request(ordinal, digest)?;
        if bytes != expected.encode() {
            return Err(Error::Metadata);
        }
        Ok(expected)
    }
    fn fresh(self, now: u64) -> Result<(), Error> {
        if now < self.stamp.capture_completed_ns {
            return Err(Error::Clock);
        }
        if now >= self.deadline {
            return Err(Error::Deadline);
        }
        Ok(())
    }
}
pub(crate) fn digest(samples: &[i16]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for sample in samples {
        hash.update(sample.to_le_bytes());
    }
    hash.finalize().into()
}
/// Correlated result of modeled data only. Does not grant output eligibility.
#[derive(Debug, PartialEq, Eq)]
pub struct ModeledDecision(pub ModelDecision);
pub trait Model {
    fn decide(
        &mut self,
        now: u64,
        stamp: FeedbackStamp,
        samples: &[i16],
    ) -> Result<ModelDecision, Error>;
}

#[cfg(feature = "feedback-native")]
pub mod native {
    use super::*;
    use dross_abi::{rights, vm};
    use dross_rt::{owned, sys};
    pub const RO_RIGHTS: u32 = rights::READ | rights::MAP | rights::TRANSFER;
    pub fn memory_info(words: [u64; 6]) -> bool {
        words[0] == 1
            && words[1] == RO_RIGHTS as u64
            && words[2] == MODEL_BYTES as u64
            && words[3] == 4
    }
    /// Fresh ordinary RAM with no writable aliases surviving this function.
    /// The caller's input is copied; neither DMA nor a received handle is used.
    pub fn freeze(samples: &[i16]) -> Result<owned::Memory, Error> {
        if samples.len() != guard::SAMPLES {
            return Err(Error::Shape);
        }
        let memory = owned::Memory::create(MODEL_BYTES as u64, vm::READ | vm::WRITE)
            .map_err(|_| Error::Ipc)?;
        let map = memory
            .map(0, MODEL_BYTES as u64, vm::READ | vm::WRITE)
            .map_err(|_| Error::Ipc)?;
        for (i, sample) in samples.iter().enumerate() {
            for (j, byte) in sample.to_le_bytes().into_iter().enumerate() {
                unsafe {
                    map.as_mut_ptr()
                        .unwrap()
                        .add(i * 2 + j)
                        .write_volatile(byte);
                }
            }
        }
        map.unmap().map_err(|_| Error::Ipc)?;
        let ro = memory.try_duplicate(RO_RIGHTS).map_err(|_| Error::Ipc)?;
        drop(memory);
        Ok(ro)
    }
    pub fn snapshot(handle: owned::OwnedHandle) -> Result<alloc::vec::Vec<i16>, Error> {
        let mut info = [0u64; 6];
        sys::raw(
            dross_abi::sys::OBJECT_INFO,
            [
                handle.as_handle().as_raw().0 as u64,
                info.as_mut_ptr() as u64,
                0,
                0,
                0,
                0,
            ],
        )
        .map_err(|_| Error::Capability)?;
        if !memory_info(info) {
            return Err(Error::Capability);
        }
        let memory = handle.try_into_memory().map_err(|_| Error::Capability)?;
        let map = memory
            .map(0, MODEL_BYTES as u64, vm::READ)
            .map_err(|_| Error::Capability)?;
        let mut samples = alloc::vec![0;guard::SAMPLES];
        // Never form a Rust reference to peer-accessible memory. Digest checking
        // binds the private snapshot to the owner's immutable copied block.
        for (i, sample) in samples.iter_mut().enumerate() {
            *sample = unsafe {
                i16::from_le_bytes([
                    map.as_ptr().add(i * 2).read_volatile(),
                    map.as_ptr().add(i * 2 + 1).read_volatile(),
                ])
            };
        }
        map.unmap().map_err(|_| Error::Ipc)?;
        Ok(samples)
    }
}

/// First message on the private owner->model channel: the hardware epoch, the
/// sample-clock origin (capture k covers frames 4096k.. from it) and the
/// owner's actual codec bounds. 48 bytes, no handles.
pub const SETUP_MAGIC: [u8; 8] = *b"J413SPK1";
pub const SETUP_BYTES: usize = 8 + 8 + 8 + 4 * 4 + 4 * 4;
pub fn encode_setup(epoch: u64, origin_ns: u64, config: OwnerConfig) -> [u8; SETUP_BYTES] {
    let mut b = [0; SETUP_BYTES];
    b[..8].copy_from_slice(&SETUP_MAGIC);
    b[8..16].copy_from_slice(&epoch.to_le_bytes());
    b[16..24].copy_from_slice(&origin_ns.to_le_bytes());
    for i in 0..4 {
        b[24 + 4 * i..28 + 4 * i].copy_from_slice(&config.amp_gain_mb()[i].to_le_bytes());
        b[40 + 4 * i..44 + 4 * i].copy_from_slice(&config.minimum_mb()[i].to_le_bytes());
    }
    b
}
pub fn decode_setup(b: &[u8], handles: usize) -> Result<(u64, u64, OwnerConfig), Error> {
    if b.len() != SETUP_BYTES || handles != 0 || b[..8] != SETUP_MAGIC {
        return Err(Error::Metadata);
    }
    let w = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let g = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let gains = core::array::from_fn(|i| g(24 + 4 * i));
    let minimum = core::array::from_fn(|i| g(40 + 4 * i));
    let config = OwnerConfig::j413_48k(gains, minimum).map_err(|_| Error::Metadata)?;
    let epoch = ModeledEpoch::new(w(8), w(16), config)?;
    let _ = epoch;
    Ok((w(8), w(16), config))
}
