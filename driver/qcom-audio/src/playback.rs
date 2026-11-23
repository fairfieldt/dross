// SPDX-License-Identifier: GPL-2.0-only
//! Userspace lifecycle for a bounded, muted PCM playback on the LPASS edge.
use crate::{
    Error, Result,
    adsp_apr::{Fifo, Probe},
    tone::{self, Action, Tone},
};

pub struct Playback<F> {
    apr: Probe<F>,
    playback: Tone,
    core_ready: bool,
    deadline_us: u64,
}

impl<F> Playback<F> {
    pub fn new(fifo: F, now_us: u64, deadline_us: u64) -> Result<Self> {
        Self::with_sequence(fifo, now_us, deadline_us, Tone::muted(0x100)?)
    }

    /// Active amplifier actions for an adapter with an independent cutoff.
    pub fn with_amp(fifo: F, now_us: u64, deadline_us: u64) -> Result<Self> {
        Self::with_sequence(fifo, now_us, deadline_us, Tone::new(0x100)?)
    }

    fn with_sequence(fifo: F, now_us: u64, deadline_us: u64, playback: Tone) -> Result<Self> {
        let query_deadline = now_us.saturating_add(6_000_000).min(deadline_us);
        Ok(Self { apr: Probe::over_fifo(fifo, now_us, query_deadline)?, playback, core_ready: false, deadline_us })
    }

    pub fn fifo_mut(&mut self) -> &mut F {
        self.apr.fifo_mut()
    }

    pub fn writes_done(&self) -> u8 {
        self.playback.writes_done()
    }

    /// One nonblocking pass. Success means all write acknowledgements, rendered
    /// EOS and confirmed APR teardown. Hardware custody is separate.
    pub fn step<I>(&mut self, io: &mut I, now_us: u64) -> Result<bool>
    where
        F: Fifo<I>,
    {
        self.step_with_amp(io, now_us, |_| Err(Error::Unsupported))
    }

    /// Deliver amplifier actions after RUN and before APR teardown. The
    /// adapter retains responsibility for safe-off if the transport fails.
    pub fn step_with_amp<I>(
        &mut self,
        io: &mut I,
        now_us: u64,
        mut amplifier: impl FnMut(bool) -> Result<()>,
    ) -> Result<bool>
    where
        F: Fifo<I>,
    {
        if now_us >= self.deadline_us {
            return Err(Error::Timeout);
        }
        if !self.core_ready {
            if let Some(state) = self.apr.step(io, now_us)? {
                if state != 1 {
                    return Err(Error::Active);
                }
                self.apr.extend_deadline(self.deadline_us)?;
                self.core_ready = true;
            }
            return Ok(false);
        }
        if self.apr.can_send() || matches!(self.playback.stage(), tone::Stage::AmpOn | tone::Stage::AmpOff) {
            match self.playback.next(now_us)? {
                Some(Action::Send(packet)) => {
                    self.apr.send(io, packet.bytes(), now_us)?;
                    self.playback.sent(now_us)?;
                }
                Some(Action::AmpOn) => self.playback.amplifier(amplifier(true)),
                Some(Action::AmpOff) => self.playback.amplifier(amplifier(false)),
                None => {}
            }
        }
        for _ in 0..32 {
            let Some(reply) = self.apr.poll(io, now_us)? else { break };
            self.playback.reply(&reply, now_us)?;
        }
        self.playback.tick(now_us)?;
        if !self.playback.done() {
            return Ok(false);
        }
        if let Some(failure) = self.playback.failure().or(self.playback.cleanup_failures().1) {
            return Err(failure.error);
        }
        if !self.playback.rendered() || self.playback.writes_done() as usize != tone::PERIODS {
            return Err(Error::Malformed);
        }
        Ok(true)
    }
}
