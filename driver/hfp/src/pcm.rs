//! The handoff from the capture stream to the voice path: a bounded ring of 16-bit mono samples and
//! the one rate change the route can need.
//!
//! The rule this ring exists for is that a sample is never dropped silently. A capture that falls
//! behind and a reader that does not keep up are both failures the caller must see: [`Ring::push`]
//! either takes the whole block or refuses it, and the caller ends the capture. There is no
//! "overwrite the oldest" mode, because overwriting is how a recognizer hears a sentence with a hole
//! in it and reports the wrong thing.

use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Result};

/// The ring held too little room for the block offered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Full;

/// A fixed-capacity ring of mono samples, oldest first.
pub struct Ring {
    samples: Vec<i16>,
    /// Index of the oldest sample.
    head: usize,
    len: usize,
}

impl Ring {
    /// A ring for `capacity` samples. At 16 kHz, 4000 samples are a quarter second: several times
    /// the largest block a capture stream delivers, and small enough to stay in cache.
    pub fn with_capacity(capacity: usize) -> Self {
        Ring { samples: vec![0; capacity], head: 0, len: 0 }
    }

    pub fn capacity(&self) -> usize {
        self.samples.len()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn room(&self) -> usize {
        self.samples.len() - self.len
    }

    /// Appends a whole block, or nothing.
    pub fn push(&mut self, block: &[i16]) -> core::result::Result<(), Full> {
        if block.len() > self.room() {
            return Err(Full);
        }
        let capacity = self.samples.len();
        let mut at = (self.head + self.len) % capacity;
        for &sample in block {
            self.samples[at] = sample;
            at = (at + 1) % capacity;
        }
        self.len += block.len();
        Ok(())
    }

    /// Copies out up to `out.len()` samples and returns how many were written.
    pub fn pop(&mut self, out: &mut [i16]) -> usize {
        let n = out.len().min(self.len);
        let capacity = self.samples.len();
        for item in out.iter_mut().take(n) {
            *item = self.samples[self.head];
            self.head = (self.head + 1) % capacity;
        }
        self.len -= n;
        n
    }

    /// Drops everything, zeroing it first: a capture's samples do not outlive the capture.
    pub fn clear(&mut self) {
        for sample in &mut self.samples {
            *sample = 0;
        }
        self.head = 0;
        self.len = 0;
    }
}

/// Doubles 8 kHz samples to 16 kHz by linear interpolation: each input sample becomes two output
/// samples, the second the midpoint of this sample and the next (the last, a repeat).
///
/// This is what the route needs only if the ADSP hands back 8 kHz for a narrowband CVSD link
/// ([`crate::route::Capture::needs_rate_conversion`]); when the ADSP converts, nothing here runs.
/// It is a plain interpolation, not a resampler: no filtering, no group delay, and it adds no
/// content above the 4 kHz the narrowband link carries.
pub fn double_rate(input: &[i16], out: &mut Vec<i16>) -> Result<()> {
    if out.capacity() < 2 * input.len() {
        return Err(Error::InvalidParameter);
    }
    out.clear();
    for (i, &sample) in input.iter().enumerate() {
        out.push(sample);
        let next = input.get(i + 1).copied().unwrap_or(sample);
        out.push(((sample as i32 + next as i32) / 2) as i16);
    }
    Ok(())
}
