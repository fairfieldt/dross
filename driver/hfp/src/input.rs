//! Which microphone the voice path is reading: the phone's own, or a paired headset's.
//!
//! The headset is an additional input, never a replacement. Selecting it is a request with
//! conditions, and every condition fails closed:
//!
//! - One capture at a time. A second [`Selector::select`] while one is held is refused, whether it
//!   names the same input or the other.
//! - The headset can be selected only while [`Ag::audio`] is live, and the selection carries the
//!   codec and rate that link agreed. A selection made before the link is up does not exist, and a
//!   request that would have to wait for it is refused rather than queued.
//! - When the link ends, the selection ends with it, and [`Selector::follow`] reports the selection
//!   that was ended. Nothing quietly becomes the handset microphone: a recognizer fed from a
//!   selection that has gone hears nothing, and the caller must open a new capture to hear again.
//!
//! The capture lease itself (one client, an indicator while it is held) belongs to the audio input
//! service the microphones plan describes; this selector is the headset's half of that decision and
//! assumes the caller holds the lease.

use crate::ag::{Ag, Out};
use crate::features::Codec;

/// The microphone an input is coming from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// The phone's own microphone (built-in, or the 3.5 mm jack's), through the audio DSP.
    Handset,
    /// A paired hands-free unit's microphone, through its eSCO link.
    Headset,
}

/// A held selection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selection {
    pub source: Source,
    /// The headset's codec, when the source is a headset: it says which band the audio is in.
    pub codec: Option<Codec>,
    /// The rate the selected input delivers.
    pub rate: u32,
}

/// Why a selection was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// Another selection is held. Release it first: two captures at once is what the microphone
    /// rules forbid.
    Busy,
    /// The headset's audio link is not up, so there is nothing to select.
    HeadsetNotLive,
}

/// The held selection, if any.
#[derive(Default)]
pub struct Selector {
    current: Option<Selection>,
}

impl Selector {
    pub const fn new() -> Self {
        Selector { current: None }
    }

    pub fn selected(&self) -> Option<Selection> {
        self.current
    }

    /// Selects an input. The handset is always there; the headset only while its link is live.
    pub fn select(&mut self, source: Source, ag: &Ag, handset_rate: u32) -> Result<Selection, Refusal> {
        if self.current.is_some() {
            return Err(Refusal::Busy);
        }
        let selection = match source {
            Source::Handset => Selection { source, codec: None, rate: handset_rate },
            Source::Headset => {
                let Some(audio) = ag.audio() else { return Err(Refusal::HeadsetNotLive) };
                Selection { source, codec: Some(audio.codec), rate: audio.rate }
            }
        };
        self.current = Some(selection);
        Ok(selection)
    }

    /// Gives the input up (end of capture, teardown, error).
    pub fn release(&mut self) {
        self.current = None;
    }

    /// Follows what the gateway reports. If a headset selection's link ends, the selection ends here
    /// too and is returned, so the caller can stop the capture instead of reading a dead source.
    pub fn follow(&mut self, out: &Out) -> Option<Selection> {
        let ends = matches!(out, Out::AudioDown(_) | Out::Refused(_) | Out::Fault(_));
        match self.current {
            Some(selection) if selection.source == Source::Headset && ends => {
                self.current = None;
                Some(selection)
            }
            _ => None,
        }
    }
}
