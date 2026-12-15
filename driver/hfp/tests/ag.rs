//! The Audio Gateway against scripted hands-free units: a headset shaped like a wideband-capable
//! one (mSBC and CVSD offered), a narrowband-only one, and peers that misbehave in each of the ways
//! the gateway must fence off.

use bt_host::addr::Address;
use bt_host::sco::{AirMode, Complete, LinkType, Voice};
use hfp::{Ag, Asked, Codec, Config, Fault, Out, Refusal, Release, State};

/// The features a headset that can do wideband hands-free claims: EC/NR, three-way, CLI, voice
/// recognition, remote volume, enhanced call status and control, codec negotiation, HF indicators.
const HF_WIDEBAND: u16 = 0x01BF;
/// A headset that claims none of the audio extras, and so no codec negotiation.
const HF_NARROWBAND: u16 = 0x0001;
/// The AG features this gateway claims, in `+BRSF`'s decimal.
const AG_FEATURES: u16 = 0x0304;
const HANDLE: u16 = 0x0041;

struct Peer {
    ag: Ag,
    now: u64,
}

impl Peer {
    fn new() -> Self {
        Peer::new_with(Config::new())
    }

    fn new_with(config: Config) -> Self {
        Peer { ag: Ag::new(config).expect("a gateway"), now: 1_000 }
    }

    /// Sends one command, CR-terminated, split across two calls so the line buffer is exercised.
    fn send(&mut self, line: &str) -> Vec<Out> {
        self.now += 10;
        self.ag.push(line.as_bytes(), self.now).expect("a command line");
        self.ag.push(b"\r", self.now).expect("its terminator");
        self.ag.take()
    }

    fn bind(&mut self, features: u16, bac: Option<&str>) {
        self.send(&format!("AT+BRSF={features}"));
        if let Some(bac) = bac {
            self.send(&format!("AT+BAC={bac}"));
        }
        self.send("AT+CIND=?");
        self.send("AT+CIND?");
        self.send("AT+CMER=3,0,0,1");
    }

    fn audio_up(&mut self, codec: Codec) -> Vec<Out> {
        let mut all = self.send(&format!("AT+BCS={}", codec.id()));
        self.now += 10;
        self.ag.sync_complete(self.now, &complete(HANDLE, codec, 0));
        all.extend(self.ag.take());
        all
    }
}

fn complete(handle: u16, codec: Codec, status: u8) -> Complete {
    Complete {
        status,
        handle,
        peer: Address([1, 2, 3, 4, 5, 6]),
        link_type: LinkType::Esco,
        transmission_interval: 12,
        retransmission_window: 2,
        receive_codec_frame_size: 60,
        transmit_codec_frame_size: 60,
        air_mode: match codec {
            Codec::Cvsd => AirMode::Cvsd,
            Codec::Msbc => AirMode::Transparent,
        },
    }
}

fn text(outs: &[Out]) -> String {
    let mut s = String::new();
    for out in outs {
        if let Out::Reply(bytes) = out {
            s.push_str(core::str::from_utf8(bytes).expect("reply text"));
        }
    }
    s
}

fn is_reply(outs: &[Out], expected: &str) -> bool {
    outs.iter().any(|out| matches!(out, Out::Reply(b) if b.as_slice() == expected.as_bytes()))
}

#[test]
fn a_wideband_headset_binds_and_gives_16_khz_msbc() {
    let mut p = Peer::new();
    let out = p.send(&format!("AT+BRSF={HF_WIDEBAND}"));
    assert_eq!(text(&out), format!("\r\n+BRSF: {AG_FEATURES}\r\n\r\nOK\r\n"));
    assert_eq!(p.ag.state(), State::WaitingBac);
    let out = p.send("AT+BAC=1,2");
    assert_eq!(text(&out), "\r\nOK\r\n");
    assert!(p.ag.codecs_negotiated());
    let out = p.send("AT+CIND=?");
    assert!(text(&out).contains("+CIND: (\"service\",(0-1)),(\"call\",(0-1))"));
    assert!(text(&out).ends_with("\r\nOK\r\n"));
    let out = p.send("AT+CIND?");
    assert_eq!(text(&out), "\r\n+CIND: 1,0,0,5,5,0\r\n\r\nOK\r\n");
    let out = p.send("AT+CMER=3,0,0,1");
    assert_eq!(text(&out), "\r\nOK\r\n");
    assert_eq!(p.ag.state(), State::Ready);
    assert_eq!(p.ag.next_deadline(), None, "a bound connection has no step to finish");

    // The host asks for the microphone. mSBC is chosen because both ends offered it.
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let out = p.ag.take();
    assert!(is_reply(&out, "\r\n+BCS: 2\r\n"));
    assert_eq!(p.ag.state(), State::CodecSetup);
    // Nothing is live yet, and the headset's answer is what makes the request go to the controller.
    assert_eq!(p.ag.audio(), None);

    let out = p.send("AT+BCS=2");
    assert!(is_reply(&out, "\r\nOK\r\n"));
    let [Out::Reply(_), Out::SetupSco(params)] = &out[..] else {
        panic!("the answer, then one request for the link: {out:?}")
    };
    assert_eq!(params.voice, Voice::Transparent);
    assert_eq!((params.transmit_bandwidth, params.receive_bandwidth), (16_000, 16_000));
    assert_eq!(p.ag.state(), State::ScoPending);

    p.now += 10;
    p.ag.sync_complete(p.now, &complete(HANDLE, Codec::Msbc, 0));
    let out = p.ag.take();
    assert_eq!(out, [Out::AudioUp { codec: Codec::Msbc, rate: 16_000 }]);
    let audio = p.ag.audio().expect("a live link");
    assert_eq!((audio.codec, audio.rate, audio.handle), (Codec::Msbc, 16_000, HANDLE));
    assert_eq!(p.ag.state(), State::Audio);
    assert_eq!(p.ag.next_deadline(), Some(p.now + 2_000), "the capture bound");

    // The host ends it: the controller is told to release the link and nothing stays live.
    p.ag.end_audio();
    let out = p.ag.take();
    assert_eq!(out, [Out::ReleaseSco { handle: HANDLE }, Out::AudioDown(Release::HostEnded)]);
    assert_eq!(p.ag.audio(), None);
    assert_eq!(p.ag.state(), State::Ready);
}

#[test]
fn a_headset_without_codec_negotiation_gets_cvsd_at_8_khz() {
    let mut p = Peer::new();
    p.send(&format!("AT+BRSF={HF_NARROWBAND}"));
    // Neither end claimed codec negotiation, so no AT+BAC is expected and the next step is the
    // indicator exchange.
    assert_eq!(p.ag.state(), State::WaitingIndicators);
    p.send("AT+CIND=?");
    p.send("AT+CIND?");
    p.send("AT+CMER=3,0,0,1");
    assert_eq!(p.ag.state(), State::Ready);
    assert!(!p.ag.codecs_negotiated());
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Cvsd));
    let out = p.ag.take();
    assert!(is_reply(&out, "\r\n+BCS: 1\r\n"), "CVSD is declared, not assumed silently: {out:?}");
    let out = p.audio_up(Codec::Cvsd);
    let [Out::Reply(_), Out::SetupSco(params), Out::AudioUp { codec, rate }] = &out[..] else {
        panic!("the answer, the link request, then audio: {out:?}")
    };
    assert_eq!(params.voice, Voice::Cvsd);
    assert_eq!((*codec, *rate), (Codec::Cvsd, 8_000));
}

#[test]
fn a_headset_offering_nothing_this_route_carries_is_refused_rather_than_downgraded() {
    // The route is narrowband-only, as a misconfigured port would be, and the headset offers mSBC.
    let mut config = Config::new();
    config.wideband = false;
    let mut p = Peer::new_with(config);
    p.bind(HF_WIDEBAND, Some("2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Refused(Refusal::NoCodec));
    let out = p.ag.take();
    assert_eq!(out, [Out::Refused(Refusal::NoCodec)], "no +BCS, no link request");
    assert_eq!(p.ag.state(), State::Ready);
    assert_eq!(p.ag.audio(), None);
    // And with the headset offering CVSD instead, the same narrowband route takes it.
    let mut p = Peer::new_with(Config { wideband: false, ..Config::new() });
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Cvsd));
}

#[test]
fn a_headset_answering_with_another_codec_gets_no_link() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.ag.take();
    let out = p.send("AT+BCS=1");
    assert!(is_reply(&out, "\r\nERROR\r\n"), "the exchange fails visibly: {out:?}");
    assert_eq!(out.len(), 2, "and no link is asked for");
    assert!(matches!(out[1], Out::Refused(Refusal::CodecMismatch(1))));
    assert_eq!(p.ag.state(), State::Ready, "the service-level connection stays up");
    assert_eq!(p.ag.audio(), None);
}

#[test]
fn a_link_that_comes_up_with_another_coding_is_released() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.send("AT+BCS=2");
    p.now += 10;
    // The controller answers CVSD: narrowband audio is not the wideband link that was negotiated.
    let mut c = complete(HANDLE, Codec::Msbc, 0);
    c.air_mode = AirMode::Cvsd;
    p.ag.sync_complete(p.now, &c);
    let out = p.ag.take();
    assert_eq!(
        out,
        [Out::ReleaseSco { handle: HANDLE }, Out::Refused(Refusal::WrongAirMode)]
    );
    assert_eq!(p.ag.audio(), None);
    assert_eq!(p.ag.state(), State::Ready);
}

#[test]
fn a_failed_link_is_reported_with_the_controllers_status() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.send("AT+BCS=2");
    p.now += 10;
    // 0x10: connection accept timeout.
    p.ag.sync_complete(p.now, &complete(HANDLE, Codec::Msbc, 0x10));
    let out = p.ag.take();
    assert_eq!(out, [Out::Refused(Refusal::ScoFailed(0x10))]);
    assert_eq!(p.ag.audio(), None);
}

#[test]
fn a_headset_that_never_answers_the_codec_step_is_dropped_to_ready() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    let accepted = p.ag.request_audio(p.now);
    assert_eq!(accepted, Asked::Accepted(Codec::Msbc));
    let _ = p.ag.take();
    let deadline = p.ag.next_deadline().expect("the codec deadline");
    p.ag.tick(deadline - 1);
    assert!(p.ag.take().is_empty(), "not yet");
    p.ag.tick(deadline);
    let out = p.ag.take();
    assert_eq!(out, [Out::Refused(Refusal::CodecTimeout)]);
    assert_eq!(p.ag.state(), State::Ready);
    assert_eq!(p.ag.audio(), None);
}

#[test]
fn a_link_that_never_completes_is_reported_and_leaves_nothing_live() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.send("AT+BCS=2");
    let deadline = p.ag.next_deadline().expect("the link deadline");
    p.ag.tick(deadline);
    assert_eq!(p.ag.take(), [Out::Refused(Refusal::ScoTimeout)]);
    assert_eq!(p.ag.state(), State::Ready);
}

#[test]
fn a_live_microphone_ends_at_its_deadline_and_the_controller_is_told() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.audio_up(Codec::Msbc);
    let deadline = p.ag.next_deadline().expect("the capture bound");
    p.ag.tick(deadline - 1);
    assert!(p.ag.take().is_empty());
    p.ag.tick(deadline);
    assert_eq!(
        p.ag.take(),
        [Out::ReleaseSco { handle: HANDLE }, Out::AudioDown(Release::Timeout)]
    );
    assert_eq!(p.ag.audio(), None);
    assert_eq!(p.ag.state(), State::Ready, "the headset can be asked again");
}

#[test]
fn a_headset_request_is_only_a_request() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    let out = p.send("AT+BVRA=1");
    assert!(is_reply(&out, "\r\nOK\r\n"));
    assert_eq!(out, [Out::Reply(b"\r\nOK\r\n".to_vec()), Out::HeadsetWantsAudio]);
    assert_eq!(p.ag.state(), State::Ready, "nothing starts by itself");
    assert_eq!(p.ag.audio(), None);
    let out = p.send("AT+BCC");
    assert_eq!(out, [Out::Reply(b"\r\nOK\r\n".to_vec()), Out::HeadsetWantsAudio]);
    assert_eq!(p.ag.state(), State::Ready);
    // A stop request from a headset that never started is answered and changes nothing.
    assert!(is_reply(&p.send("AT+BVRA=0"), "\r\nOK\r\n"));
    assert_eq!(p.ag.state(), State::Ready);
}

#[test]
fn a_headset_that_stops_voice_recognition_stops_a_live_link() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.audio_up(Codec::Msbc);
    // The gateway has to be in a state where AT+BVRA is served: a live link serves it.
    // Nothing here claims the headset asked; the host asked, and the headset says stop.
    let out = p.send("AT+BVRA=0");
    assert_eq!(
        out,
        [
            Out::Reply(b"\r\nOK\r\n".to_vec()),
            Out::ReleaseSco { handle: HANDLE },
            Out::AudioDown(Release::HeadsetEnded),
        ]
    );
    assert_eq!(p.ag.audio(), None);
    assert_eq!(p.ag.state(), State::Ready);
}

#[test]
fn asking_before_the_connection_is_up_is_refused() {
    let mut p = Peer::new();
    assert_eq!(p.ag.request_audio(p.now), Asked::Refused(Refusal::NotReady));
    let out = p.ag.take();
    assert_eq!(out, [Out::Refused(Refusal::NotReady)]);
    // Half way through the connection is still not up.
    p.send(&format!("AT+BRSF={HF_WIDEBAND}"));
    p.send("AT+BAC=1,2");
    p.send("AT+CIND=?");
    p.send("AT+CIND?");
    assert_eq!(p.ag.request_audio(p.now), Asked::Refused(Refusal::NotReady));
    assert!(p.ag.take().iter().all(|out| !matches!(out, Out::SetupSco(_))));
}

#[test]
fn a_cancelled_setup_releases_the_link_when_it_completes() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.send("AT+BCS=2");
    p.ag.end_audio();
    let before = p.ag.take();
    assert!(before.is_empty(), "nothing to send: the request is already out");
    p.now += 10;
    p.ag.sync_complete(p.now, &complete(HANDLE, Codec::Msbc, 0));
    assert_eq!(
        p.ag.take(),
        [Out::ReleaseSco { handle: HANDLE }, Out::AudioDown(Release::Cancelled)]
    );
    assert_eq!(p.ag.audio(), None);
}

#[test]
fn a_peer_that_goes_away_mid_audio_ends_the_link_and_the_connection() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.audio_up(Codec::Msbc);
    p.ag.peer_gone();
    assert_eq!(p.ag.take(), [Out::AudioDown(Release::PeerGone)]);
    assert_eq!(p.ag.audio(), None);
    assert_eq!(p.ag.state(), State::Down);
    assert_eq!(p.ag.push(b"AT+BRSF=1\r", p.now), Err(hfp::Error::InvalidState));
}

#[test]
fn a_connection_that_stalls_in_its_first_step_fails_closed() {
    let mut p = Peer::new();
    let deadline = p.ag.next_deadline();
    assert_eq!(deadline, None, "no deadline runs before the headset says anything");
    p.send(&format!("AT+BRSF={HF_WIDEBAND}"));
    let deadline = p.ag.next_deadline().expect("the connection deadline");
    p.ag.tick(deadline);
    assert_eq!(p.ag.take(), [Out::Fault(Fault::SlcTimeout)]);
    assert_eq!(p.ag.state(), State::Down);
    assert_eq!(p.ag.fault(), Some(Fault::SlcTimeout));
}

#[test]
fn an_over_long_line_fails_closed_but_a_strange_command_does_not() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    // A command this gateway does not serve is answered and the connection stays.
    for line in ["AT+CHUP", "AT+XAPL=ABCD-1234-0100,10", "AT+IPHONEACCEV=2,1,0,2,0", "AT+CLIP=1"] {
        let out = p.send(line);
        assert!(is_reply(&out, "\r\nERROR\r\n"), "{line}: {out:?}");
        assert_eq!(p.ag.state(), State::Ready, "{line}");
    }
    // A line over the bound is not a command at all: the connection falls.
    let long = "A".repeat(hfp::at::MAX_LINE);
    assert_eq!(p.ag.push(long.as_bytes(), p.now), Ok(()));
    assert_eq!(p.ag.push(b"\r", p.now), Ok(()), "the line is exactly at the bound");
    let _ = p.ag.take();
    let too_long = "A".repeat(hfp::at::MAX_LINE + 1);
    assert_eq!(p.ag.push(too_long.as_bytes(), p.now), Err(hfp::Error::Malformed));
    assert_eq!(p.ag.take(), [Out::Fault(Fault::LineTooLong)]);
    assert_eq!(p.ag.state(), State::Down);
    assert_eq!(p.ag.push(b"\r", p.now), Err(hfp::Error::InvalidState));
}

#[test]
fn a_command_out_of_its_step_is_answered_with_error_and_the_step_stays() {
    let mut p = Peer::new();
    p.send(&format!("AT+BRSF={HF_WIDEBAND}"));
    // AT+BAC is expected here; AT+CIND? is not yet.
    let out = p.send("AT+CIND?");
    assert!(is_reply(&out, "\r\nERROR\r\n"));
    assert_eq!(p.ag.state(), State::WaitingBac);
    // CMER with the wrong arguments leaves the step where it was.
    p.send("AT+BAC=1,2");
    p.send("AT+CIND=?");
    p.send("AT+CIND?");
    let out = p.send("AT+CMER=2,0,0,1");
    assert!(is_reply(&out, "\r\nERROR\r\n"));
    assert_eq!(p.ag.state(), State::WaitingCmer);
    assert_eq!(p.send("AT+CMER=3,0,0,1").len(), 1);
    assert_eq!(p.ag.state(), State::Ready);
}

#[test]
fn a_link_nobody_asked_for_is_released() {
    let mut p = Peer::new();
    p.bind(HF_WIDEBAND, Some("1,2"));
    p.now += 10;
    p.ag.sync_complete(p.now, &complete(HANDLE, Codec::Msbc, 0));
    assert_eq!(p.ag.take(), [Out::ReleaseSco { handle: HANDLE }]);
    assert_eq!(p.ag.audio(), None);
}

#[test]
fn airpods_vendor_bac_codecs_and_post_slc_setup_commands_succeed() {
    let mut p = Peer::new_with(Config { wideband: false, ..Config::new() });
    p.bind(HF_WIDEBAND, Some("1,2,128,256"));
    assert_eq!(p.ag.state(), State::Ready);
    for cmd in ["AT+VGS=10", "AT+VGM=8", "AT+BIA=0,1,1,0,0,0", "AT+NREC=0"] {
        let out = p.send(cmd);
        assert!(is_reply(&out, "\r\nOK\r\n"), "{cmd}: {out:?}");
        assert_eq!(p.ag.state(), State::Ready, "{cmd}");
    }
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Cvsd));
}

#[test]
fn the_configuration_bounds_are_checked() {
    for bad in [
        Config { slc_timeout_ms: 0, ..Config::new() },
        Config { codec_timeout_ms: 0, ..Config::new() },
        Config { sco_timeout_ms: 0, ..Config::new() },
        Config { audio_max_ms: 0, ..Config::new() },
        Config { audio_max_ms: hfp::ag::MAX_TIMEOUT_MS + 1, ..Config::new() },
    ] {
        assert_eq!(Ag::new(bad).err(), Some(hfp::Error::InvalidParameter));
    }
    assert!(Ag::new(Config::new()).is_ok());
}

#[test]
fn keep_audio_alive_extends_active_audio_deadline() {
    let mut p = Peer::new_with(Config { audio_max_ms: 2_000, ..Config::new() });
    p.bind(HF_WIDEBAND, Some("1,2"));
    assert!(!p.ag.keep_audio_alive(p.now));
    assert_eq!(p.ag.request_audio(p.now), Asked::Accepted(Codec::Msbc));
    let _ = p.ag.take();
    let _ = p.send("AT+BCS=2");
    p.now += 100;
    p.ag.sync_complete(p.now, &complete(HANDLE, Codec::Msbc, 0));
    let _ = p.ag.take();
    assert_eq!(p.ag.state(), State::Audio);

    // Renewing every 1 s keeps the link alive past the original 2 s window.
    p.now += 1_500;
    assert!(p.ag.keep_audio_alive(p.now));
    p.now += 1_000;
    p.ag.tick(p.now);
    assert_eq!(p.ag.state(), State::Audio);
    assert!(p.ag.take().is_empty());
}
