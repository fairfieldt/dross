//! The phone's half of a hands-free link: the Audio Gateway's service-level connection and its
//! audio codec negotiation (HFP 1.8 §4.2, §4.11, §4.24, §4.33).
//!
//! A headset (the hands-free unit, HF) opens an RFCOMM channel and sends AT commands; this state
//! machine answers them, agrees a codec, and asks the controller for an eSCO link when the host
//! wants the headset's microphone. It carries no I/O: feed it the bytes that arrive and the time,
//! take what it wants sent, and call [`Ag::tick`] by [`Ag::next_deadline`].
//!
//! The rules that make it fail closed:
//!
//! - **The gateway never opens the microphone by itself.** `AT+BVRA=1` and `AT+BCC` from the
//!   headset become [`Out::HeadsetWantsAudio`], a request the host may decline. Only
//!   [`Ag::request_audio`] starts the link, and it succeeds only on a bound service-level
//!   connection with a codec both ends have.
//! - **No silent codec substitution.** Without `AT+BAC` the link is CVSD because HFP makes it
//!   mandatory, and [`Ag::codecs_negotiated`] says so. If the headset offers only codecs this
//!   route cannot carry, audio is refused rather than downgraded. If the controller brings the
//!   link up with a different air coding than was asked for, or the headset answers `AT+BCS` with
//!   another codec, the link is released and the refusal reported; the service-level connection
//!   stays up, as HFP requires, but nothing is handed on as audio.
//! - **Every step has a deadline.** A missing reply ends the step, reports why, and (for the
//!   service-level connection itself) drops to [`State::Down`], which sends and accepts nothing
//!   more.
//! - **The microphone is live only while [`Ag::audio`] is `Some`.** It becomes `None` on the same
//!   call that reports the end, so a capture session that follows these reports cannot keep
//!   reading a link that has gone.

use alloc::vec::Vec;

use bt_host::sco::{self, Params};

use crate::at::{self, Kind, Lines, Replies};
use crate::features::{self, Codec, Codecs};
use crate::{Error, Result};

/// The longest bound a deadline may have, in milliseconds. A hands-free link that has not finished
/// a step in a minute is not coming back.
pub const MAX_TIMEOUT_MS: u32 = 60_000;

/// What the gateway is waiting for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// Before `AT+BRSF`: nothing is known about the headset.
    WaitingBrsf,
    /// `AT+BRSF` answered; waiting for `AT+BAC` or the first indicator command.
    WaitingBac,
    /// Waiting for `AT+CIND=?` and `AT+CIND?` (either order).
    WaitingIndicators,
    /// Waiting for `AT+CMER`.
    WaitingCmer,
    /// Waiting for `AT+CHLD=?` (only when both ends claim three-way calling).
    WaitingChld,
    /// The service-level connection is up; audio may be requested.
    Ready,
    /// `+BCS` sent; waiting for the headset's `AT+BCS`.
    CodecSetup,
    /// The codec is agreed; waiting for the controller's Synchronous Connection Complete.
    ScoPending,
    /// The link is up and the headset's microphone is live.
    Audio,
    /// The link failed or the peer is gone. Nothing more is sent or accepted.
    Down,
}

/// The live audio link's terms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Audio {
    pub codec: Codec,
    /// The codec's own rate, in Hz: 8 kHz for CVSD, 16 kHz for mSBC.
    pub rate: u32,
    /// The controller's handle for the synchronous connection.
    pub handle: u16,
}

/// Why the gateway did not start, or could not keep, the microphone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// The service-level connection is not up.
    NotReady,
    /// The headset listed no codec this route carries.
    NoCodec,
    /// `AT+BCS` named another codec than the one sent.
    CodecMismatch(u8),
    /// No `AT+BCS` within the codec deadline.
    CodecTimeout,
    /// No Synchronous Connection Complete within the link deadline.
    ScoTimeout,
    /// The controller refused the link with this HCI status (Vol 2 Part D).
    ScoFailed(u8),
    /// The link came up with a different air coding than was negotiated.
    WrongAirMode,
    /// This platform has no audio path: the microphone cannot be asked for, and a synchronous
    /// link offered anyway is refused rather than used.
    AudioDisabled,
}

/// Why a live link ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Release {
    /// The host asked for the microphone to stop.
    HostEnded,
    /// The headset asked for it to stop (`AT+BVRA=0`).
    HeadsetEnded,
    /// The audio deadline passed.
    Timeout,
    /// The RFCOMM channel closed or the headset went away.
    PeerGone,
    /// The host cancelled while the link was still being set up.
    Cancelled,
}

/// A failure of the service-level connection itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    /// A command line longer than the parser accepts.
    LineTooLong,
    /// A step of the service-level connection took longer than its deadline.
    SlcTimeout,
}

/// What the gateway wants done next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Out {
    /// Bytes for the RFCOMM channel.
    Reply(Vec<u8>),
    /// Ask the controller for a synchronous connection (send it on the ACL link's handle).
    SetupSco(Params),
    /// Release the controller's synchronous connection on this handle.
    ReleaseSco { handle: u16 },
    /// The microphone is live at this codec and rate.
    AudioUp { codec: Codec, rate: u32 },
    /// The microphone is no longer live. Nothing replaces it: a caller that was reading it must
    /// end its capture, not fall back to another input.
    AudioDown(Release),
    /// The headset asked for audio. Only the host decides whether to give it.
    HeadsetWantsAudio,
    /// The microphone was asked for and refused.
    Refused(Refusal),
    /// The service-level connection failed.
    Fault(Fault),
}

/// The result of [`Ag::request_audio`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Asked {
    /// `+BCS` was sent; the exchange and then the link follow.
    Accepted(Codec),
    /// Nothing was sent.
    Refused(Refusal),
}

/// Deadlines and the route's capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// What to claim in `+BRSF`; [`features::GATEWAY`] unless a caller has a reason.
    pub gateway_features: u16,
    /// From one service-level command to the next, until the connection is up.
    pub slc_timeout_ms: u32,
    /// From `+BCS` to `AT+BCS`.
    pub codec_timeout_ms: u32,
    /// From asking for the link to Synchronous Connection Complete.
    pub sco_timeout_ms: u32,
    /// How long the microphone may stay live in one session.
    pub audio_max_ms: u32,
    /// Whether this route carries HFP wideband (mSBC). A route that cannot must refuse it rather
    /// than send 16 kHz audio down an 8 kHz path.
    pub wideband: bool,
}

impl Config {
    /// The OnePlus 6's route carries both bands (`route::plan`), so wideband is on. The audio bound
    /// is the capture window the microphones plan allows in one boot.
    pub const fn new() -> Self {
        Config {
            gateway_features: features::GATEWAY,
            slc_timeout_ms: 30_000,
            codec_timeout_ms: 5_000,
            sco_timeout_ms: 5_000,
            audio_max_ms: 2_000,
            wideband: true,
        }
    }

    pub fn validate(&self) -> Result<()> {
        let bounds = [self.slc_timeout_ms, self.codec_timeout_ms, self.sco_timeout_ms, self.audio_max_ms];
        if bounds.iter().any(|ms| *ms == 0 || *ms > MAX_TIMEOUT_MS) {
            return Err(Error::InvalidParameter);
        }
        Ok(())
    }
}

impl Default for Config {
    fn default() -> Self {
        Config::new()
    }
}

/// The gateway.
pub struct Ag {
    config: Config,
    state: State,
    lines: Lines,
    /// What the headset said in `AT+BRSF`.
    hf_features: u16,
    /// What the headset listed in `AT+BAC`.
    hf_codecs: Codecs,
    /// Whether `AT+BAC` arrived at all: the difference between choosing CVSD because the headset
    /// offered it and using it because HFP makes it the only possible codec.
    bac_seen: bool,
    /// The codec the gateway chose for this audio attempt.
    codec: Option<Codec>,
    /// The live link, while [`State::Audio`].
    audio: Option<Audio>,
    /// A request to stop the link that is still being set up.
    cancelled: bool,
    deadline: Option<u64>,
    out: Vec<Out>,
    fault: Option<Fault>,
}

impl Ag {
    pub fn new(config: Config) -> Result<Self> {
        config.validate()?;
        Ok(Ag {
            config,
            state: State::WaitingBrsf,
            lines: Lines::new(),
            hf_features: 0,
            hf_codecs: Codecs::default(),
            bac_seen: false,
            codec: None,
            audio: None,
            cancelled: false,
            deadline: None,
            out: Vec::new(),
            fault: None,
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The live link. `None` the moment it ends, including on the call that reports the end.
    pub fn audio(&self) -> Option<Audio> {
        self.audio
    }

    pub fn codec(&self) -> Option<Codec> {
        self.codec
    }

    /// Whether the headset ran codec negotiation. False means CVSD, HFP's mandatory codec, not a
    /// fallback that was chosen for it.
    pub fn codecs_negotiated(&self) -> bool {
        self.bac_seen
    }

    pub fn hf_features(&self) -> u16 {
        self.hf_features
    }

    /// The codecs the headset listed in `AT+BAC`, which is empty when it negotiated none.
    pub fn offered_codecs(&self) -> Codecs {
        self.hf_codecs
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.deadline
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    /// Takes the requests made since the last call.
    pub fn take(&mut self) -> Vec<Out> {
        core::mem::take(&mut self.out)
    }

    /// Handles bytes from the headset's RFCOMM channel.
    pub fn push(&mut self, bytes: &[u8], now_ms: u64) -> Result<()> {
        if self.state == State::Down {
            return Err(Error::InvalidState);
        }
        let lines = match self.lines.push(bytes) {
            Ok(lines) => lines,
            Err(e) => {
                self.fail(Fault::LineTooLong);
                return Err(e);
            }
        };
        for line in lines {
            if self.state == State::Down {
                break;
            }
            match at::parse(&line) {
                Ok(cmd) => self.command(cmd, now_ms),
                // A command this parser does not read is answered with ERROR and the connection
                // stays: HFP's rule for an unknown command is a failed command, not a failed link.
                Err(_) => self.send_error(),
            }
        }
        Ok(())
    }

    fn command(&mut self, cmd: at::Command<'_>, now_ms: u64) {
        match (self.state, cmd.name, cmd.kind) {
            // A bare AT is the attention command; HFP peers use it to probe the channel.
            (_, "", Kind::Basic) => self.send_ok(),
            (State::WaitingBrsf, "+BRSF", Kind::Set) => match at::number(cmd.args, 0xFFFF) {
                Ok(features) => {
                    self.hf_features = features as u16;
                    self.send_info(&alloc::format!("+BRSF: {}", self.config.gateway_features));
                    self.send_ok();
                    // Codec negotiation needs both ends to claim it; without it there is no AT+BAC
                    // and the link is CVSD.
                    self.state = if features as u16 & features::hf::CODEC_NEGOTIATION != 0
                        && self.config.gateway_features & features::ag::CODEC_NEGOTIATION != 0
                    {
                        State::WaitingBac
                    } else {
                        State::WaitingIndicators
                    };
                    self.deadline = Some(now_ms + self.config.slc_timeout_ms as u64);
                }
                Err(_) => self.send_error(),
            },
            (State::WaitingBac | State::WaitingIndicators, "+BAC", Kind::Set) => {
                let mut ids = [0u32; 8];
                // Apple AirPods Pro 3 advertises vendor codec IDs > 255 (e.g. `AT+BAC=1,2,128,256`);
                // accept 16-bit IDs and retain the standard 8-bit HFP codecs (CVSD=1, mSBC=2).
                match at::numbers(cmd.args, 0xFFFF, &mut ids) {
                    Ok(n) => {
                        self.bac_seen = true;
                        for &id in &ids[..n] {
                            if id <= 0xFF {
                                self.hf_codecs.insert(id as u8);
                            }
                        }
                        self.send_ok();
                        self.state = State::WaitingIndicators;
                        self.deadline = Some(now_ms + self.config.slc_timeout_ms as u64);
                    }
                    Err(_) => self.send_error(),
                }
            }
            (State::WaitingBac | State::WaitingIndicators, "+CIND", Kind::Test) => {
                self.send_info(INDICATORS_TEST);
                self.send_ok();
                self.state = State::WaitingIndicators;
                self.deadline = Some(now_ms + self.config.slc_timeout_ms as u64);
            }
            (State::WaitingIndicators, "+CIND", Kind::Read) => {
                self.send_info(INDICATORS_READ);
                self.send_ok();
                self.state = State::WaitingCmer;
                self.deadline = Some(now_ms + self.config.slc_timeout_ms as u64);
            }
            (State::WaitingCmer, "+CMER", Kind::Set) => {
                let mut args = [0u32; 4];
                match at::numbers(cmd.args, 0xFF, &mut args) {
                    // Reporting mode 3 (the headset wants events), keypad 0, display 0, and either
                    // indicator setting. This gateway sends no +CIEV, but the command is HFP's
                    // mandatory last step of the connection and is accepted as it comes.
                    Ok(4) if args[0] == 3 => {
                        self.send_ok();
                        if self.config.gateway_features & features::ag::THREE_WAY != 0 {
                            self.state = State::WaitingChld;
                            self.deadline = Some(now_ms + self.config.slc_timeout_ms as u64);
                        } else {
                            // No three-way calling claimed, so no AT+CHLD is expected: the
                            // connection is complete here.
                            self.state = State::Ready;
                            self.deadline = None;
                        }
                    }
                    _ => self.send_error(),
                }
            }
            (State::WaitingChld, "+CHLD", Kind::Test) => {
                self.send_info("+CHLD: (0)");
                self.send_ok();
                self.state = State::Ready;
                self.deadline = None;
            }
            // A headset's request for the gateway's voice recognition, and its codec-connection
            // request. Both are answered but neither starts audio: the host decides. A stop request
            // (AT+BVRA=0) is honoured at once, from a live link too.
            (State::Ready | State::Audio, "+BVRA", Kind::Set) => match at::number(cmd.args, 1) {
                Ok(1) => {
                    self.send_ok();
                    self.out.push(Out::HeadsetWantsAudio);
                }
                Ok(0) => {
                    self.send_ok();
                    if let Some(audio) = self.audio.take() {
                        self.out.push(Out::ReleaseSco { handle: audio.handle });
                        self.out.push(Out::AudioDown(Release::HeadsetEnded));
                        self.state = State::Ready;
                        self.deadline = None;
                    }
                }
                _ => self.send_error(),
            },
            (State::Ready, "+BCC", Kind::Basic) => {
                self.send_ok();
                self.out.push(Out::HeadsetWantsAudio);
            }
            // Standard HFP 1.8 post-SLC headset setup commands (speaker/mic gain sync, indicator
            // activation mask, and AG noise-reduction/echo-cancel disable). Answering OK lets
            // headsets such as Apple AirPods complete post-SLC initialization cleanly before
            // codec selection (`+BCS`).
            (
                State::Ready | State::CodecSetup | State::ScoPending | State::Audio,
                "+VGS" | "+VGM",
                Kind::Set,
            ) => match at::number(cmd.args, 15) {
                Ok(_) => self.send_ok(),
                Err(_) => self.send_error(),
            },
            (
                State::Ready | State::CodecSetup | State::ScoPending | State::Audio,
                "+BIA",
                Kind::Set,
            ) => self.send_ok(),
            (
                State::Ready | State::CodecSetup | State::ScoPending | State::Audio,
                "+NREC",
                Kind::Set,
            ) => match at::number(cmd.args, 1) {
                Ok(_) => self.send_ok(),
                Err(_) => self.send_error(),
            },
            (State::CodecSetup, "+BCS", Kind::Set) => {
                let chosen = self.codec;
                match (at::number(cmd.args, 0xFF), chosen) {
                    (Ok(id), Some(codec)) if id as u8 == codec.id() => {
                        self.send_ok();
                        self.state = State::ScoPending;
                        self.deadline = Some(now_ms + self.config.sco_timeout_ms as u64);
                        self.out.push(Out::SetupSco(Params::hands_free(codec.voice())));
                    }
                    (Ok(id), _) => {
                        // The headset picked another codec than the one sent. HFP's answer is the
                        // error result code; the link is not set up and this attempt is over.
                        self.send_error();
                        self.state = State::Ready;
                        self.codec = None;
                        self.deadline = None;
                        self.out.push(Out::Refused(Refusal::CodecMismatch(id as u8)));
                    }
                    (Err(_), _) => self.send_error(),
                }
            }
            // Any other command. This gateway has no telephony (no AT+CHUP, ATA, ATD, AT+CLCC,
            // AT+COPS), no volume control and no vendor extensions; the answer is HFP's error
            // result code, which is what a gateway that does not serve them must send.
            _ => self.send_error(),
        }
    }

    /// Asks for the headset's microphone. Only a bound connection with a codec both ends have can
    /// give it.
    pub fn request_audio(&mut self, now_ms: u64) -> Asked {
        if self.state != State::Ready {
            let refused = Asked::Refused(Refusal::NotReady);
            self.out.push(Out::Refused(Refusal::NotReady));
            return refused;
        }
        let codec = if !self.bac_seen {
            Codec::Cvsd
        } else if self.hf_codecs.contains(Codec::Msbc) && self.config.wideband {
            Codec::Msbc
        } else if self.hf_codecs.contains(Codec::Cvsd) {
            Codec::Cvsd
        } else {
            // The headset offered codecs this route does not carry. It is not downgraded to one it
            // did not offer.
            self.out.push(Out::Refused(Refusal::NoCodec));
            return Asked::Refused(Refusal::NoCodec);
        };
        self.codec = Some(codec);
        self.send_info(&alloc::format!("+BCS: {}", codec.id()));
        self.state = State::CodecSetup;
        self.deadline = Some(now_ms + self.config.codec_timeout_ms as u64);
        Asked::Accepted(codec)
    }

    /// Extends the active audio session's deadline while the host is intentionally streaming,
    /// preventing interactive voice conversations from hitting the 60 s per-window cap.
    pub fn keep_audio_alive(&mut self, now_ms: u64) -> bool {
        if self.state == State::Audio {
            self.deadline = Some(now_ms + self.config.audio_max_ms as u64);
            true
        } else {
            false
        }
    }

    /// Ends the microphone at the host's request.
    pub fn end_audio(&mut self) {
        match self.state {
            State::Audio => {
                if let Some(audio) = self.audio.take() {
                    self.out.push(Out::ReleaseSco { handle: audio.handle });
                    self.out.push(Out::AudioDown(Release::HostEnded));
                }
                self.state = State::Ready;
                self.deadline = None;
            }
            // The request already went to the controller. Release the link when it answers.
            State::ScoPending => {
                self.cancelled = true;
            }
            State::CodecSetup => {
                self.state = State::Ready;
                self.codec = None;
                self.deadline = None;
            }
            _ => {}
        }
    }

    /// The headset's channel closed, or the link went away.
    pub fn peer_gone(&mut self) {
        if self.audio.take().is_some() {
            self.out.push(Out::AudioDown(Release::PeerGone));
        }
        if self.state == State::ScoPending {
            self.cancelled = true;
        }
        self.state = State::Down;
        self.deadline = None;
    }

    /// The controller did not answer, or the request could not be made: the audio attempt ends
    /// with this status and nothing is live.
    pub fn sco_failed(&mut self, status: u8) {
        if self.state == State::ScoPending {
            self.state = State::Ready;
            self.codec = None;
            self.deadline = None;
            self.cancelled = false;
            self.out.push(Out::Refused(Refusal::ScoFailed(status)));
        }
    }

    /// Whether this gateway has asked the controller for a synchronous connection and is waiting
    /// for the answer. Anything else the controller reports about one is unsolicited.
    pub fn sco_pending(&self) -> bool {
        self.state == State::ScoPending
    }

    /// The controller answered a request for a synchronous connection.
    pub fn sync_complete(&mut self, now_ms: u64, complete: &sco::Complete) {
        if self.state != State::ScoPending {
            // A repeated answer for the link that is already live changes nothing; any other link
            // is one nobody asked for, and is released rather than handed on.
            if let Some(audio) = self.audio {
                if audio.handle == complete.handle {
                    return;
                }
            }
            if complete.status == 0 {
                self.out.push(Out::ReleaseSco { handle: complete.handle });
            }
            return;
        }
        let voice = self.codec.map(Codec::voice);
        self.state = State::Ready;
        self.deadline = None;
        if self.cancelled {
            self.cancelled = false;
            if complete.status == 0 {
                self.out.push(Out::ReleaseSco { handle: complete.handle });
            }
            self.out.push(Out::AudioDown(Release::Cancelled));
            self.codec = None;
            return;
        }
        if complete.status != 0 {
            self.out.push(Out::Refused(Refusal::ScoFailed(complete.status)));
            self.codec = None;
            return;
        }
        let (Some(codec), Some(voice)) = (self.codec, voice) else {
            // A link with no agreed codec: release it.
            self.out.push(Out::ReleaseSco { handle: complete.handle });
            self.out.push(Out::Refused(Refusal::CodecMismatch(0)));
            return;
        };
        if !complete.agrees_with(voice) {
            self.out.push(Out::ReleaseSco { handle: complete.handle });
            self.out.push(Out::Refused(Refusal::WrongAirMode));
            self.codec = None;
            return;
        }
        let audio = Audio { codec, rate: codec.rate(), handle: complete.handle };
        self.audio = Some(audio);
        self.state = State::Audio;
        self.deadline = Some(now_ms + self.config.audio_max_ms as u64);
        self.out.push(Out::AudioUp { codec, rate: codec.rate() });
    }

    /// Runs the deadlines. Call it by [`Ag::next_deadline`]; calling it earlier does nothing.
    pub fn tick(&mut self, now_ms: u64) {
        let Some(deadline) = self.deadline else { return };
        if now_ms < deadline {
            return;
        }
        match self.state {
            State::WaitingBrsf | State::WaitingBac | State::WaitingIndicators | State::WaitingCmer | State::WaitingChld => {
                self.fail(Fault::SlcTimeout);
            }
            State::CodecSetup => {
                self.state = State::Ready;
                self.codec = None;
                self.deadline = None;
                self.out.push(Out::Refused(Refusal::CodecTimeout));
            }
            State::ScoPending => {
                self.state = State::Ready;
                self.codec = None;
                self.deadline = None;
                self.cancelled = false;
                self.out.push(Out::Refused(Refusal::ScoTimeout));
            }
            State::Audio => {
                if let Some(audio) = self.audio.take() {
                    self.out.push(Out::ReleaseSco { handle: audio.handle });
                    self.out.push(Out::AudioDown(Release::Timeout));
                }
                self.state = State::Ready;
                self.deadline = None;
            }
            State::Ready | State::Down => self.deadline = None,
        }
    }

    fn fail(&mut self, fault: Fault) {
        if self.state == State::Down {
            return;
        }
        if let Some(audio) = self.audio.take() {
            self.out.push(Out::ReleaseSco { handle: audio.handle });
            self.out.push(Out::AudioDown(Release::PeerGone));
        }
        self.state = State::Down;
        self.deadline = None;
        self.fault = Some(fault);
        self.out.push(Out::Fault(fault));
    }

    /// One informational reply line, in order with everything else wanted.
    fn send_info(&mut self, text: &str) {
        let mut replies = Replies::new();
        replies.info(text);
        self.out.push(Out::Reply(replies.take()));
    }

    /// The final `OK`.
    fn send_ok(&mut self) {
        let mut replies = Replies::new();
        replies.ok();
        self.out.push(Out::Reply(replies.take()));
    }

    /// The final `ERROR`.
    fn send_error(&mut self) {
        let mut replies = Replies::new();
        replies.error();
        self.out.push(Out::Reply(replies.take()));
    }
}

/// The indicator set HFP makes mandatory (§4.2.1.3), in its order: service, call, call setup,
/// battery charge, signal strength, roaming.
const INDICATORS_TEST: &str = "+CIND: (\"service\",(0-1)),(\"call\",(0-1)),(\"callsetup\",(0-3)),\
(\"battchg\",(0-5)),(\"signal\",(0-5)),(\"roam\",(0-1))";

/// Their values. The service level connection needs a value for each; this gateway has no radio
/// service, no call state and no battery reading of its own, so it reports the values that mean
/// "nothing happening" for the call indicators and 5 for the two scales it does not measure. It
/// sends no `+CIEV`, so these never change: nothing here is reported as a call.
const INDICATORS_READ: &str = "+CIND: 1,0,0,5,5,0";
