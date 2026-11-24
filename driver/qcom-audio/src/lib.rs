// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 APR/AFE wire protocol and OnePlus6 MAX98927 transport foundations.
//! No constructor maps hardware, enables a clock/rail, boots ADSP or plays audio.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
pub mod adsp;
pub mod adsp_apr;
pub mod adsp_glink;
pub mod adsp_load;
pub mod adsp_smp2p;
pub mod afe;
pub mod apr;
pub mod apr_transport;
pub mod codec;
pub mod inventory;
pub mod max98927;
pub mod native;
pub mod pas_prepare;
pub mod power;
pub mod playback;
pub mod playback_fence;
pub mod q6core;
pub mod speaker_bus;
pub mod speaker_power;
pub mod tfa9894;
pub mod tone;
pub mod wdsp_event;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Unsupported,
    Busy,
    Malformed,
    Timeout,
    Poisoned,
    Transport(qcom_geni::Error),
    Dsp(u32),
    Active,
    Readback,
}
pub type Result<T> = core::result::Result<T, Error>;
impl From<qcom_geni::Error> for Error {
    fn from(value: qcom_geni::Error) -> Self {
        Self::Transport(value)
    }
}
#[cfg(test)]
mod tests;

pub mod enchilada_off;
pub mod enchilada_slim;

#[cfg(feature = "capture-wire")]
pub mod capture_stream;

#[cfg(feature = "capture-wire")]
pub mod enchilada_ngd;

#[cfg(feature = "capture-wire")]
pub mod capture_session;

#[cfg(feature = "capture-wire")]
pub mod meter;

#[cfg(feature = "capture-wire")]
pub mod bottom_tx;
/// The headset's source-specific capture: `SLIMBUS_7_TX` and the handoff from HFP.
#[cfg(feature = "headset-capture")]
pub mod hfp_route;

/// The Bluetooth chip's side of that route: the WCN3990's SCO TX port, programmed over SLIMbus.
#[cfg(feature = "headset-capture")]
pub mod btfm;

/// The SLIMbus manager's side: the one owner of the SCO TX channel.
#[cfg(feature = "headset-capture")]
pub mod bus;

#[cfg(feature="lpass-ns")]
pub mod lpass_ns;
/// The WCN3990 TX channel's wire backend: the manager messages, the IFD register write, and the
/// stock order.
#[cfg(feature = "headset-capture")]
pub mod slimbus;

/// The bounded register-mode transport to the NGD: header word, payload at byte 3, words to
/// `NGD_TX_MSG`, answer from `NGD_RX_MSG`.
#[cfg(feature = "headset-capture")]
pub mod ngd;

/// The SCO TX channel over that transport: every step a message, nothing a seam.
#[cfg(feature = "headset-capture")]
pub mod channel;
