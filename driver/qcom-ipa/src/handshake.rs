//! The IPA owner's readiness channel to the modem service.
//!
//! The modem service owns the IPA QMI handshake (INIT_DRIVER and the
//! microcontroller's answer). It cannot start that handshake until the IPA's
//! local memory exists and its shared-memory base is known, and the data path
//! must not carry packets until the modem says the microcontroller is up. This
//! module is the owner's half of that two-message protocol, decided with the
//! modem service:
//!
//! - The IPA owner, after all local setup, sends `IPA1` and the shared memory
//!   base as a little-endian 32-bit byte offset, exactly the value Linux takes
//!   from the SHARED_MEM_SIZE register and scales by eight (`ipa_mem.c`
//!   L330-334). Eight bytes in total.
//! - The modem service answers `UP01`, with no payload, once the modem and the
//!   IPA microcontroller have completed the handshake.
//!
//! Neither side may assume the other is up: the channel is re-established on
//! either side's restart, and a repeated `IPA1` is a fresh attempt. Any other
//! message, or any wrong length, is a protocol error and stops the data path.

use crate::{Error, Result};

/// Both messages are exactly this long.
pub const MESSAGE_LEN: usize = 8;

/// How long the owner waits for `UP01`: Linux waits 60 s for its INIT_DRIVER
/// transaction (`ipa_qmi.c` L77), and the modem service asked for 65 s here.
pub const UP01_TIMEOUT_MS: u32 = 65_000;

/// The messages this side can receive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Message {
    /// The modem service's answer; carries no payload.
    Up01,
}

/// Encode the owner's ready message: `IPA1` and the shared-memory base byte
/// offset, little endian.
pub fn ipa1(mem_offset: u32) -> [u8; MESSAGE_LEN] {
    let mut b = [0u8; MESSAGE_LEN];
    b[..4].copy_from_slice(b"IPA1");
    b[4..].copy_from_slice(&mem_offset.to_le_bytes());
    b
}

/// Encode the modem service's answer, for tests and for a fake modem service.
pub fn up01() -> [u8; MESSAGE_LEN] {
    *b"UP01\0\0\0\0"
}

/// Decode a message from the modem service.
pub fn decode(bytes: &[u8]) -> Result<Message> {
    if bytes.len() != MESSAGE_LEN {
        return Err(Error::Length);
    }
    if bytes == b"UP01\0\0\0\0" {
        return Ok(Message::Up01);
    }
    Err(Error::Malformed)
}

/// Where the handshake is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Nothing sent yet.
    Idle,
    /// `IPA1` went out at this monotonic millisecond count.
    Waiting { since_ms: u64 },
    /// `UP01` arrived; the data path may start.
    Up,
}

/// The owner's side of the handshake, with the bounded wait.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handshake {
    state: State,
}

impl Default for Handshake {
    fn default() -> Self {
        Self::new()
    }
}

impl Handshake {
    pub const fn new() -> Self {
        Self { state: State::Idle }
    }

    pub const fn state(&self) -> State {
        self.state
    }

    /// The message to send now, with the shared-memory base. Fails if this
    /// side already sent it (it must not repeat itself), or once `UP01` came.
    pub fn announce(&mut self, now_ms: u64, mem_offset: u32) -> Result<[u8; MESSAGE_LEN]> {
        if self.state != State::Idle {
            return Err(Error::State);
        }
        if mem_offset % 8 != 0 {
            return Err(Error::Range);
        }
        self.state = State::Waiting { since_ms: now_ms };
        Ok(ipa1(mem_offset))
    }

    /// Take a message from the modem service. `Ok(true)` means the data path
    /// may start; an early or duplicate `UP01` is refused, and so is any other
    /// message.
    pub fn received(&mut self, message: Result<Message>) -> Result<bool> {
        match (self.state, message?) {
            (State::Waiting { .. }, Message::Up01) => {
                self.state = State::Up;
                Ok(true)
            }
            _ => Err(Error::State),
        }
    }

    /// Whether the wait has run out at `now_ms`.
    pub fn timed_out(&self, now_ms: u64) -> bool {
        match self.state {
            State::Waiting { since_ms } => now_ms.saturating_sub(since_ms) >= UP01_TIMEOUT_MS as u64,
            _ => false,
        }
    }

    /// Forget the handshake (after a failure, before a fresh attempt).
    pub fn reset(&mut self) {
        self.state = State::Idle;
    }
}
