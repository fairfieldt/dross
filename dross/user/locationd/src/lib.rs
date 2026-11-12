//! The location service's wire contract.
//!
//! One modem, many listeners. The daemon owns the modem - a QMI LOC session on a
//! QRTR port is a single, stateful, restartable thing and two apps cannot each
//! hold one - and everything else talks to the daemon over this protocol.
//!
//! The states between the positions are the reason this is a protocol and not a
//! file. A first fix in this place took nine minutes unaided and forty seconds
//! assisted; an app that is shown nothing for nine minutes has to decide for
//! itself whether to say "searching", "no time" or "no service", and it can only
//! do that honestly if the difference is in the wire rather than guessed from an
//! absence of bytes. `Status` is a message, not a timeout.
//!
//! Coordinates travel here and nowhere they are remembered. This crate's tests
//! use positions that are obviously not anyone's house, and a daemon that logged
//! the coordinates it carried would produce logs that cannot be attached to a
//! task, a bug report, or a transcription.
#![no_std]

extern crate alloc;

pub mod protocol;
pub mod service;

pub use protocol::{Decode, Encode, Error, Message, Position, State, MAX_MESSAGE};
pub use service::{Service, Step, Source};
