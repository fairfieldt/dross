//! The phone's side of a Bluetooth headset's microphone: Hands-Free Profile's Audio Gateway, the
//! board's route from the headset's eSCO link to a block of PCM, and the bounded handoff to the
//! voice path.
//!
//! Written from the Hands-Free Profile 1.8 (section references "HFP §…"), 3GPP TS 27.007 for the AT
//! syntax, the Bluetooth Core Specification (Vol 4 Part E) for the HCI link, and the phone's own
//! stock configuration for the route. It carries no I/O: [`ag::Ag`] is driven by the caller with the
//! bytes, events and time it has, and answers with what it wants sent or done.
//!
//! What is here:
//!
//! - [`at`]: the AT line layer — bounded line splitting, command parsing, the gateway's replies.
//! - [`features`]: HFP's two feature maps (they are not the same map), codec identifiers, codecs.
//! - [`ag`]: the Audio Gateway's service-level connection, codec negotiation and audio fencing.
//! - [`route`]: where this phone's headset audio goes: the second SLIMbus and AFE port, with the
//!   source of each fact.
//! - [`pcm`]: the bounded sample handoff, and the one rate change the route can need.
//! - [`input`]: the voice path's choice between the phone's microphone and the headset's.
//!
//! What is not here, and what a real headset still needs before any of it can hear a word: a BR/EDR
//! link to the headset (paging, L2CAP for BR/EDR, an SDP server answering for the Audio Gateway
//! service, an RFCOMM server), and the audio DSP's SLIMbus capture path. The tree has none of
//! those; see `dross/phone/plans/bluetooth-headset-mic.md`.
#![no_std]

extern crate alloc;

pub mod ag;
pub mod at;
pub mod features;
pub mod headset;
pub mod input;
pub mod pcm;
pub mod route;

/// A malformed command or event, a value out of range, or a call out of order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// A line, packet or event does not match its layout.
    Malformed,
    /// A parameter is outside the range the specification allows.
    InvalidParameter,
    /// The call does not fit the state (the connection is down, no link is up).
    InvalidState,
}

pub type Result<T> = core::result::Result<T, Error>;

/// The link's errors are this crate's: the ones that mean something to a caller keep their name,
/// and a packet that did not match its layout is malformed.
impl From<bt_host::Error> for Error {
    fn from(e: bt_host::Error) -> Self {
        match e {
            bt_host::Error::InvalidParameter => Error::InvalidParameter,
            bt_host::Error::InvalidState | bt_host::Error::NotConnected | bt_host::Error::Busy => Error::InvalidState,
            bt_host::Error::Malformed => Error::Malformed,
        }
    }
}

pub use ag::{Ag, Asked, Audio, Config, Fault, Out, Release, State};
pub use headset::{Backend, Headset};
pub use features::{Codec, Codecs};
pub use input::{Refusal as InputRefusal, Selection, Selector, Source};

pub use ag::Refusal;
