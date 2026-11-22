//! The board route: one AFE port for both bands, the codec's own rate on the SLIMbus, 16 kHz on the
//! stream, and the conversion that leaves to the ADSP.

use hfp::features::Codec;
use hfp::route::{self, BT_SCO_AFE_PORT, BT_SCO_SLIMBUS_PORT, Capture, Format, STREAM_RATE};

#[test]
fn both_bands_use_the_stock_bt_sco_capture_port() {
    for codec in [Codec::Cvsd, Codec::Msbc] {
        let plan = route::plan(codec);
        assert_eq!(plan.afe_port, BT_SCO_AFE_PORT);
        assert_eq!(plan.afe_port, 0x400F, "SLIMBUS_7_TX");
        assert_eq!(plan.slimbus_port, BT_SCO_SLIMBUS_PORT);
        assert_eq!(plan.slimbus_port, 7, "the mixer path's SLIM_7_TX");
        assert_eq!(plan.validate(), Ok(()));
        // 16-bit mono at both ends: the capture stream this phone's microphone work asks for.
        assert_eq!((plan.backend.bits, plan.backend.channels), (16, 1));
        assert_eq!((plan.stream.bits, plan.stream.channels), (16, 1));
        assert_eq!(plan.stream.rate, STREAM_RATE);
    }
}

#[test]
fn the_backend_runs_at_the_codecs_rate_and_the_stream_at_16_khz() {
    let narrow = route::plan(Codec::Cvsd);
    assert_eq!((narrow.backend.rate, narrow.stream.rate), (8_000, 16_000));
    assert!(narrow.needs_rate_conversion(), "the ADSP converts a narrowband link");
    let wide = route::plan(Codec::Msbc);
    assert_eq!((wide.backend.rate, wide.stream.rate), (16_000, 16_000));
    assert!(!wide.needs_rate_conversion());
}

#[test]
fn a_plan_that_names_another_port_or_rate_is_refused() {
    let good = route::plan(Codec::Msbc);
    assert_eq!(good.validate(), Ok(()));
    for bad in [
        Capture { afe_port: 0x4001, ..good },
        Capture { slimbus_port: 0, ..good },
        Capture { backend: Format { rate: 8_000, bits: 16, channels: 1 }, ..good },
        Capture { backend: Format { rate: 16_000, bits: 16, channels: 2 }, ..good },
        Capture { stream: Format { rate: 48_000, bits: 16, channels: 1 }, ..good },
        Capture { stream: Format { rate: 16_000, bits: 24, channels: 1 }, ..good },
    ] {
        assert_eq!(bad.validate(), Err(hfp::Error::InvalidParameter), "{bad:?}");
    }
    // The stream may be asked for at the codec's own rate instead, which needs no conversion.
    let narrow_at_its_rate =
        Capture { stream: Format { rate: 8_000, bits: 16, channels: 1 }, ..route::plan(Codec::Cvsd) };
    assert_eq!(narrow_at_its_rate.validate(), Ok(()));
}

#[test]
fn hfp_codec_identifiers_are_the_profile_s_own() {
    assert_eq!((Codec::Cvsd.id(), Codec::Msbc.id()), (1, 2));
    assert_eq!(Codec::from_id(1), Some(Codec::Cvsd));
    assert_eq!(Codec::from_id(2), Some(Codec::Msbc));
    assert_eq!(Codec::from_id(0), None);
    assert_eq!(Codec::from_id(3), None);
    assert_eq!((Codec::Cvsd.rate(), Codec::Msbc.rate()), (8_000, 16_000));
    assert_eq!((Codec::Cvsd.band(), Codec::Msbc.band()), ("narrowband", "wideband"));
}
