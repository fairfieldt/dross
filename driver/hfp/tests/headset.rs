//! One headset end to end, against a scripted hands-free unit and a capture backend that records
//! what it was asked to do. No radio, no ADSP, no microphone.

use bt_host::addr::Address;
use bt_host::classic::{Config as LinkConfig, Failure};
use bt_host::hci::{self, Boundary, PacketType};
use bt_host::rfcomm;
use bt_host::sco::{self, AirMode};

use hfp::features::Codec;
use hfp::headset::{Action, Backend, Config, Ended, Event, Headset, State};
use hfp::{ag, Asked};

const HANDLE: u16 = 0x000B;
const SCO_HANDLE: u16 = 0x0012;
const PEER: Address = Address([0x66, 0x55, 0x44, 0x33, 0x22, 0xC1]);
const KEY: [u8; 16] = [0xA5; 16];
const FEATURES: u16 = 0x0304;
const HF_WIDEBAND: u16 = 0x01BF;
const DLCI: u8 = 3;
/// The headset's own L2CAP channel identifier for RFCOMM.
const RFCOMM_CID: u16 = 0x0041;
/// The channel this side answered with, which is where the replies go.
const LOCAL_CID: u16 = 0x0040;
const SETUP_SYNC: u16 = hci::opcode(0x01, 0x0028);

/// A capture backend that records the plan and serves whatever samples it was given.
struct Fake {
    opened: Vec<hfp::route::Capture>,
    closes: u32,
    /// Whether the stop is acknowledged.
    stop_acknowledged: bool,
    /// Whether the port can be opened at all.
    can_open: bool,
    samples: Vec<i16>,
}

impl Fake {
    fn new() -> Self {
        Fake { opened: Vec::new(), closes: 0, stop_acknowledged: true, can_open: true, samples: Vec::new() }
    }

    fn refusing() -> Self {
        Fake { can_open: false, ..Fake::new() }
    }
}

impl Backend for Fake {
    fn open(&mut self, plan: hfp::route::Capture) -> bool {
        if !self.can_open {
            return false;
        }
        self.opened.push(plan);
        true
    }

    fn read(&mut self, out: &mut [i16]) -> usize {
        let n = self.samples.len().min(out.len());
        out[..n].copy_from_slice(&self.samples[..n]);
        self.samples.drain(..n);
        n
    }

    fn close(&mut self) -> bool {
        self.closes += 1;
        self.stop_acknowledged
    }
}

fn headset_with(backend: Fake, audio: bool) -> Headset<Fake> {
    headset_full(backend, audio, audio)
}

/// A headset with the platform's audio path and the caller's cutoff set independently.
fn headset_full(backend: Fake, audio: bool, cutoff: bool) -> Headset<Fake> {
    let mut config = Config::new(LinkConfig::new(PEER, bt_host::classic::Admission::Bond(KEY), FEATURES), ag::Config::new());
    config.audio = audio;
    config.cutoff = cutoff;
    Headset::new(config, backend).expect("a headset")
}

fn headset(backend: Fake) -> Headset<Fake> {
    headset_with(backend, true)
}

fn event(code: u8, params: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + params.len());
    out.push(code);
    out.push(params.len() as u8);
    out.extend_from_slice(params);
    out
}

fn connection_complete() -> Vec<u8> {
    let mut p = vec![0x00];
    p.extend_from_slice(&HANDLE.to_le_bytes());
    p.extend_from_slice(&PEER.0);
    p.push(0x01); // ACL
    p.push(0);
    event(hci::event_code::CONNECTION_COMPLETE, &p)
}

fn authentication_complete(status: u8) -> Vec<u8> {
    let mut p = vec![status];
    p.extend_from_slice(&HANDLE.to_le_bytes());
    event(hci::event_code::AUTHENTICATION_COMPLETE, &p)
}

fn disconnection_complete() -> Vec<u8> {
    let mut p = vec![0x00];
    p.extend_from_slice(&HANDLE.to_le_bytes());
    p.push(0x13);
    event(hci::event_code::DISCONNECTION_COMPLETE, &p)
}

fn sync_complete(codec: Codec, status: u8, air: AirMode) -> Vec<u8> {
    let mut p = vec![status];
    p.extend_from_slice(&SCO_HANDLE.to_le_bytes());
    p.extend_from_slice(&PEER.0);
    p.push(0x02); // eSCO
    p.push(12);
    p.push(2);
    p.extend_from_slice(&60u16.to_le_bytes());
    p.extend_from_slice(&60u16.to_le_bytes());
    p.push(air as u8);
    let _ = codec;
    event(sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE, &p)
}

fn l2cap(cid: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    frame.extend_from_slice(&cid.to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn signalling(code: u8, identifier: u8, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(4 + data.len());
    payload.push(code);
    payload.push(identifier);
    payload.extend_from_slice(&(data.len() as u16).to_le_bytes());
    payload.extend_from_slice(data);
    l2cap(0x0001, &payload)
}

/// Credit for frames the headset has taken, as a headset returns them.
fn credits(headset: &mut Headset<Fake>, count: u8, now: u64) {
    feed_acl(headset, &at(&rfcomm::encode(DLCI, true, true, rfcomm::frame::UIH, &[count])), now);
}

/// An RFCOMM frame from the headset on its AT channel.
fn at(frame: &[u8]) -> Vec<u8> {
    l2cap(LOCAL_CID, frame)
}

#[derive(Default)]
struct Taken {
    commands: Vec<(u16, Vec<u8>)>,
    frames: Vec<(u16, Vec<u8>)>,
    events: Vec<Event>,
}

fn take(headset: &mut Headset<Fake>) -> Taken {
    let mut taken = Taken::default();
    let mut acl = Vec::new();
    for action in headset.take() {
        match action {
            Action::Packet(packet) => match packet[0] {
                x if x == PacketType::Command as u8 => {
                    taken.commands.push((u16::from_le_bytes([packet[1], packet[2]]), packet[4..].to_vec()));
                }
                x if x == PacketType::Acl as u8 => {
                    let (_, data) = hci::parse_acl(&packet[1..]).expect("an ACL packet");
                    acl.extend_from_slice(data);
                    let total = 4 + u16::from_le_bytes([acl[0], acl[1]]) as usize;
                    if acl.len() == total {
                        taken.frames.push((u16::from_le_bytes([acl[2], acl[3]]), acl[4..].to_vec()));
                        acl.clear();
                    }
                }
                other => panic!("unexpected packet type {other:#x}"),
            },
            Action::Event(event) => taken.events.push(event),
        }
    }
    taken
}

impl Taken {
    fn has(&self, wanted: &Event) -> bool {
        self.events.iter().any(|e| e == wanted)
    }

    fn setup_sync(&self) -> Option<&Vec<u8>> {
        self.commands.iter().find(|(op, _)| *op == SETUP_SYNC).map(|(_, p)| p)
    }
}

fn feed_event(headset: &mut Headset<Fake>, packet: &[u8], now: u64) {
    let event = hci::Event::parse(packet).expect("a well-formed event");
    headset.hci(&event, now);
}

fn feed_acl(headset: &mut Headset<Fake>, frame: &[u8], now: u64) {
    let packet = hci::encode_acl(HANDLE, Boundary::FirstFlushable, frame);
    let (header, data) = hci::parse_acl(&packet).expect("our own packet");
    headset.acl(header.handle, header.boundary, data, now).expect("a frame");
}

/// The headset's multiplexer commands: `<type, length, body>`.
fn mcc(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut payload = vec![(kind << 2) | 0x03, ((body.len() as u8) << 1) | 1];
    payload.extend_from_slice(body);
    rfcomm::encode(0, false, false, rfcomm::frame::UIH, &payload)
}

/// Brings a headset to `Ready`: page, key, authentication, the RFCOMM channel and the
/// service-level connection, as a wideband headset would drive it.
fn ready(backend: Fake) -> Headset<Fake> {
    ready_with(backend, true)
}

/// The same, with or without an audio path on this platform.
fn ready_with(backend: Fake, audio: bool) -> Headset<Fake> {
    ready_full(backend, audio, audio)
}

/// The same, with the audio path and the cutoff set independently.
fn ready_full(backend: Fake, audio: bool, cutoff: bool) -> Headset<Fake> {
    let mut headset = headset_full(backend, audio, cutoff);
    headset.connect(1_000).expect("a page");
    let taken = take(&mut headset);
    assert_eq!(taken.commands[0].0, hci::op::CREATE_CONNECTION);
    feed_event(&mut headset, &connection_complete(), 1_010);
    feed_event(&mut headset, &event(hci::event_code::LINK_KEY_REQUEST, &PEER.0), 1_020);
    take(&mut headset);
    feed_event(&mut headset, &authentication_complete(0), 1_030);
    assert!(take(&mut headset).has(&Event::Ready));

    // The RFCOMM L2CAP channel: the connection, then both configurations.
    let mut request = Vec::new();
    request.extend_from_slice(&0x0003u16.to_le_bytes());
    request.extend_from_slice(&RFCOMM_CID.to_le_bytes());
    feed_acl(&mut headset, &signalling(0x02, 0x01, &request), 1_100);
    let taken = take(&mut headset);
    assert_eq!(taken.frames[0].0, 0x0001, "a signalling frame");
    let mut options = vec![0x01, 2];
    options.extend_from_slice(&672u16.to_le_bytes());
    let mut configure = Vec::new();
    configure.extend_from_slice(&LOCAL_CID.to_le_bytes());
    configure.extend_from_slice(&0u16.to_le_bytes());
    configure.extend_from_slice(&options);
    feed_acl(&mut headset, &signalling(0x04, 0x02, &configure), 1_110);
    take(&mut headset);
    let mut configured = Vec::new();
    configured.extend_from_slice(&LOCAL_CID.to_le_bytes());
    configured.extend_from_slice(&0u16.to_le_bytes());
    configured.extend_from_slice(&0u16.to_le_bytes());
    feed_acl(&mut headset, &signalling(0x05, 0x03, &configured), 1_120);
    take(&mut headset);

    // RFCOMM: the multiplexer, the channel's frame size and credits, then the channel itself,
    // which is where the AT channel opens.
    feed_acl(&mut headset, &at(&rfcomm::encode(0, true, true, rfcomm::frame::SABM, &[])), 1_200);
    take(&mut headset);
    let mut pn = vec![DLCI, 0xF0, 0, 0];
    pn.extend_from_slice(&127u16.to_le_bytes());
    pn.push(0);
    pn.push(7);
    feed_acl(&mut headset, &at(&mcc(rfcomm::mcc::PN, &pn)), 1_210);
    take(&mut headset);
    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, true, rfcomm::frame::SABM, &[])), 1_220);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::ChannelOpen), "{:?}", taken.events);
    feed_acl(&mut headset, &at(&mcc(rfcomm::mcc::MSC, &[DLCI, 0x8C])), 1_230);
    take(&mut headset);
    // The initial credits the headset granted are spent by the service-level connection's replies;
    // it returns them as it takes each frame.
    credits(&mut headset, 7, 1_240);
    take(&mut headset);

    // The service-level connection, as a wideband headset runs it.
    for (line, now) in [
        (format!("AT+BRSF={HF_WIDEBAND}"), 1_300),
        ("AT+BAC=1,2".to_string(), 1_310),
        ("AT+CIND=?".to_string(), 1_320),
        ("AT+CIND?".to_string(), 1_330),
        ("AT+CMER=3,0,0,1".to_string(), 1_340),
    ] {
        let bytes = format!("{line}\r");
        feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, bytes.as_bytes())), now);
        take(&mut headset);
        // A headset returns the credit for each frame it takes.
        credits(&mut headset, 4, now + 1);
        take(&mut headset);
    }
    headset
}

/// Asks, has the headset answer, and brings the eSCO link up wideband: the capture window opens.
fn listening(backend: Fake) -> Headset<Fake> {
    let mut headset = ready(backend);
    assert_eq!(headset.listen(1_400), Asked::Accepted(Codec::Msbc));
    take(&mut headset);
    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, b"AT+BCS=2\r")), 1_410);
    take(&mut headset);
    feed_event(&mut headset, &sync_complete(Codec::Msbc, 0, AirMode::Transparent), 1_420);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Listening { codec: Codec::Msbc, rate: 16_000 }), "{:?}", taken.events);
    headset
}

#[test]
fn a_wideband_headset_gives_16_khz_until_its_window_ends() {
    let mut headset = ready(Fake::new());
    assert_eq!(headset.state(), State::Ready);
    assert_eq!(headset.audio(), None);
    // The host asks: +BCS goes out, and no link request does until the headset answers it.
    assert_eq!(headset.listen(1_400), Asked::Accepted(Codec::Msbc));
    let taken = take(&mut headset);
    assert!(taken.frames.iter().any(|(_, f)| f.windows(7).any(|w| w == b"+BCS: 2")));
    assert!(taken.setup_sync().is_none(), "nothing is set up before the headset agrees the codec");

    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, b"AT+BCS=2\r")), 1_410);
    let taken = take(&mut headset);
    let setup = taken.setup_sync().expect("the eSCO request");
    assert_eq!(u16::from_le_bytes([setup[12], setup[13]]), 0x0063, "transparent, 16 kHz");
    assert_eq!(u16::from_le_bytes([setup[0], setup[1]]), HANDLE, "on the ACL link");

    feed_event(&mut headset, &sync_complete(Codec::Msbc, 0, AirMode::Transparent), 1_420);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Listening { codec: Codec::Msbc, rate: 16_000 }), "{:?}", taken.events);
    assert_eq!(headset.state(), State::Listening);
    let selection = headset.selection().expect("the headset is the selected input");
    assert_eq!((selection.codec, selection.rate), (Some(Codec::Msbc), 16_000));
    assert_eq!(headset.audio().map(|a| a.codec), Some(Codec::Msbc));

    // At the window's end the port closes, the eSCO link is released and the selection ends.
    let deadline = headset.next_deadline().expect("the capture bound");
    headset.tick(deadline);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Ended(Ended::Timeout)), "{:?}", taken.events);
    assert!(
        taken.commands.iter().any(|(op, p)| *op == hci::op::DISCONNECT && u16::from_le_bytes([p[0], p[1]]) == SCO_HANDLE),
        "{:?}",
        taken.commands
    );
    assert_eq!(headset.state(), State::Ready);
    assert_eq!(headset.selection(), None);
    assert_eq!(headset.audio(), None);
}

#[test]
fn samples_reach_the_caller_in_one_block() {
    let mut backend = Fake::new();
    backend.samples = (0..640).map(|i| i as i16).collect();
    let mut headset = listening(backend);
    headset.tick(1_430);
    let taken = take(&mut headset);
    let frames = taken
        .events
        .iter()
        .find_map(|e| match e {
            Event::Frames(f) => Some(f.clone()),
            _ => None,
        })
        .expect("the samples");
    assert_eq!(frames.len(), 640);
    assert_eq!((frames[0], frames[639]), (0, 639));
    assert_eq!(headset.state(), State::Listening);
}

#[test]
fn a_backend_that_cannot_open_releases_the_link_and_claims_nothing() {
    let mut headset = ready(Fake::refusing());
    assert_eq!(headset.listen(1_400), Asked::Accepted(Codec::Msbc));
    take(&mut headset);
    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, b"AT+BCS=2\r")), 1_410);
    take(&mut headset);
    feed_event(&mut headset, &sync_complete(Codec::Msbc, 0, AirMode::Transparent), 1_420);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::CaptureRefused), "{:?}", taken.events);
    assert!(!taken.events.iter().any(|e| matches!(e, Event::Listening { .. })));
    assert!(
        taken.commands.iter().any(|(op, p)| *op == hci::op::DISCONNECT && u16::from_le_bytes([p[0], p[1]]) == SCO_HANDLE),
        "the eSCO link is released"
    );
    assert_eq!(headset.state(), State::Ready);
    assert_eq!(headset.selection(), None);
}

#[test]
fn a_headset_request_is_never_audio_by_itself() {
    let mut headset = ready(Fake::new());
    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, b"AT+BVRA=1\r")), 1_400);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::HeadsetWantsAudio), "{:?}", taken.events);
    assert!(taken.setup_sync().is_none(), "no link request");
    assert_eq!(headset.state(), State::Ready);
    assert_eq!(headset.selection(), None);
}

#[test]
fn the_link_going_away_ends_the_capture_first() {
    let mut headset = listening(Fake::new());
    feed_event(&mut headset, &disconnection_complete(), 1_500);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Ended(Ended::LinkGone)), "{:?}", taken.events);
    assert!(taken.has(&Event::Down(Failure::PeerGone)));
    assert_eq!(headset.state(), State::Down(Failure::PeerGone));
    assert_eq!(headset.selection(), None);
}

#[test]
fn a_stop_that_is_not_acknowledged_is_not_a_quiet_end() {
    let mut backend = Fake::new();
    backend.stop_acknowledged = false;
    let mut headset = listening(backend);
    headset.stop(1_500);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Ended(Ended::BackendFailed)), "{:?}", taken.events);
    assert_eq!(headset.state(), State::Ready);
    assert_eq!(headset.selection(), None);
}

#[test]
fn a_link_that_comes_up_narrowband_when_wideband_was_agreed_is_refused() {
    let mut headset = ready(Fake::new());
    assert_eq!(headset.listen(1_400), Asked::Accepted(Codec::Msbc));
    take(&mut headset);
    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, b"AT+BCS=2\r")), 1_410);
    take(&mut headset);
    feed_event(&mut headset, &sync_complete(Codec::Msbc, 0, AirMode::Cvsd), 1_420);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Refused(ag::Refusal::WrongAirMode)), "{:?}", taken.events);
    assert!(!taken.events.iter().any(|e| matches!(e, Event::Listening { .. })));
    assert_eq!(headset.state(), State::Ready);
}

#[test]
fn a_link_that_never_authenticates_fails_closed() {
    let mut headset = headset(Fake::new());
    headset.connect(1_000).expect("a page");
    take(&mut headset);
    feed_event(&mut headset, &connection_complete(), 1_010);
    take(&mut headset);
    let deadline = headset.next_deadline().expect("the authentication bound");
    headset.tick(deadline);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Down(Failure::Timeout("authentication"))), "{:?}", taken.events);
    assert_eq!(headset.state(), State::Down(Failure::Timeout("authentication")));
    assert_eq!(headset.listen(deadline), Asked::Refused(ag::Refusal::NotReady));
}

#[test]
fn a_platform_with_no_audio_path_neither_asks_for_voice_nor_uses_a_link_it_is_offered() {
    // The control-only case: the microphone cannot be asked for at all, and the request never
    // reaches the controller.
    let mut headset = ready_with(Fake::new(), false);
    assert_eq!(headset.listen(1_400), Asked::Refused(ag::Refusal::AudioDisabled));
    let taken = take(&mut headset);
    assert!(taken.setup_sync().is_none(), "no request for a synchronous link");
    assert!(!taken.commands.iter().any(|(op, _)| *op == SETUP_SYNC), "{:?}", taken.commands);

    // A synchronous link the controller reports anyway is released, and nothing is captured.
    let mut headset = headset_with(Fake::new(), false);
    headset.connect(1_000).expect("a page");
    feed_event(&mut headset, &connection_complete(), 1_010);
    feed_event(&mut headset, &authentication_complete(0), 1_020);
    take(&mut headset);
    feed_event(&mut headset, &sync_complete(Codec::Msbc, 0, AirMode::Transparent), 1_030);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Refused(ag::Refusal::AudioDisabled)), "{:?}", taken.events);
    assert!(!taken.events.iter().any(|e| matches!(e, Event::Listening { .. })));
    assert!(
        taken.commands.iter().any(|(op, p)| *op == hci::op::DISCONNECT && u16::from_le_bytes([p[0], p[1]]) == SCO_HANDLE),
        "the unsolicited link is released: {:?}",
        taken.commands
    );
}

#[test]
fn an_unsolicited_synchronous_link_on_an_audio_path_is_released_too() {
    // A platform with an audio path still does not use a link nobody asked for.
    let mut headset = listening(Fake::new());
    assert_eq!(headset.state(), State::Listening);
    // A second, different handle arrives out of the blue.
    let mut extra = sync_complete(Codec::Msbc, 0, AirMode::Transparent);
    extra[2] = 0x13; // handle 0x0013 instead of 0x0012
    feed_event(&mut headset, &extra, 1_500);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::Refused(ag::Refusal::AudioDisabled)), "{:?}", taken.events);
    assert_eq!(headset.state(), State::Listening, "the live link is untouched");
}

#[test]
fn a_capture_without_the_cutoff_is_refused_before_anything_opens() {
    // The platform has an audio path but the caller does not hold the cutoff: the window refuses,
    // releases the eSCO link, and the backend is never asked to open.
    let mut headset = ready_full(Fake::new(), true, false);
    assert_eq!(headset.listen(1_400), Asked::Accepted(Codec::Msbc));
    take(&mut headset);
    feed_acl(&mut headset, &at(&rfcomm::encode(DLCI, true, false, rfcomm::frame::UIH, b"AT+BCS=2\r")), 1_410);
    take(&mut headset);
    feed_event(&mut headset, &sync_complete(Codec::Msbc, 0, AirMode::Transparent), 1_420);
    let taken = take(&mut headset);
    assert!(taken.has(&Event::CaptureRefused), "{:?}", taken.events);
    assert!(!taken.events.iter().any(|e| matches!(e, Event::Listening { .. })));
    assert!(
        taken.commands.iter().any(|(op, p)| *op == hci::op::DISCONNECT && u16::from_le_bytes([p[0], p[1]]) == SCO_HANDLE),
        "the eSCO link is released: {:?}",
        taken.commands
    );
    assert_eq!(headset.state(), State::Ready);
    assert_eq!(headset.selection(), None);
}
