//! Choosing between the phone's microphone and the headset's: one at a time, the headset only while
//! its link is live, and no fallback when that link ends.

use bt_host::addr::Address;
use bt_host::sco::{AirMode, Complete, LinkType};
use hfp::input::{Refusal, Selector, Source};
use hfp::{Ag, Asked, Codec, Config, Out};

const HANDLE: u16 = 0x0041;
const HANDSET_RATE: u32 = 16_000;

fn live(codec: Codec) -> Ag {
    let mut ag = Ag::new(Config::new()).expect("a gateway");
    ag.push(format!("AT+BRSF={}", 0x01BF).as_bytes(), 1).unwrap();
    ag.push(b"\r", 1).unwrap();
    // Offer exactly the codec under test, so the choice is not the gateway's preference.
    ag.push(format!("AT+BAC={}\r", codec.id()).as_bytes(), 2).unwrap();
    ag.push(b"AT+CIND=?\r", 3).unwrap();
    ag.push(b"AT+CIND?\r", 4).unwrap();
    ag.push(b"AT+CMER=3,0,0,1\r", 5).unwrap();
    let _ = ag.take();
    assert_eq!(ag.request_audio(6), Asked::Accepted(codec));
    ag.push(format!("AT+BCS={}\r", codec.id()).as_bytes(), 7).unwrap();
    let _ = ag.take();
    ag.sync_complete(
        8,
        &Complete {
            status: 0,
            handle: HANDLE,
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
        },
    );
    let _ = ag.take();
    ag
}

#[test]
fn the_phone_microphone_is_always_selectable() {
    let ag = Ag::new(Config::new()).unwrap();
    let mut selector = Selector::new();
    let selection = selector.select(Source::Handset, &ag, HANDSET_RATE).expect("always there");
    assert_eq!((selection.source, selection.codec, selection.rate), (Source::Handset, None, 16_000));
    assert_eq!(selector.selected(), Some(selection));
}

#[test]
fn only_one_input_at_a_time() {
    let ag = live(Codec::Msbc);
    let mut selector = Selector::new();
    assert!(selector.select(Source::Headset, &ag, HANDSET_RATE).is_ok());
    assert_eq!(selector.select(Source::Handset, &ag, HANDSET_RATE), Err(Refusal::Busy));
    selector.release();
    assert!(selector.select(Source::Handset, &ag, HANDSET_RATE).is_ok());
    assert_eq!(selector.select(Source::Handset, &ag, HANDSET_RATE), Err(Refusal::Busy));
}

#[test]
fn the_headset_needs_a_live_link() {
    let ag = Ag::new(Config::new()).unwrap();
    let mut selector = Selector::new();
    assert_eq!(selector.select(Source::Headset, &ag, HANDSET_RATE), Err(Refusal::HeadsetNotLive));
    assert_eq!(selector.selected(), None);
}

#[test]
fn a_headset_selection_carries_the_negotiated_codec_and_rate() {
    let ag = live(Codec::Msbc);
    let mut selector = Selector::new();
    let selection = selector.select(Source::Headset, &ag, HANDSET_RATE).expect("a live link");
    assert_eq!((selection.source, selection.codec, selection.rate), (Source::Headset, Some(Codec::Msbc), 16_000));
    // A narrowband link is selected as what it is, at its own rate.
    let ag = live(Codec::Cvsd);
    let mut selector = Selector::new();
    let selection = selector.select(Source::Headset, &ag, HANDSET_RATE).expect("a live link");
    assert_eq!((selection.codec, selection.rate), (Some(Codec::Cvsd), 8_000));
}

#[test]
fn a_headset_selection_ends_with_its_link_and_does_not_become_the_phone_microphone() {
    let mut ag = live(Codec::Msbc);
    let mut selector = Selector::new();
    let selection = selector.select(Source::Headset, &ag, HANDSET_RATE).expect("a live link");
    ag.end_audio();
    let mut ended = None;
    for out in ag.take() {
        if let Some(lost) = selector.follow(&out) {
            ended = Some(lost);
        }
    }
    assert_eq!(ended, Some(selection));
    assert_eq!(selector.selected(), None, "no silent switch to another input");
    assert_eq!(selector.select(Source::Headset, &ag, HANDSET_RATE), Err(Refusal::HeadsetNotLive));
}

#[test]
fn a_phone_microphone_selection_is_not_disturbed_by_headset_reports() {
    let ag = live(Codec::Msbc);
    let mut selector = Selector::new();
    let selection = selector.select(Source::Handset, &ag, HANDSET_RATE).expect("always there");
    assert_eq!(selector.follow(&Out::AudioDown(hfp::Release::PeerGone)), None);
    assert_eq!(selector.selected(), Some(selection));
}

#[test]
fn a_refusal_before_audio_ever_started_ends_nothing() {
    let mut selector = Selector::new();
    assert_eq!(selector.follow(&Out::Refused(hfp::Refusal::NoCodec)), None);
    assert_eq!(selector.selected(), None);
}
