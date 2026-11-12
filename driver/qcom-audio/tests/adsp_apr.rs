//! The ADSP APR probe against a simulated ADSP GLINK peer on fake SMEM.
#[path = "support/adsp_peer.rs"]
mod peer;
use peer::*;
use qcom_audio::{
    Error,
    adsp_apr::{INTENT_WAIT_US, LATE_US, Probe, Stage},
    adsp_glink::Edge,
    q6core,
};
/// Poll as the kernel does: look up the FIFO, step, let the peer run.
fn run(s: Script, budget_us: u64) -> (Probe, Peer, World, u64, qcom_audio::Result<u32>) {
    let mut w = world(&s);
    let mut edge = Edge::new(DESC, TX).unwrap();
    edge.activate(&mut w).unwrap();
    let mut probe = Probe::new(edge, 0, budget_us).unwrap();
    let mut peer = Peer::new(s);
    let mut now = 0;
    loop {
        if probe.needs_rx() && now >= s.fifo_at {
            assert_eq!(probe.stage(), Stage::RxFifo);
            probe.attach_rx(RX, s.rx_bytes).unwrap();
        }
        match probe.step(&mut w, now) {
            Ok(Some(state)) => return (probe, peer, w, now, Ok(state)),
            Ok(None) => {}
            Err(e) => return (probe, peer, w, now, Err(e)),
        }
        peer.run(&mut w, now);
        now += STEP_US;
        assert!(now < 20_000_000, "probe not bounded");
    }
}
#[test]
fn version_open_intents_and_one_get_state_return_the_raw_state() {
    let (probe, peer, w, now, result) = run(Script::default(), 6_000_000);
    assert_eq!(result, Ok(1));
    assert_eq!(probe.stage(), Stage::Done);
    let o = probe.observed();
    assert_eq!(o.state, Some(1));
    assert_eq!(probe.features(), Some(1));
    assert!(o.apr_remote_open);
    assert_eq!(o.channel_count, 2);
    assert_eq!(&o.channels[0][..21], b"fastrpcglink-apps-dsp");
    assert_eq!(&o.channels[1][..10], b"glink_ssr\0");
    assert_eq!(o.remote_version, Some((1, 1)));
    let reply = o.reply.unwrap();
    assert_eq!(reply.len, 24);
    assert_eq!(&reply.bytes()[16..24], &[0x0d, 0x29, 1, 0, 1, 0, 0, 0]);
    assert_eq!(o.data.unwrap().bytes(), reply.bytes());
    assert_eq!(o.packets, 1);
    // The R11 OPEN, then 20 x 512 intents (apr_tal_rx_intents_config), then
    // exactly one 20-byte GET_STATE on the ADSP's intent.
    assert_eq!(peer.host_intent_count, 20);
    assert!(peer.host_intents.iter().all(|&(size, _)| size == 512));
    let (request, _) = peer.request.clone().unwrap();
    assert_eq!(request, [0x50, 2, 20, 0, 3, 5, 0, 0, 3, 4, 0, 0, 1, 0, 0, 0, 0x0c, 0x29, 1, 0]);
    assert_eq!(peer.seen.iter().filter(|&&c| c == 9).count(), 1);
    // The reply's intent was returned with RX_DONE(_W_REUSE).
    let mut w = w;
    let mut peer = peer;
    let _ = peer.host_frames(&mut w);
    assert!(now < 20_000, "took {now} us");
    assert!(w.kicks > 3);
    assert_eq!(peer.seen.iter().filter(|&&c| c == 4).count(), 1);
}
#[test]
fn rx_done_follows_the_reply() {
    let (mut probe, mut peer, mut w, now, result) = run(Script::default(), 6_000_000);
    assert_eq!(result, Ok(1));
    // The probe already queued RX_DONE for the reply; one more step publishes it.
    assert_eq!(probe.step(&mut w, now + STEP_US), Ok(Some(1)));
    assert_eq!(peer.host_rx_done, 0);
    peer.run(&mut w, now + STEP_US);
    assert_eq!(peer.host_rx_done, 1);
}
#[test]
fn late_fifo_small_fifo_and_many_channels_still_complete() {
    let s = Script { fifo_at: 300_000, rx_bytes: 1024, others: 30, ..Script::default() };
    let (probe, _, _, now, result) = run(s, 6_000_000);
    assert_eq!(result, Ok(1));
    assert!(now >= 300_000);
    assert_eq!(probe.observed().channel_count, 30);
    assert_eq!(probe.edge().rx(), Some((RX, 1024)));
}
#[test]
fn missing_peer_steps_time_out_at_the_open_bound_with_their_stage() {
    for (s, stage) in [
        (Script { fifo_at: u64::MAX, ..Script::default() }, Stage::RxFifo),
        (Script { version: false, ..Script::default() }, Stage::Version),
        (Script { open: false, ..Script::default() }, Stage::Channel),
    ] {
        let (probe, _, _, now, result) = run(s, 6_000_000);
        assert_eq!(result, Err(Error::Timeout));
        assert_eq!(probe.stage(), stage);
        assert!((5_000_000..5_001_000).contains(&now), "{stage:?} at {now}");
        assert_eq!(probe.observed().sent_at, None);
    }
    // The outer deadline ends it earlier.
    let (probe, _, _, now, result) = run(Script { version: false, ..Script::default() }, 2_000_000);
    assert_eq!((result, probe.stage()), (Err(Error::Timeout), Stage::Version));
    assert!((2_000_000..2_001_000).contains(&now));
}
#[test]
fn without_remote_intents_it_waits_then_requests_one() {
    let (probe, peer, _, _, result) = run(Script { intents: false, ..Script::default() }, 6_000_000);
    assert_eq!(result, Ok(1));
    let o = probe.observed();
    assert!(o.sent_at.unwrap() - o.open_at.unwrap() >= INTENT_WAIT_US);
    assert_eq!(peer.seen.iter().filter(|&&c| c == 7).count(), 1);
}
#[test]
fn no_reply_fails_after_100_ms_plus_the_late_window() {
    let (probe, _, _, _, result) = run(Script { reply: Reply::Never, ..Script::default() }, 6_000_000);
    assert_eq!(result, Err(Error::Timeout));
    let o = probe.observed();
    assert_eq!(probe.stage(), Stage::Reply);
    let sent = o.sent_at.unwrap();
    let timeout = o.timeout_at.unwrap();
    assert!((q6core::TIMEOUT_US..q6core::TIMEOUT_US + 1_000).contains(&(timeout - sent)));
    assert!(o.reply.is_none());
}
#[test]
fn a_late_reply_is_kept_for_the_console_but_still_fails() {
    let (probe, _, _, _, result) = run(Script { reply: Reply::Late(250_000), ..Script::default() }, 6_000_000);
    assert_eq!(result, Err(Error::Timeout));
    let o = probe.observed();
    let reply = o.reply.unwrap();
    assert_eq!(reply.len, 24);
    assert!(reply.at_us - o.sent_at.unwrap() >= 250_000);
    assert!(reply.at_us - o.sent_at.unwrap() < q6core::TIMEOUT_US + LATE_US);
    assert_eq!(o.state, None);
}
#[test]
fn unsupported_and_longer_replies() {
    let (probe, _, _, _, result) = run(Script { reply: Reply::Unsupported, ..Script::default() }, 6_000_000);
    assert_eq!(result, Err(Error::Dsp(3)));
    assert_eq!(probe.observed().reply.unwrap().len, 28);
    let (_, _, _, _, result) = run(Script { reply: Reply::State(0, 8), ..Script::default() }, 6_000_000);
    assert_eq!(result, Ok(0));
}
#[test]
fn a_foreign_write_to_a_host_index_poisons_the_edge() {
    let s = Script::default();
    let mut w = world(&s);
    let mut edge = Edge::new(DESC, TX).unwrap();
    edge.activate(&mut w).unwrap();
    let mut probe = Probe::new(edge, 0, 6_000_000).unwrap();
    probe.attach_rx(RX, s.rx_bytes).unwrap();
    assert_eq!(probe.step(&mut w, 0), Ok(None));
    w.words[(DESC + 8) / 4] = 64;
    assert_eq!(probe.step(&mut w, STEP_US), Err(Error::Poisoned));
    assert!(probe.edge().poisoned());
    assert_eq!(probe.step(&mut w, 2 * STEP_US), Err(Error::Poisoned));
}
/// adsp-apr-1 on the phone: VERSION features 7, five other channels,
/// apr_audio_svc on ADSP channel 5, intents one per INTENT command and more
/// than 64 in all (8 before GET_STATE, 60 after it), plus commands for
/// channels we never opened. The first run stopped at the 65th intent with
/// `FAIL PeerClosed Poisoned, GLINK/APR at Reply`; Linux keeps going.
#[test]
fn phone_sequence_more_than_64_intents_and_foreign_channels_completes() {
    let s = Script { others: 5, rcid: 5, features: 7, intents: false, single_intents: 8, late_intents: 60, foreign: true, ..Script::default() };
    let (probe, peer, _, _, result) = run(s, 6_000_000);
    assert_eq!(result, Ok(1));
    let o = probe.observed();
    assert_eq!(o.remote_version, Some((1, 7)));
    assert_eq!(probe.features(), Some(1));
    assert_eq!(o.channel_count, 5);
    assert_eq!(&o.channels[3][..18], b"LOOPBACK_CTL_LPASS");
    assert_eq!(o.data.unwrap().len, 24, "only apr_audio_svc data is recorded");
    assert_eq!(peer.seen.iter().filter(|&&c| c == 9).count(), 1);
    // Eight foreign commands, sent twice; none answered.
    assert_eq!(probe.foreign_commands(), 16);
    assert_eq!(probe.ignored_intents(), 4);
    assert!(!peer.seen.contains(&8) && !peer.seen.contains(&11));
}
/// The same intents without foreign commands: the phone's cmds=0x0037 shows
/// only VERSION, VERSION_ACK, OPEN, OPEN_ACK and INTENT arrived.
#[test]
fn phone_intents_alone_keep_64_and_ignore_the_rest() {
    let s = Script { others: 5, rcid: 5, features: 7, intents: false, single_intents: 8, late_intents: 60, ..Script::default() };
    let (probe, _, _, _, result) = run(s, 6_000_000);
    assert_eq!(result, Ok(1));
    // The phone's set, plus the reply (9) and the RX_DONE for GET_STATE (14).
    assert_eq!(probe.observed().commands, 0x0037 | 1 << 9 | 1 << 14);
    assert_eq!(probe.foreign_commands(), 0);
    // 8 + 60 announced: 64 kept, 4 ignored; GET_STATE's came back reusable.
    assert_eq!(probe.ignored_intents(), 4);
    assert_eq!(probe.free_remote_intents(), 64);
}
/// adsp-apr-2: the intents fix held and the ADSP answered with a version 1,
/// 8-word-header, message type 0 state response that the old parser refused
/// (`FAIL InvalidArgs Malformed, GLINK/APR at Reply`).
#[test]
fn phone_sequence_with_the_phone_reply_bytes_returns_state_1() {
    let s = Script { others: 5, rcid: 5, features: 7, intents: false, single_intents: 8, late_intents: 60, reply: Reply::Phone, ..Script::default() };
    let (probe, _, _, _, result) = run(s, 6_000_000);
    assert_eq!(result, Ok(1));
    let o = probe.observed();
    assert_eq!(o.reply.unwrap().bytes(), &PHONE_REPLY);
    assert_eq!(o.data.unwrap().bytes(), &PHONE_REPLY);
    assert_eq!(o.state, Some(1));
}
