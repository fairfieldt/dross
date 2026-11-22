//! Owner-side wake-word policy. No device I/O and no raw model, PCM or DSP channel.
//! The trusted dispatcher (not a client-supplied field) assigns each endpoint its role.
//! A single policy owner outlives provider replacements; if the policy owner itself
//! dies, its channels must close and the platform must cut off the old hardware.
use dross_abi::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Control,
    Events,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Off,
    Announced { deadline: u64 },
    Listening,
    Stopping,
}

/// Fixed metadata packet: version, approved phrase ID, generation, sequence, and
/// receipt time from Oscar's monotonic clock. Sequence gaps mean coalesced events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub generation: u64,
    pub sequence: u64,
    pub monotonic_ns: u64,
}
impl Event {
    pub const BYTES: usize = 32;
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(&1u32.to_le_bytes());
        b[4..8].copy_from_slice(&1u32.to_le_bytes()); // only the policy-approved phrase
        b[8..16].copy_from_slice(&self.generation.to_le_bytes());
        b[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        b[24..].copy_from_slice(&self.monotonic_ns.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Option<Self> {
        if b.len() != Self::BYTES || handles != 0 || b[..8] != [1, 0, 0, 0, 1, 0, 0, 0] {
            return None;
        }
        let word = |i| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let e = Self {
            generation: word(8),
            sequence: word(16),
            monotonic_ns: word(24),
        };
        (e.generation != 0 && e.sequence != 0).then_some(e)
    }
}

/// One opt-in listener, one approved phrase and one pending event (latest wins).
/// No arm state, grant or queued event is inherited by a replacement provider.
pub struct Policy {
    state: State,
    generation: u64,
    sequence: u64,
    pending: Option<Event>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            state: State::Off,
            generation: 0,
            sequence: 0,
            pending: None,
        }
    }
}
impl Policy {
    /// Call only for a currently authorized control endpoint. The caller must publish
    /// the listening indicator before starting the backend, not after its start reply.
    pub fn arm(&mut self, role: Role, now: u64, deadline: u64) -> Result<u64, Error> {
        if role != Role::Control {
            return Err(Error::AccessDenied);
        }
        if deadline <= now {
            return Err(Error::TimedOut);
        }
        if deadline - now > 2_000_000_000 {
            return Err(Error::OutOfRange);
        }
        if self.state != State::Off {
            return Err(Error::Busy);
        }
        self.generation = self.generation.checked_add(1).ok_or(Error::NoResources)?;
        self.sequence = 0;
        self.state = State::Announced { deadline };
        Ok(self.generation)
    }
    pub fn listening_indicator(&self) -> bool {
        self.state != State::Off
    }
    /// Only the hardware owner, after indicator publication and a verified start reply.
    pub fn started(&mut self, generation: u64, now: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        let State::Announced { deadline } = self.state else {
            return false;
        };
        if now >= deadline {
            self.revoke();
            return false;
        }
        self.state = State::Listening;
        true
    }
    /// Only after a validated keyword callback. A codec activity IRQ is not a keyword.
    pub fn keyword(&mut self, generation: u64, now: u64) -> bool {
        if self.state != State::Listening || generation != self.generation {
            return false;
        }
        let Some(seq) = self.sequence.checked_add(1) else {
            self.revoke();
            return false;
        };
        self.sequence = seq;
        self.pending = Some(Event {
            generation,
            sequence: seq,
            monotonic_ns: now,
        });
        true
    }
    pub fn take(&mut self, role: Role, generation: u64) -> Result<Option<Event>, Error> {
        if role != Role::Events || generation != self.generation || self.state != State::Listening {
            return Err(Error::AccessDenied);
        }
        Ok(self.pending.take())
    }
    /// Trusted path for opt-out, closing either endpoint, failed start, owner loss or
    /// suspend entry without a qualified wake route. Never wait for the event reader.
    pub fn revoke(&mut self) {
        self.pending = None;
        if self.state != State::Off {
            self.state = State::Stopping
        }
    }
    /// Verified stop or platform cutoff. Not a timeout, and not merely a closed endpoint.
    pub fn stopped(&mut self, generation: u64) -> bool {
        if self.state != State::Stopping || generation != self.generation {
            return false;
        }
        self.state = State::Off;
        true
    }
}
