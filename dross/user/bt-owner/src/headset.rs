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
    classic::{Admission, Config as LinkConfig, Failure},
    hci,
};

use hfp::features::Codec;
use hfp::headset::{Action, Backend, Config as HeadsetConfig, Ended, Event, Headset};
use hfp::route;
use hfp::{ag, Release};

/// The longest one session may run: long enough for a page, a pairing and the AT channel, short
/// enough for the boot's own bound.
pub const SESSION_MS: u32 = 20_000;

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

/// The one headset this session is for, and how it may get in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// The headset's address: the one device this phone will pair with or connect to.
    pub peer: [u8; 6],
    /// A stored link key, or the user's request to pair this peer now. There is no third way in:
    /// no key from anywhere else, and no peer but this one.
    pub admission: Admission,
    /// The longest the session may run, in milliseconds.
    pub session_ms: u32,
}

impl Config {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.peer == [0; 6] {
            return Err("no headset selected");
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
    down: bool,
    /// The key the controller made for this peer, for the bond store. Handed out once, never
    /// printed, and zeroed here as soon as it is taken.
    bond: Option<([u8; 16], u8)>,
    /// The passkey a peer asked the user to confirm, until they answer.
    confirmation: Option<u32>,
}

impl Session {
    pub fn new(config: Config) -> Result<Self, &'static str> {
        config.validate()?;
        let link = LinkConfig::new(Address(config.peer), config.admission, FEATURES);
        // The control path: no audio path on this platform, so the link may not ask the controller
        // for a synchronous connection and one offered anyway is refused.
        let mut audio = HeadsetConfig::new(link, ag::Config::new());
        audio.audio = false;
        let headset = Headset::new(audio, NoAdsp).map_err(|_| "the headset link could not be built")?;
        Ok(Session {
            headset,
            config,
            lines: Vec::new(),
            packets: Vec::new(),
            verdict: None,
            ready: false,
            channel: false,
            down: false,
            bond: None,
            confirmation: None,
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
                    if self.headset.acl(header.handle, header.boundary, data, now_ms).is_err() {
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

    // There is deliberately no way from here to ask for the microphone: this session is the
    // control path only, and a control probe must never request an eSCO link or momentarily enable
    // a headset's microphone. The audio path (`hfp::headset::Headset::listen`) is wired where a
    // capture backend exists, and nowhere else.

    /// The user's answer to a confirmation request, if one is waiting.
    pub fn confirm(&mut self, accept: bool, now_ms: u64) -> Result<(), &'static str> {
        if self.confirmation.take().is_none() {
            return Err("nothing is waiting for confirmation");
        }
        self.headset.confirm(accept).map_err(|_| "the confirmation could not be answered")?;
        self.collect();
        let _ = now_ms;
        Ok(())
    }

    /// Whether the peer is waiting for the user's confirmation.
    pub fn awaiting_confirmation(&self) -> Option<u32> {
        self.confirmation
    }

    /// The key the controller made during this session's pairing, once, for the caller to store.
    /// The caller is responsible for it from here: this session keeps no copy.
    pub fn take_bond(&mut self) -> Option<([u8; 16], u8)> {
        self.bond.take()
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
                Event::Confirm { passkey } => self.confirmation = Some(passkey),
                Event::Bond { key, key_type } => self.bond = Some((key, key_type)),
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
        Event::Confirm { passkey } => format!("pairing: confirm passkey {passkey:06} on the phone or in the panel"),
        // The key itself is a credential: a line says one exists, never what it is.
        Event::Bond { .. } => String::from("pairing: the controller made a link key; it goes to the bond store"),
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
        ag::Refusal::AudioDisabled => "this platform's control path has no audio",
    }
}

/// One line for a failed link step.
pub fn failure_name(failure: Failure) -> &'static str {
    match failure {
        Failure::Connection(_) => "connection",
        Failure::Authentication(_) => "authentication",
        Failure::NotBonded => "no link key",
        Failure::Pairing(_) => "pairing",
        Failure::Unproved => "no proof the link is the peer's",
        Failure::UnsupportedPairing => "unsupported pairing",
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
    use alloc::string::ToString;
    use bt_host::classic::Admission;

    const PEER: [u8; 6] = [0x66, 0x55, 0x44, 0x33, 0x22, 0xC1];
    /// A generated test key: the tests never see a real bond.
    const KEY: [u8; 16] = [0xA5; 16];

    fn session() -> Session {
        Session::new(Config { peer: PEER, admission: Admission::Bond(KEY), session_ms: 20_000 }).expect("a session")
    }

    fn pairing_session() -> Session {
        Session::new(Config { peer: PEER, admission: Admission::Pair, session_ms: 20_000 }).expect("a session")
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
        // A bonded link turns no pairing on.
        assert!(out.iter().all(|p| u16::from_le_bytes([p[1], p[2]]) != hci::op::WRITE_SIMPLE_PAIRING_MODE));
    }

    #[test]
    fn the_link_authentication_is_reported() {
        let mut session = session();
        session.start(1_000);
        session.out();
        session.packet(hci::PacketType::Event as u8, &connection_complete(), 1_010);
        let out = session.out();
        assert!(out.iter().any(|p| u16::from_le_bytes([p[1], p[2]]) == hci::op::AUTHENTICATION_REQUESTED));
        // The stored key answers the controller, which is what makes the completion a proof.
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::LINK_KEY_REQUEST, &PEER), 1_015);
        let out = session.out();
        assert!(out.iter().any(|p| u16::from_le_bytes([p[1], p[2]]) == hci::op::LINK_KEY_REQUEST_REPLY));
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
    fn a_configuration_needs_a_selected_peer() {
        assert_eq!(
            Session::new(Config { peer: [0; 6], admission: Admission::Bond(KEY), session_ms: 20_000 }).err(),
            Some("no headset selected")
        );
        assert_eq!(
            Session::new(Config { peer: PEER, admission: Admission::Bond(KEY), session_ms: 0 }).err(),
            Some("session bound out of range")
        );
    }

    #[test]
    fn a_pairing_run_pairs_just_works_and_hands_the_key_out_once() {
        let mut session = pairing_session();
        session.start(1_000);
        let out = session.out();
        let opcodes: Vec<u16> = out.iter().map(|p| u16::from_le_bytes([p[1], p[2]])).collect();
        assert_eq!(opcodes, [hci::op::WRITE_SIMPLE_PAIRING_MODE, hci::op::CREATE_CONNECTION]);
        assert_eq!(out[0][4], 0x01, "simple pairing on");

        session.packet(hci::PacketType::Event as u8, &connection_complete(), 1_010);
        session.out();
        // No stored key: the refusal is what lets pairing start.
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::LINK_KEY_REQUEST, &PEER), 1_020);
        let out = session.out();
        assert!(out.iter().any(|p| u16::from_le_bytes([p[1], p[2]]) == hci::op::LINK_KEY_REQUEST_NEGATIVE_REPLY));
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::IO_CAPABILITY_REQUEST, &PEER), 1_030);
        session.out();
        // The controller's new key: one line, and the key only through `take_bond`.
        let mut paired = vec![0x00];
        paired.extend_from_slice(&PEER);
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::SIMPLE_PAIRING_COMPLETE, &paired), 1_035);
        session.out();
        let key = [0x5Au8; 16];
        let mut notification = PEER.to_vec();
        notification.extend_from_slice(&key);
        notification.push(0x05);
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::LINK_KEY_NOTIFICATION, &notification), 1_040);
        session.out();
        assert_eq!(session.take_bond(), None, "a key before the link is proved is not a bond");
        let mut auth = vec![0x00];
        auth.extend_from_slice(&0x000Bu16.to_le_bytes());
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::AUTHENTICATION_COMPLETE, &auth), 1_050);
        // The bond is handed out with the authentication, once, and the line says so without the key.
        let lines = session.lines();
        assert!(lines.iter().any(|l| l.contains("link key")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("5a") || l.contains("5A")), "a key is never printed: {lines:?}");
        assert_eq!(session.take_bond(), Some((key, 0x05)));
        assert_eq!(session.take_bond(), None, "handed out once");
        assert!(session.ready(), "{:?}", session.lines());
    }

    #[test]
    fn a_confirmation_waits_for_the_user() {
        let mut session = pairing_session();
        session.start(1_000);
        session.out();
        session.packet(hci::PacketType::Event as u8, &connection_complete(), 1_010);
        session.out();
        let mut request = PEER.to_vec();
        request.extend_from_slice(&654321u32.to_le_bytes());
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::USER_CONFIRMATION_REQUEST, &request), 1_020);
        assert_eq!(session.awaiting_confirmation(), Some(654321));
        assert!(session.out().is_empty(), "nothing is answered before the user");
        assert!(session.lines().iter().any(|l| l.contains("654321")));
        session.confirm(true, 1_030).expect("the user's answer");
        let out = session.out();
        assert_eq!(u16::from_le_bytes([out[0][1], out[0][2]]), hci::op::USER_CONFIRMATION_REQUEST_REPLY);
        assert_eq!(session.awaiting_confirmation(), None);
        assert_eq!(session.confirm(true, 1_040), Err("nothing is waiting for confirmation"));
    }

    /// One L2CAP frame from the peer.
    fn l2cap(cid: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        frame.extend_from_slice(&cid.to_le_bytes());
        frame.extend_from_slice(payload);
        frame
    }

    fn signalling(code: u8, identifier: u8, data: &[u8]) -> Vec<u8> {
        let mut payload = vec![code, identifier];
        payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
        payload.extend_from_slice(data);
        l2cap(0x0001, &payload)
    }

    /// Hands the session one ACL packet as the controller delivers it: the handle and length
    /// header, then the frame, without the H4 type byte.
    fn acl(session: &mut Session, frame: &[u8], now: u64) {
        let packet = bt_host::hci::encode_acl(0x000B, bt_host::hci::Boundary::FirstFlushable, frame);
        session.packet(bt_host::hci::PacketType::Acl as u8, &packet, now);
    }

    /// The session's link handle, as the controller names it in its own events.
    const HANDLE: u16 = 0x000B;

    fn rfcomm_frame(dlci: u8, kind: u8, payload: &[u8]) -> Vec<u8> {
        bt_host::rfcomm::encode(dlci, true, false, kind, payload)
    }

    #[test]
    fn the_control_path_never_asks_for_a_synchronous_link() {
        // A full control-only drive: page, key, authentication, the RFCOMM channel, the
        // service-level connection, and then a headset that asks for audio itself. No packet may
        // request an eSCO link or touch a synchronous handle: a control probe must not momentarily
        // start a headset's microphone, whatever the capture backend would do.
        let mut session = session();
        session.start(1_000);
        session.out();
        session.packet(hci::PacketType::Event as u8, &connection_complete(), 1_010);
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::LINK_KEY_REQUEST, &PEER), 1_012);
        let mut auth = vec![0x00];
        auth.extend_from_slice(&0x000Bu16.to_le_bytes());
        session.packet(hci::PacketType::Event as u8, &event(hci::event_code::AUTHENTICATION_COMPLETE, &auth), 1_020);
        session.out();
        assert!(session.ready());

        // The RFCOMM channel: connection, both configurations.
        let mut request = Vec::new();
        request.extend_from_slice(&0x0003u16.to_le_bytes());
        request.extend_from_slice(&0x0041u16.to_le_bytes());
        acl(&mut session, &signalling(0x02, 0x01, &request), 1_100);
        let mut options = vec![0x01, 2];
        options.extend_from_slice(&672u16.to_le_bytes());
        let mut configure = Vec::new();
        configure.extend_from_slice(&0x0040u16.to_le_bytes());
        configure.extend_from_slice(&0u16.to_le_bytes());
        configure.extend_from_slice(&options);
        acl(&mut session, &signalling(0x04, 0x02, &configure), 1_110);
        let mut configured = Vec::new();
        configured.extend_from_slice(&0x0040u16.to_le_bytes());
        configured.extend_from_slice(&0u16.to_le_bytes());
        configured.extend_from_slice(&0u16.to_le_bytes());
        acl(&mut session, &signalling(0x05, 0x03, &configured), 1_120);
        session.out();

        // RFCOMM: the multiplexer, negotiation, the channel.
        let channel = |frame: &[u8]| l2cap(0x0040, frame);
        acl(&mut session, &channel(&rfcomm_frame(0, bt_host::rfcomm::frame::SABM, &[])), 1_200);
        let mut pn = vec![3u8, 0xF0, 0, 0];
        pn.extend_from_slice(&127u16.to_le_bytes());
        pn.push(0);
        pn.push(7);
        let mut mcc = vec![(bt_host::rfcomm::mcc::PN << 2) | 0x03, ((pn.len() as u8) << 1) | 1];
        mcc.extend_from_slice(&pn);
        acl(&mut session, &channel(&rfcomm_frame(0, bt_host::rfcomm::frame::UIH, &mcc)), 1_210);
        acl(&mut session, &channel(&rfcomm_frame(3, bt_host::rfcomm::frame::SABM, &[])), 1_220);
        session.out();

        // The service-level connection, then a headset asking for audio twice.
        for (line, now) in [
            (format!("AT+BRSF={HF_WIDEBAND}"), 1_300),
            ("AT+BAC=1,2".to_string(), 1_310),
            ("AT+CIND=?".to_string(), 1_320),
            ("AT+CIND?".to_string(), 1_330),
            ("AT+CMER=3,0,0,1".to_string(), 1_340),
            ("AT+BVRA=1".to_string(), 1_350),
            ("AT+BCC".to_string(), 1_360),
        ] {
            let bytes = format!("{line}\r");
            acl(&mut session, &channel(&rfcomm_frame(3, bt_host::rfcomm::frame::UIH, bytes.as_bytes())), now);
            let out = session.out();
            for packet in &out {
                if packet[0] == hci::PacketType::Command as u8 {
                    let opcode = u16::from_le_bytes([packet[1], packet[2]]);
                    assert_ne!(opcode, hci::opcode(0x01, 0x0028), "no eSCO request: {line}");
                    assert_ne!(opcode, hci::opcode(0x01, 0x0029), "no eSCO accept: {line}");
                }
                assert_ne!(packet[0], 3, "no synchronous data packet: {line}");
            }
        }
        assert!(session.channel_open(), "{:?}", session.lines());
        assert!(session.lines().iter().any(|l| l.contains("asked for the microphone")));
        assert_eq!(session.verdict(), None);
    }

    const HF_WIDEBAND: u16 = 0x01BF;

    #[test]
    fn the_codec_list_reads_as_the_headset_offered_it() {
        let mut codecs = hfp::Codecs::default();
        codecs.insert(1);
        codecs.insert(2);
        assert_eq!(codec_list(codecs), "1,2");
        assert_eq!(codec_name(Codec::Msbc), "mSBC");
    }
}
