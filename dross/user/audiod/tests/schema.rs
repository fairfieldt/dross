//! AUDIO and MICROPHONE as protocol/schema.def registers them: major is the wire's version, ordinals its operations.
use audiod::{capture, stream};
use dross_rt::protocol::schema as s;

#[test]
fn playback_matches_the_registry() {
    assert_eq!(u32::from(s::MAJOR_AUDIO), stream::VERSION);
    let ops = [
        (stream::CLOSE, s::AUDIO_CLOSE),
        (stream::INFO, s::AUDIO_INFO),
        (stream::STREAM_WRITE, s::AUDIO_STREAM_WRITE),
        (stream::STREAM_STATUS, s::AUDIO_STREAM_STATUS),
        (stream::VOLUME_GET, s::AUDIO_VOLUME_GET),
        (stream::VOLUME_SET, s::AUDIO_VOLUME_SET),
        (stream::STREAM_OPEN, s::AUDIO_STREAM_OPEN),
    ];
    for (code, registered) in ops {
        assert_eq!(code, registered);
    }
}

#[test]
fn capture_matches_the_registry() {
    assert_eq!(u32::from(s::MAJOR_MICROPHONE), capture::VERSION);
    let ops = [
        (capture::CAPTURE_START, s::MICROPHONE_CAPTURE_START),
        (capture::CAPTURE_READ, s::MICROPHONE_CAPTURE_READ),
        (capture::CAPTURE_STOP, s::MICROPHONE_CAPTURE_STOP),
        (capture::CAPTURE_STATE, s::MICROPHONE_CAPTURE_STATE),
        (capture::CAPTURE_WATCH, s::MICROPHONE_CAPTURE_WATCH),
    ];
    for (code, registered) in ops {
        assert_eq!(code, registered);
    }
}
