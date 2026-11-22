//! The headset control path for a phone-side program, after the WCN3990 is running: page one
//! configured headset, prove its key, answer its SDP lookup, open its AT channel and run the Audio
//! Gateway on it (plan `bluetooth-headset-mic.md`, stage B).
//!
//! No I/O and no audio. The caller hands in HCI packets from the controller and the time, takes out
//! the packets to send and the console lines; the session asks for the microphone once, which the
//! capture backend [`NoAdsp`] refuses, because the audio DSP's `SLIMBUS_7_TX` path is not built.
//! A refusal, not a fallback: nothing here pretends to hear anything.

use alloc::{format, string::String, vec::Vec};

use bt_host::{
    addr::Address,
    classic::{Config as LinkConfig, Failure},
    hci,
};

use hfp::features::Codec;
use hfp::headset::{Action, Backend, Config as HeadsetConfig, Ended, Event, Headset};
use hfp::route;
use hfp::{ag, Asked, Release};

/// What this gateway claims: `hfp`'s own set (voice recognition, extended errors, codec
/// negotiation). No telephony.
pub const FEATURES: u16 = hfp::features::GATEWAY;

/// The capture backend a phone run has today. The audio DSP's port and read stream are the
/// microphones plan's work; until they exist, the port cannot be opened and the session says so
/// instead of listening to nothing.
pub struct NoAdsp;

impl Backend for NoAdsp {
    fn open(&mut self, _plan: route::Capture) -> bool {
        false
    }
    fn read(&mut self, _out: &mut [i16]) -> usize {
        0
    }
    fn close(&mut self) -> bool {
        true
    }
}

/// The one headset this session is for, and the run's bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// The headset's address, from the phone's own configuration (`~/.config/dross/…`).
    pub peer: [u8; 6],
    /// Its link key, from the same place. Without it the link cannot be authenticated and the peer
    /// cannot get in.
    pub link_key: [u8; 16],
    /// The longest the session may run, in milliseconds.
    pub session_ms: u32,
}

impl Config {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.peer == [0; 6] || self.link_key == [0; 16] {
            return Err("no headset configured");
        }
        if self.session_ms == 0 || self.session_ms > 120_000 {
            return Err("session bound out of range");
        }
        Ok(())
    }
}

/// One headset session.
pub struct Session {
    headset: Headset<NoAdsp>,
    config: Config,
    lines: Vec<String>,
    packets: Vec<Vec<u8>>,
    verdict: Option<&'static str>,
    ready: bool,
    channel: bool,
    asked: bool,
    down: bool,
}

impl Session {
    pub fn new(config: Config) -> Result<Self, &'static str> {
        config.validate()?;
        let link = LinkConfig::new(Address(config.peer), config.link_key, FEATURES);
        let headset = Headset::new(HeadsetConfig::new(link, ag::Config::new()), NoAdsp)
            .map_err(|_| "the headset link could not be built")?;
        Ok(Session {
            headset,
            config,
            lines: Vec::new(),
            packets: Vec::new(),
            verdict: None,
            ready: false,
            channel: false,
            asked: false,
            down: false,
        })
    }

    pub fn config(&self) -> Config {
        self.config
    }

    /// Starts the page.
    pub fn start(&mut self, now_ms: u64) {
        if self.headset.connect(now_ms).is_err() {
            self.fail("link");
        }
        self.collect();
    }

    /// One packet from the controller, H4-framed by its type byte: 4 an event, 2 ACL data.
    pub fn packet(&mut self, kind: u8, bytes: &[u8], now_ms: u64) {
        match kind {
            k if k == hci::PacketType::Event as u8 => match hci::Event::parse(bytes) {
                Ok(event) => self.headset.hci(&event, now_ms),
                Err(_) => self.lines.push(String::from("controller event malformed")),
            },
            k if k == hci::PacketType::Acl as u8 => match hci::parse_acl(bytes) {
                Ok((header, data)) => {
                    if self.headset.acl(header.boundary, data, now_ms).is_err() {
                        self.lines.push(String::from("controller ACL data malformed"));
                    }
                }
                Err(_) => self.lines.push(String::from("controller ACL packet malformed")),
            },
            _ => {}
        }
        self.collect();
    }

    /// Runs the deadlines. The caller's loop calls it when nothing else happened.
    pub fn tick(&mut self, now_ms: u64) {
        self.headset.tick(now_ms);
        self.collect();
    }

    /// Asks for the headset's microphone once per session: the one place audio could start.
    pub fn ask(&mut self, now_ms: u64) -> Option<Asked> {
        if self.asked || !self.ready {
            return None;
        }
        self.asked = true;
        let asked = self.headset.listen(now_ms);
        self.collect();
        Some(asked)
    }

    /// The session is over: no more packets are wanted and nothing is sent.
    pub fn ended(&self) -> bool {
        self.down
    }

    /// The first failure, for the run's verdict.
    pub fn verdict(&self) -> Option<&'static str> {
        self.verdict
    }

    /// Whether the service-level connection came up, which is stage B's exit.
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Whether the AT channel opened.
    pub fn channel_open(&self) -> bool {
        self.channel
    }

    /// The packets to send, H4-framed by their type byte.
    pub fn out(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.packets)
    }

    /// The console lines since the last call.
    pub fn lines(&mut self) -> Vec<String> {
        core::mem::take(&mut self.lines)
    }

    /// The time of the next step the session owes, if any.
    pub fn next_deadline(&self) -> Option<u64> {
        self.headset.next_deadline()
    }

    /// Reads what the headset told the gateway: its features and the codecs it offered.
    pub fn features(&self) -> u16 {
        self.headset.hf_features()
    }

    pub fn codecs_negotiated(&self) -> bool {
        self.headset.codecs_negotiated()
    }

    /// The codecs the headset offered in `AT+BAC`: empty when it negotiated none.
    pub fn offered_codecs(&self) -> hfp::Codecs {
        self.headset.offered_codecs()
    }

    fn collect(&mut self) {
        for action in self.headset.take() {
            let event = match action {
                Action::Packet(packet) => {
                    self.packets.push(packet);
                    continue;
                }
                Action::Event(event) => event,
            };
            if let Some(line) = describe(&event) {
                self.lines.push(line);
            }
            match event {
                Event::Ready => self.ready = true,
                Event::ChannelOpen => self.channel = true,
                Event::Down(failure) => {
                    self.down = true;
                    if self.verdict.is_none() {
                        self.verdict = Some(failure_name(failure));
                    }
                }
                Event::Ended(_) | Event::CaptureRefused => {}
                _ => {}
            }
        }
    }

    fn fail(&mut self, step: &'static str) {
        if self.verdict.is_none() {
            self.verdict = Some(step);
        }
        self.down = true;
    }
}

/// The console line for one event, if it is one worth printing. Audio itself is never printed: the
/// samples go to the voice path, and nothing here has a file, a network or a logging handle.
pub fn describe(event: &Event) -> Option<String> {
    Some(match event {
        Event::Ready => String::from("headset link authenticated"),
        Event::ChannelOpen => String::from("AT channel open"),
        Event::Listening { codec, rate } => {
            format!("Headset microphone on ({}, {rate} Hz)", codec.band())
        }
        Event::Frames(_) => return None,
        Event::Ended(why) => format!("headset capture ended: {}", ended_name(*why)),
        Event::CaptureRefused => format!(
            "microphone refused: the audio DSP capture path is not built (SLIMBUS_7_TX, {} Hz)",
            route::STREAM_RATE
        ),
        Event::HeadsetWantsAudio => String::from("headset asked for the microphone; not given: the host decides"),
        Event::Refused(refusal) => format!("microphone refused: {}", refusal_name(*refusal)),
        Event::Down(failure) => format!("headset link down: {}", failure_name(*failure)),
    })
}

fn ended_name(why: Ended) -> &'static str {
    match why {
        Ended::Stopped => "stopped",
        Ended::Timeout => "the capture bound passed",
        Ended::HeadsetStopped => "the headset stopped it",
        Ended::LinkGone => "the link went away",
        Ended::BackendFailed => "the capture backend failed",
        Ended::LinkReleased(release) => release_name(release),
    }
}

fn release_name(release: Release) -> &'static str {
    match release {
        Release::HostEnded => "the host ended it",
        Release::HeadsetEnded => "the headset ended it",
        Release::Timeout => "the audio bound passed",
        Release::PeerGone => "the peer went away",
        Release::Cancelled => "it was cancelled",
    }
}

fn refusal_name(refusal: ag::Refusal) -> &'static str {
    match refusal {
        ag::Refusal::NotReady => "the connection is not up",
        ag::Refusal::NoCodec => "no codec this route carries",
        ag::Refusal::CodecMismatch(_) => "the headset chose another codec",
        ag::Refusal::CodecTimeout => "the headset did not answer the codec step",
        ag::Refusal::ScoTimeout => "the controller did not bring the link up",
        ag::Refusal::ScoFailed(_) => "the controller refused the link",
        ag::Refusal::WrongAirMode => "the link came up with another coding",
    }
}

/// One line for a failed link step.
pub fn failure_name(failure: Failure) -> &'static str {
    match failure {
        Failure::Connection(_) => "connection",
        Failure::Authentication(_) => "authentication",
        Failure::NotBonded => "no link key",
        Failure::Timeout(step) => step,
        Failure::PeerGone => "peer gone",
        Failure::Malformed => "malformed packet",
    }
}

/// The codecs a headset offered, as `1,2`, for a console line.
pub fn codec_list(codecs: hfp::Codecs) -> String {
    let mut list = String::new();
    for id in codecs.ids() {
        if !list.is_empty() {
            list.push(',');
        }
        list.push_str(&format!("{id}"));
    }
    list
}

/// A codec's name, for a console line.
pub fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::Cvsd => "CVSD",
        Codec::Msbc => "mSBC",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const PEER: [u8; 6] = [0x66, 0x55, 0x44, 0x33, 0x22, 0xC1];
    const KEY: [u8; 16] = [0xA5; 16];

    fn session() -> Session {
        Session::new(Config { peer: PEER, link_key: KEY, session_ms: 20_000 }).expect("a session")
    }

    fn event(code: u8, params: &[u8]) -> Vec<u8> {
        let mut out = vec![code, params.len() as u8];
        out.extend_from_slice(params);
        out
    }

    fn connection_complete() -> Vec<u8> {
        let mut p = vec![0x00];
        p.extend_from_slice(&0x000Bu16.to_le_bytes());
        p.extend_from_slice(&PEER);
        p.push(0x01);
        p.push(0);
        event(hci::event_code::CONNECTION_COMPLETE, &p)
    }

    #[test]
    fn a_session_pages_one_headset_and_nothing_before_it_is_asked() {
        let mut session = session();
        session.start(1_000);
        let out = session.out();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0][0], hci::PacketType::Command as u8);
        assert_eq!(u16::from_le_bytes([out[0][1], out[0][2]]), hci::op::CREATE_CONNECTION);
        assert_eq!(&out[0][4..10], &PEER, "the one configured headset");
        assert!(session.lines().is_empty());
        assert_eq!(session.verdict(), None);
        assert!(session.ask(1_010).is_none(), "nothing to ask for before the connection is up");
    }

    #[test]
    fn the_link_authentication_is_reported() {
        let mut session = session();
        session.start(1_000);
        session.out();
        session.packet(hci::PacketType::Event as u8, &connection_complete(), 1_010);
        let out = session.out();
        assert!(out.iter().any(|p| u16::from_le_bytes([p[1], p[2]]) == hci::op::AUTHENTICATION_REQUESTED));
        let mut auth = vec![0x00];
        auth.extend_from_slice(&0x000Bu16.to_le_bytes());
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::AUTHENTICATION_COMPLETE, &auth), 1_020);
        assert_eq!(session.lines(), [String::from("headset link authenticated")]);
        assert!(session.ready());
        assert!(!session.channel_open());
    }

    #[test]
    fn a_failed_link_names_the_step() {
        let mut session = session();
        session.start(1_000);
        session.out();
        // 0x04: page timeout.
        let mut p = vec![0x04];
        p.extend_from_slice(&0x000Bu16.to_le_bytes());
        p.extend_from_slice(&PEER);
        p.push(0x01);
        p.push(0);
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::CONNECTION_COMPLETE, &p), 1_010);
        assert_eq!(session.verdict(), Some("connection"));
        assert!(session.ended());
        assert!(session.lines().iter().any(|l| l.starts_with("headset link down")));
    }

    #[test]
    fn the_capture_backend_refuses_rather_than_listening_to_nothing() {
        let mut backend = NoAdsp;
        assert!(!backend.open(route::plan(Codec::Msbc)));
        assert_eq!(backend.read(&mut [0i16; 8]), 0);
        assert!(backend.close());
        let line = describe(&Event::CaptureRefused).expect("a line");
        assert!(line.contains("not built"), "{line}");
        assert!(line.contains("SLIMBUS_7_TX"), "{line}");
    }

    #[test]
    fn every_event_has_a_line_except_the_samples() {
        assert!(describe(&Event::Frames(vec![1, 2, 3])).is_none());
        assert!(describe(&Event::Ready).is_some());
        assert!(describe(&Event::Listening { codec: Codec::Cvsd, rate: 8_000 }).is_some());
        assert!(describe(&Event::Ended(Ended::Timeout)).is_some());
        assert!(describe(&Event::Down(Failure::Timeout("page"))).is_some());
    }

    #[test]
    fn a_configuration_needs_a_peer_and_a_key() {
        assert_eq!(Session::new(Config { peer: [0; 6], link_key: KEY, session_ms: 20_000 }).err(), Some("no headset configured"));
        assert_eq!(Session::new(Config { peer: PEER, link_key: [0; 16], session_ms: 20_000 }).err(), Some("no headset configured"));
        assert_eq!(Session::new(Config { peer: PEER, link_key: KEY, session_ms: 0 }).err(), Some("session bound out of range"));
    }

    #[test]
    fn the_codec_list_reads_as_the_headset_offered_it() {
        let mut codecs = hfp::Codecs::default();
        codecs.insert(1);
        codecs.insert(2);
        assert_eq!(codec_list(codecs), "1,2");
        assert_eq!(codec_name(Codec::Msbc), "mSBC");
    }
}
