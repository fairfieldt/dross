// SPDX-License-Identifier: GPL-2.0-only
use super::*;
/// Private per-epoch endpoint; the supervisor supplies the same modeled session
/// out of band. No peer-provided identity can select/restart a protection epoch.
pub struct Service<M> {
    session: ModeledEpoch,
    model: M,
    next: usize,
    failed: bool,
    last_now: u64,
}
impl<M: Model> Service<M> {
    pub fn modeled(session: ModeledEpoch, model: M) -> Self {
        Self {
            session,
            model,
            next: 0,
            failed: false,
            last_now: session.origin_ns,
        }
    }
    pub fn disconnect(&mut self) {
        self.failed = true;
    }
    /// `now` is sampled before AND after model work. Panic leaves the latch set.
    pub fn process(
        &mut self,
        bytes: &[u8],
        handles: usize,
        samples: &[i16],
        mut now: impl FnMut() -> u64,
    ) -> Result<[u8; REPLY_BYTES], Error> {
        if self.failed {
            return Err(Error::Closed);
        }
        self.failed = true;
        if handles != 1 {
            return Err(Error::Capability);
        }
        let request = Request::decode(bytes, self.session, self.next)?;
        let start = now();
        if start < self.last_now {
            return Err(Error::Clock);
        }
        request.fresh(start)?;
        if samples.len() != guard::SAMPLES {
            return Err(Error::Shape);
        }
        if digest(samples) != request.digest {
            return Err(Error::Mutation);
        }
        let decision = self.model.decide(start, request.stamp, samples)?;
        let end = now();
        if end < start {
            return Err(Error::Clock);
        }
        request.fresh(end)?;
        if decision.stamp != request.stamp
            || decision
                .attenuation_mb
                .iter()
                .zip(self.session.config.minimum_mb())
                .any(|(&g, min)| g > 0 || g < min)
        {
            return Err(Error::Model);
        }
        let mut reply = [0; REPLY_BYTES];
        reply[..REQUEST_BYTES].copy_from_slice(bytes);
        for (chunk, gain) in reply[REQUEST_BYTES..]
            .chunks_exact_mut(4)
            .zip(decision.attenuation_mb)
        {
            chunk.copy_from_slice(&gain.to_le_bytes());
        }
        self.next += 1;
        self.last_now = end;
        self.failed = false;
        Ok(reply)
    }
    /// When the next request must have been answered.
    pub fn deadline(&self) -> Result<u64, Error> {
        Ok(self.session.request(self.next, [0; 32])?.deadline)
    }
    #[cfg(feature = "feedback-native")]
    pub fn serve_one(&mut self, channel: &dross_rt::owned::Channel) -> Result<(), Error> {
        if self.failed {
            self.disconnect();
            return Err(Error::Closed);
        }
        let message = self.deadline().and_then(|deadline| {
            channel
                .receive(dross_rt::deadline::Deadline::at_monotonic_ns(deadline))
                .map_err(|_| Error::Ipc)
        });
        match message {
            Ok(message) => self.serve_message(channel, message),
            Err(e) => {
                self.disconnect();
                Err(e)
            }
        }
    }
    /// Answer one request already received on `channel`.
    #[cfg(feature = "feedback-native")]
    pub fn serve_message(
        &mut self,
        channel: &dross_rt::owned::Channel,
        mut message: dross_rt::owned::Message,
    ) -> Result<(), Error> {
        let result = (|| {
            if self.failed {
                return Err(Error::Closed);
            }
            let expected = self.session.request(self.next, [0; 32])?;
            if message.handle_count() != 1 {
                return Err(Error::Capability);
            }
            // Validate the small envelope before mapping any peer memory.
            Request::decode(message.bytes(), self.session, self.next)?;
            let samples = native::snapshot(message.take_handle(0).ok_or(Error::Capability)?)?;
            let reply = self.process(message.bytes(), 1, &samples, dross_rt::sys::clock)?;
            channel
                .try_send(dross_rt::owned::Message::try_from_bytes(&reply).map_err(|_| Error::Ipc)?)
                .map_err(|_| Error::Ipc)?;
            if dross_rt::sys::clock() >= expected.deadline {
                return Err(Error::Deadline);
            }
            Ok(())
        })();
        if result.is_err() {
            self.disconnect();
        }
        result
    }
}
