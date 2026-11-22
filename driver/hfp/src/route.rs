//! Where a headset's microphone audio goes on the OnePlus 6 (enchilada): the board's own route, not
//! a generic one.
//!
//! HFP's audio link is an eSCO link on the air. What happens to it next is the controller's choice.
//! A controller can hand the payload to the host as synchronous data packets, and then the host
//! decodes CVSD or mSBC itself. This phone's controller does not: the stock tree routes the audio
//! outside HCI, through a second SLIMbus controller that the WCN3990 Bluetooth chip is a slave on,
//! into the audio DSP.
//!
//! The evidence, all from the phone's stock configuration kept in `results/oneplus-6/`:
//!
//! | Fact | Value | Source |
//! |---|---|---|
//! | Second SLIMbus controller | `slim@17240000`, `compatible = "qcom,slim-ngd"`, child `wcn3990` with `compatible = "qcom,btfmslim_slave"`, SLIMbus codec `btfmslim_codec`, DAIs `bt_sco_rx` / `bt_sco_tx` | `stock-input.dtb`, decompiled: `/soc/slim@17240000`, `/soc/slim@17240000/wcn3990` |
//! | Capture mixer path | `audio-record bt-sco`: `MultiMedia1 Mixer SLIM_7_TX` = 1 | `mixer_paths_tavil.xml:1510-1512` |
//! | Wideband variant | `audio-record bt-sco-wb`: `BT SampleRate` = `KHZ_16`, then `audio-record bt-sco` | `mixer_paths_tavil.xml:1514-1517` |
//! | Narrowband default | `BT SampleRate` = `KHZ_8` | `mixer_paths_tavil.xml:317` |
//! | AFE port numbering | `SLIMBUS_0_TX` = `0x4001`; port 7 follows it | `dross/phone/plans/microphones.md` §11.4 (`q6afe.c:91`) |
//! | AFE SLIMbus parameters | interface module `0x0001020C`, SLIMbus config `0x00010212` | same, §11.4 (`q6afe.c:34,42`) |
//!
//! So the ADSP's AFE port for this route is `SLIMBUS_7_TX` = `0x400F` (the plan's port 0 value plus
//! seven), its back end runs at 8 kHz for CVSD or 16 kHz for mSBC, and the capture stream the host
//! reads is the same kind of ASM read stream the handset microphone uses — one minute of it in one
//! boot, per the microphones plan.
//!
//! What this module cannot say is how the ADSP behaves on this firmware for a 16 kHz back end
//! asking for a 16 kHz front end, or whether a rate conversion is available at all: nothing in the
//! plan measured it, and no boot has opened this route. The plan asks for the stream at 16 kHz
//! because voice recognition needs it; [`Capture::needs_rate_conversion`] says when the ADSP is
//! being asked to convert, which is the part a first boot has to check.

use crate::features::Codec;

/// The second SLIMbus controller the Bluetooth chip is on.
pub const BLUETOOTH_SLIMBUS: u64 = 0x1724_0000;

/// `SLIMBUS_7_TX`: the AFE port the stock tree's `bt-sco` capture path feeds (`q6afe.c:91` for port
/// 0, seven ports on).
pub const BT_SCO_AFE_PORT: u16 = 0x400F;

/// The SLIMbus port number the mixer path's `SLIM_7_TX` names.
pub const BT_SCO_SLIMBUS_PORT: u8 = 7;

/// The rate the capture stream hands to voice recognition.
pub const STREAM_RATE: u32 = 16_000;

/// One end of the route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Format {
    pub rate: u32,
    pub bits: u16,
    pub channels: u8,
}

impl Format {
    const fn mono16(rate: u32) -> Self {
        Format { rate, bits: 16, channels: 1 }
    }
}

/// What to open for one codec.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capture {
    /// The codec the air link carries, and so the coding the controller decodes on the SLIMbus.
    pub codec: Codec,
    /// AFE port, `BT_SCO_AFE_PORT`.
    pub afe_port: u16,
    /// SLIMbus port, `BT_SCO_SLIMBUS_PORT`.
    pub slimbus_port: u8,
    /// What the AFE port runs at: the codec's own rate.
    pub backend: Format,
    /// What the ASM read stream runs at, for the voice path.
    pub stream: Format,
}

impl Capture {
    /// Whether the ADSP is being asked to convert between the two rates. False means the two ends
    /// agree and only the port has to be configured.
    pub const fn needs_rate_conversion(&self) -> bool {
        self.backend.rate != self.stream.rate
    }

    /// Why this plan can't be opened.
    pub const fn validate(&self) -> Result<(), crate::Error> {
        if self.afe_port != BT_SCO_AFE_PORT
            || self.slimbus_port != BT_SCO_SLIMBUS_PORT
            || self.backend.rate != self.codec.rate()
            || self.backend.bits != 16
            || self.backend.channels != 1
            || self.stream.bits != 16
            || self.stream.channels != 1
            || (self.stream.rate != STREAM_RATE && self.stream.rate != self.codec.rate())
        {
            return Err(crate::Error::InvalidParameter);
        }
        Ok(())
    }
}

/// The route for `codec`: both bands land on the same AFE port, at the rate the air coding implies,
/// and the stream is asked for at 16 kHz. CVSD is therefore converted by the ADSP (8 kHz on the
/// SLIMbus, 16 kHz out); mSBC is not.
pub const fn plan(codec: Codec) -> Capture {
    Capture {
        codec,
        afe_port: BT_SCO_AFE_PORT,
        slimbus_port: BT_SCO_SLIMBUS_PORT,
        backend: Format::mono16(codec.rate()),
        stream: Format::mono16(STREAM_RATE),
    }
}
