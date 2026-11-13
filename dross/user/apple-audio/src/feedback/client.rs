// SPDX-License-Identifier: GPL-2.0-only
use super::*;
use crate::periods::{Batch, Fifo, Layout};
use alloc::vec::Vec;

/// Owns the custody ring. Releases a span once its block is copied, so the
/// owner may republish it; it has no DMA or unmap authority itself.
/// At most one model block is queued; chunks may be any positive whole-frame
/// size up to the remaining aggregation capacity. Chunk boundaries are not DMA
/// period claims. Every failure retains the ledger and closes this epoch.
pub struct Client {
    session: ModeledEpoch,
    batch: Batch,
    samples: Vec<i16>,
    next: usize,
    pending: Option<Request>,
    sent: bool,
    failed: bool,
    last_now: u64,
}
impl Client {
    pub fn modeled(session: ModeledEpoch, layout: Layout) -> Result<Self, Error> {
        Ok(Self {
            session,
            batch: Batch::new(session.epoch, layout).map_err(|_| Error::Custody)?,
            samples: Vec::with_capacity(guard::SAMPLES),
            next: 0,
            pending: None,
            sent: false,
            failed: false,
            last_now: session.origin_ns,
        })
    }
    pub fn custody(&self) -> &Batch {
        &self.batch
    }
    pub fn disconnect(&mut self) {
        self.failed = true;
        self.batch.abandon(crate::periods::Error::Io);
    }
    fn latch<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        if result.is_err() {
            self.disconnect();
        }
        result
    }
    fn entry(&mut self, now: u64) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Closed);
        }
        if now < self.last_now {
            return self.latch(Err(Error::Clock));
        }
        self.last_now = now;
        if self.pending.is_some_and(|r| now >= r.deadline) {
            return self.latch(Err(Error::Deadline));
        }
        Ok(())
    }
    pub fn check_deadline(&mut self, now: u64) -> Result<(), Error> {
        self.entry(now)
    }
    pub fn publish_one(&mut self, io: &mut impl Fifo, now: u64) -> Result<usize, Error> {
        self.entry(now)?;
        let result = self.batch.publish_one(io).map_err(|_| Error::Custody);
        self.latch(result)
    }
    pub fn chunk(&mut self, first_frame: u64, samples: &[i16], now: u64) -> Result<(), Error> {
        self.entry(now)?;
        let expected = self.next as u64 * guard::FRAMES as u64
            + (self.samples.len() / guard::CHANNELS as usize) as u64;
        let result = if self.pending.is_some() {
            Err(Error::Busy)
        } else if first_frame != expected {
            Err(Error::Sequence)
        } else if samples.is_empty()
            || samples.len() % guard::CHANNELS as usize != 0
            || samples.len() > guard::SAMPLES - self.samples.len()
        {
            Err(Error::Shape)
        } else {
            self.samples.extend_from_slice(samples);
            Ok(())
        };
        self.latch(result)
    }
    pub fn prepare(&mut self, io: &mut impl Fifo, now: u64) -> Result<Request, Error> {
        self.entry(now)?;
        let result = (|| {
            if self.pending.is_some() {
                return Err(Error::Busy);
            }
            if self.samples.len() != guard::SAMPLES {
                return Err(Error::Shape);
            }
            let receipt = self
                .batch
                .read_one(io)
                .map_err(|_| Error::Custody)?
                .ok_or(Error::Custody)?;
            if receipt.epoch != self.session.epoch || receipt.ordinal != self.next {
                return Err(Error::Custody);
            }
            // The samples were copied by chunk(): the span may be recycled.
            self.batch.release(receipt.ordinal).map_err(|_| Error::Custody)?;
            // Raw reports establish only custody, never valid I/V or timing.
            let request = self.session.request(self.next, digest(&self.samples))?;
            request.fresh(now)?;
            self.pending = Some(request);
            Ok(request)
        })();
        self.latch(result)
    }
    pub fn samples(&self) -> &[i16] {
        &self.samples
    }
    pub fn accept(
        &mut self,
        bytes: &[u8],
        handles: usize,
        now: u64,
    ) -> Result<ModeledDecision, Error> {
        self.entry(now)?;
        let result = (|| {
            let request = self.pending.ok_or(Error::Sequence)?;
            if handles != 0 {
                return Err(Error::Capability);
            }
            if bytes.len() != REPLY_BYTES || bytes[..REQUEST_BYTES] != request.encode() {
                return Err(Error::Metadata);
            }
            let gains = core::array::from_fn(|i| {
                i32::from_le_bytes(
                    bytes[REQUEST_BYTES + i * 4..REQUEST_BYTES + i * 4 + 4]
                        .try_into()
                        .unwrap(),
                )
            });
            if gains
                .iter()
                .zip(self.session.config.minimum_mb())
                .any(|(&g, min)| g > 0 || g < min)
            {
                return Err(Error::Model);
            }
            self.pending = None;
            self.sent = false;
            self.next += 1;
            self.samples.clear();
            Ok(ModeledDecision(ModelDecision {
                stamp: request.stamp,
                attenuation_mb: gains,
            }))
        })();
        self.latch(result)
    }
    #[cfg(feature = "feedback-native")]
    pub fn send(
        &mut self,
        channel: &dross_rt::owned::Channel,
        request: Request,
    ) -> Result<(), Error> {
        let result = (|| {
            self.entry(dross_rt::sys::clock())?;
            if self.pending != Some(request) {
                return Err(Error::Sequence);
            }
            if self.sent {
                return Err(Error::Busy);
            }
            self.sent = true;
            let memory = native::freeze(&self.samples)?;
            let mut message = dross_rt::owned::Message::try_from_bytes(&request.encode())
                .map_err(|_| Error::Ipc)?;
            message
                .try_push_handle(memory.into_untyped())
                .map_err(|_| Error::Ipc)?;
            channel.try_send(message).map_err(|e| {
                if e.error == dross_rt::Error::ShouldWait {
                    Error::Busy
                } else {
                    Error::Ipc
                }
            })?;
            self.entry(dross_rt::sys::clock())
        })();
        self.latch(result)
    }
    #[cfg(feature = "feedback-native")]
    pub fn receive(
        &mut self,
        channel: &dross_rt::owned::Channel,
    ) -> Result<ModeledDecision, Error> {
        let result = (|| {
            self.entry(dross_rt::sys::clock())?;
            let request = self.pending.ok_or(Error::Sequence)?;
            if !self.sent {
                return Err(Error::Sequence);
            }
            let message = channel
                .receive(dross_rt::deadline::Deadline::at_monotonic_ns(
                    request.deadline,
                ))
                .map_err(|e| {
                    if e == dross_rt::Error::TimedOut {
                        Error::Deadline
                    } else {
                        Error::Ipc
                    }
                })?;
            self.accept(
                message.bytes(),
                message.handle_count(),
                dross_rt::sys::clock(),
            )
        })();
        self.latch(result)
    }
}
