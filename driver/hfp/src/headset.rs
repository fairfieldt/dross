//! One headset, end to end: the classic link, the Audio Gateway on its AT channel, and the capture
//! window that ties a live eSCO link to this phone's route.
//!
//! The pieces are separate because each is testable alone; this module is the order they run in,
//! and the rules that hold them together:
//!
//! 1. [`bt_host::classic::Link`] pages the one configured headset, proves its link key, answers its
//!    SDP lookup and carries its RFCOMM channel. Nothing else is admitted.
//! 2. [`crate::ag::Ag`] runs the service-level connection. A headset's `AT+BVRA` or `AT+BCC` is a
//!    request; audio starts only when the host asks ([`Headset::listen`]).
//! 3. When the codec is agreed the link asks the controller for the eSCO link, and the controller's
//!    answer must carry the air coding that was negotiated.
//! 4. Only then does the capture backend open the board's port and read stream
//!    ([`crate::route::plan`]). If it cannot, the eSCO link is released and nothing is claimed.
//! 5. The capture window is bounded. At its end — or on any end of the link, codec or backend — the
//!    stream and the port are closed and the eSCO link released, in that order, and the caller is
//!    told once.
//!
//! The backend is a trait because the ADSP side is not built yet: a boot's capture is
//! `microphones.md`'s work, narrowed to `SLIMBUS_7_TX`. This module is what that work plugs into,
//! and what the tests prove with a backend that records its calls.

use alloc::vec;
use alloc::vec::Vec;

use bt_host::{
    addr::Address,
    classic::{self, Config as LinkConfig, Failure, Link},
    hci, sco,
};

use crate::ag::{self, Ag, Asked, Out, Release};
use crate::features::Codec;
use crate::input::{Selection, Selector, Source};
use crate::pcm::Ring;
use crate::route::{self, Capture};
use crate::{Error, Result};

/// What the headset needs to know.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    pub link: LinkConfig,
    pub gateway: ag::Config,
    /// How long one capture may last, in milliseconds: the bound the microphones plan sets.
    pub capture_ms: u32,
    /// The sample buffer between the backend and the caller.
    pub ring_samples: usize,
    /// Whether this platform carries voice at all. A control-only run sets it false: the link may
    /// not ask the controller for a synchronous connection, and one offered anyway is refused.
    pub audio: bool,
    /// Whether the caller holds the independent cutoff and the visible-input lease the microphones
    /// plan requires. The window refuses to open a capture without it, whatever the backend would
    /// do: the requirement reaches the capture through this window, not around it.
    pub cutoff: bool,
}

impl Config {
    pub fn new(link: LinkConfig, gateway: ag::Config) -> Self {
        Config { link, gateway, capture_ms: gateway.audio_max_ms, ring_samples: 8_000, audio: true, cutoff: false }
    }

    pub fn validate(&self) -> Result<()> {
        if self.capture_ms == 0 || self.capture_ms > ag::MAX_TIMEOUT_MS || self.ring_samples < 320 {
            return Err(Error::InvalidParameter);
        }
        Ok(())
    }
}

/// The audio DSP side of a headset capture. Whatever owns the ADSP's `SLIMBUS_7_TX` port and its
/// read stream implements this; the tests here use a backend that records the calls.
pub trait Backend {
    /// Configures the port and opens the read stream for this plan. `false` means nothing was
    /// captured, and the eSCO link is released.
    fn open(&mut self, plan: Capture) -> bool;
    /// Fills up to `out.len()` samples of the stream. Returns how many were written; 0 means
    /// nothing has arrived yet.
    fn read(&mut self, out: &mut [i16]) -> usize;
    /// Stops the stream and the port. Returns whether the stop was acknowledged.
    fn close(&mut self) -> bool;
}

/// Where the headset is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// No link yet.
    Idle,
    /// A page, a key or the channels are in progress.
    Connecting,
    /// The AT channel is up: the headset may ask for audio, and the host may ask for the
    /// microphone.
    Ready,
    /// The capture window is open: the headset's microphone is live.
    Listening,
    /// The link is down.
    Down(Failure),
}

/// Why a capture window ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ended {
    /// The host stopped it.
    Stopped,
    /// The capture bound passed.
    Timeout,
    /// The headset asked for it to stop.
    HeadsetStopped,
    /// The link went away.
    LinkGone,
    /// The backend could not stop the stream, or fell behind: not a quiet end.
    BackendFailed,
    /// The gateway released the eSCO link.
    LinkReleased(Release),
}

/// What the caller is told.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// The link is authenticated.
    Ready,
    /// The peer needs the user's confirmation of this passkey. Nothing answers it until
    /// [`Headset::confirm`] is called.
    Confirm { passkey: u32 },
    /// The controller made a link key during pairing: store it, and it is what proves the link next
    /// time. It is handed out once and never printed.
    Bond { key: [u8; 16], key_type: u8 },
    /// The AT channel is open.
    ChannelOpen,
    /// The microphone is live: the codec, and the rate the samples arrive at.
    Listening { codec: Codec, rate: u32 },
    /// Samples from the headset's microphone, at 16 kHz mono.
    Frames(Vec<i16>),
    /// The capture window ended, and why.
    Ended(Ended),
    /// The backend could not open the capture: nothing is live and the link was released.
    CaptureRefused,
    /// The headset asked for audio. Only the host decides, by calling `listen`.
    HeadsetWantsAudio,
    /// The microphone was asked for and not given.
    Refused(ag::Refusal),
    /// The link is down.
    Down(Failure),
}

/// What the caller sends: one HCI packet, or something to know.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Packet(Vec<u8>),
    Event(Event),
}

/// The headset.
pub struct Headset<B: Backend> {
    link: Link,
    ag: Ag,
    selector: Selector,
    config: Config,
    backend: B,
    state: State,
    ring: Ring,
    capture: Option<Capture>,
    capture_deadline: Option<u64>,
    /// The time of the call being served, for the steps that report through it.
    now: u64,
    out: Vec<Action>,
}

impl<B: Backend> Headset<B> {
    pub fn new(config: Config, backend: B) -> Result<Self> {
        config.validate()?;
        let mut link = Link::new(config.link)?;
        link.allow_audio(config.audio);
        let ag = Ag::new(config.gateway)?;
        Ok(Headset {
            link,
            ag,
            selector: Selector::new(),
            config,
            backend,
            state: State::Idle,
            ring: Ring::with_capacity(config.ring_samples),
            capture: None,
            capture_deadline: None,
            now: 0,
            out: Vec::new(),
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn next_deadline(&self) -> Option<u64> {
        [self.link.next_deadline(), self.ag.next_deadline(), self.capture_deadline]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn take(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.out)
    }

    /// The live eSCO link's terms, when there is one.
    pub fn audio(&self) -> Option<ag::Audio> {
        self.ag.audio()
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selector.selected()
    }

    /// Whether the headset negotiated codecs at all: false means CVSD by HFP's own rule.
    pub fn codecs_negotiated(&self) -> bool {
        self.ag.codecs_negotiated()
    }

    /// What the headset said its features are (`AT+BRSF`), 0 before it says.
    pub fn hf_features(&self) -> u16 {
        self.ag.hf_features()
    }

    /// The codecs the headset offered (`AT+BAC`): empty when it negotiated none.
    pub fn offered_codecs(&self) -> crate::features::Codecs {
        self.ag.offered_codecs()
    }

    /// Starts the page to the configured headset.
    pub fn connect(&mut self, now_ms: u64) -> Result<()> {
        if self.state != State::Idle {
            return Err(Error::InvalidState);
        }
        self.now = now_ms;
        self.state = State::Connecting;
        self.link.start(now_ms)?;
        self.pump();
        Ok(())
    }

    /// One HCI event.
    pub fn hci(&mut self, event: &hci::Event<'_>, now_ms: u64) {
        self.now = now_ms;
        // The controller's answer for the eSCO link belongs to the gateway, not the ACL link.
        if let hci::Event::Other { code, params } = *event
            && code == sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE
        {
            if let Ok(complete) = sco::Complete::parse(params) {
                if self.ag.sco_pending() && self.config.audio && complete.status == 0 {
                    self.ag.sync_complete(now_ms, &complete);
                } else {
                    // No audio path, or one nobody asked for: the link is released and no voice
                    // setting, no port and no capture is touched. A headset's microphone is never
                    // opened by a synchronous link this platform did not ask for.
                    if complete.status == 0 {
                        self.link.disconnect(complete.handle, 0x13);
                    }
                    self.out.push(Action::Event(Event::Refused(ag::Refusal::AudioDisabled)));
                }
                self.pump();
            }
            return;
        }
        self.link.hci(event, now_ms);
        self.pump();
    }

    /// One ACL payload from the controller.
    pub fn acl(&mut self, handle: u16, boundary: hci::Boundary, data: &[u8], now_ms: u64) -> Result<()> {
        self.now = now_ms;
        self.link.acl(handle, boundary, data, now_ms)?;
        self.pump();
        Ok(())
    }

    /// Asks for the headset's microphone: the one way audio starts.
    pub fn listen(&mut self, now_ms: u64) -> Asked {
        if !self.config.audio {
            // No audio path on this platform: refused before anything reaches the controller.
            return Asked::Refused(ag::Refusal::AudioDisabled);
        }
        self.now = now_ms;
        let asked = self.ag.request_audio(now_ms);
        self.pump();
        asked
    }

    /// Ends the capture window at the host's request.
    pub fn stop(&mut self, now_ms: u64) {
        self.now = now_ms;
        self.end_capture(Ended::Stopped);
        self.pump();
    }

    /// The user's answer to a confirmation request: the only thing that answers one.
    pub fn confirm(&mut self, accept: bool) -> Result<()> {
        self.link.confirm(accept)?;
        self.pump();
        Ok(())
    }

    /// Whether the peer waits for the user's confirmation.
    pub fn awaiting_confirmation(&self) -> bool {
        self.link.awaiting_confirmation()
    }

    /// The link went away.
    pub fn peer_gone(&mut self, now_ms: u64) {
        self.now = now_ms;
        self.end_capture(Ended::LinkGone);
        self.ag.peer_gone();
        self.link.shutdown();
        self.pump();
        if !matches!(self.state, State::Down(_)) {
            self.state = State::Down(Failure::PeerGone);
            self.out.push(Action::Event(Event::Down(Failure::PeerGone)));
        }
    }

    /// Runs the deadlines and the capture window.
    pub fn tick(&mut self, now_ms: u64) {
        self.now = now_ms;
        self.link.tick(now_ms);
        self.pump();
        // The capture window closes before the gateway's own audio bound is asked: the port and
        // the stream go first, and releasing the eSCO link is what follows from that.
        if self.state == State::Listening && self.capture_deadline.is_some_and(|deadline| now_ms >= deadline) {
            self.end_capture(Ended::Timeout);
            self.link.flush();
            self.pump();
            return;
        }
        self.ag.tick(now_ms);
        self.pump();
        if self.state != State::Listening {
            return;
        }
        // Take what the backend has and hand it on. A ring that cannot take a block is a capture
        // that fell behind: it ends rather than losing samples.
        let mut block = vec![0i16; 320];
        loop {
            let n = self.backend.read(&mut block).min(block.len());
            if n == 0 {
                break;
            }
            if self.ring.push(&block[..n]).is_err() {
                self.end_capture(Ended::BackendFailed);
                self.pump();
                return;
            }
        }
        let mut frames = vec![0i16; self.ring.len()];
        let n = self.ring.pop(&mut frames);
        if n > 0 {
            frames.truncate(n);
            self.out.push(Action::Event(Event::Frames(frames)));
        }
    }

    /// Opens the capture window: the gateway asked for the link, the codec is agreed, and the caller
    /// holds the cutoff. Without the cutoff nothing opens, and the eSCO link is released.
    fn start_capture(&mut self, codec: Codec) {
        if !self.config.cutoff {
            self.ag.end_audio();
            self.out.push(Action::Event(Event::CaptureRefused));
            return;
        }
        let plan = route::plan(codec);
        if plan.validate().is_err() || !self.backend.open(plan) {
            // Nothing was captured: release the link and say so. Never "listening" with no audio.
            self.ag.end_audio();
            self.out.push(Action::Event(Event::CaptureRefused));
            return;
        }
        self.capture = Some(plan);
        self.capture_deadline = Some(self.now + self.config.capture_ms as u64);
        // The selection is the voice path's: this headset, at the plan's stream rate.
        if let Ok(selection) = self.selector.select(Source::Headset, &self.ag, plan.stream.rate) {
            self.state = State::Listening;
            self.out.push(Action::Event(Event::Listening { codec, rate: selection.rate }));
        } else {
            // A capture was already selected: two at once is what the microphone rules forbid.
            let _ = self.backend.close();
            self.ag.end_audio();
            self.out.push(Action::Event(Event::CaptureRefused));
        }
    }

    /// Closes the window: port and stream first, then the eSCO link, then the caller is told.
    fn end_capture(&mut self, why: Ended) {
        if self.state != State::Listening {
            return;
        }
        let stopped = self.backend.close();
        self.capture = None;
        self.ring.clear();
        self.capture_deadline = None;
        self.selector.release();
        self.state = State::Ready;
        // A stop that was not acknowledged is not a quiet end: the caller must not believe the
        // port is off.
        let ended = if stopped { why } else { Ended::BackendFailed };
        self.ag.end_audio();
        self.out.push(Action::Event(Event::Ended(ended)));
    }

    /// Runs the link and the gateway until neither has anything more to say. Bounded: a pair of
    /// steps that keep waking each other is a fault, not a loop to sit in.
    fn pump(&mut self) {
        for _ in 0..16 {
            self.drain_link();
            let outs = self.ag.take();
            if outs.is_empty() {
                break;
            }
            for out in outs {
                self.gateway_out(out);
            }
        }
        self.drain_link();
    }

    /// One thing the gateway wants.
    fn gateway_out(&mut self, out: Out) {
        match out {
            Out::Reply(bytes) => {
                let mut sent = 0;
                while sent < bytes.len() {
                    let n = self.link.send(&bytes[sent..]);
                    if n == 0 {
                        break;
                    }
                    sent += n;
                }
            }
            Out::SetupSco(params) => {
                if !self.link.setup_synchronous(params) {
                    // No ACL link to hang the eSCO link on: the gateway is told the link failed
                    // rather than left waiting for an answer.
                    self.ag.sco_failed(0x02);
                }
            }
            Out::ReleaseSco { handle } => self.link.disconnect(handle, 0x13),
            Out::AudioUp { codec, .. } => self.start_capture(codec),
            Out::AudioDown(reason) => {
                if self.state == State::Listening {
                    self.end_capture(Ended::LinkReleased(reason));
                }
            }
            Out::HeadsetWantsAudio => self.out.push(Action::Event(Event::HeadsetWantsAudio)),
            Out::Refused(refusal) => self.out.push(Action::Event(Event::Refused(refusal))),
            Out::Fault(_) => {
                self.state = State::Down(Failure::PeerGone);
                self.out.push(Action::Event(Event::Down(Failure::PeerGone)));
            }
        }
    }

    /// Moves what the link wants to the caller, and feeds the gateway the AT bytes.
    fn drain_link(&mut self) {
        for action in self.link.take() {
            match action {
                classic::Action::Packet(packet) => self.out.push(Action::Packet(packet)),
                classic::Action::Event(link_event) => match link_event {
                    classic::Event::Ready => {
                        self.state = State::Ready;
                        self.out.push(Action::Event(Event::Ready));
                    }
                    classic::Event::Confirm { passkey } => self.out.push(Action::Event(Event::Confirm { passkey })),
                    classic::Event::Bond { key, key_type } => {
                        self.out.push(Action::Event(Event::Bond { key, key_type }))
                    }
                    classic::Event::Opened => self.out.push(Action::Event(Event::ChannelOpen)),
                    classic::Event::Data(bytes) => {
                        if self.ag.push(&bytes, self.now).is_err() {
                            // A line this parser refuses ends the service-level connection; the
                            // gateway says so through its own outputs.
                        }
                    }
                    classic::Event::Ended(_) => {
                        if self.state == State::Listening {
                            self.end_capture(Ended::LinkGone);
                        }
                    }
                    classic::Event::Down(failure) => {
                        if self.state == State::Listening {
                            self.end_capture(Ended::LinkGone);
                        }
                        self.ag.peer_gone();
                        self.state = State::Down(failure);
                        self.out.push(Action::Event(Event::Down(failure)));
                    }
                },
            }
        }
    }
}

/// The link's own peer address, for a caller that logs which device it is (the user's own).
pub fn peer_of<B: Backend>(headset: &Headset<B>) -> Address {
    headset.link.peer()
}
