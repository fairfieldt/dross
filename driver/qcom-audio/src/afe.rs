// SPDX-License-Identifier: GPL-2.0-only
//! In-band AFE v2 interface configuration. Never exports a DSP/physical address.
use crate::{
    Error, Result,
    apr::{Endpoint, Transport},
};
pub const QUATERNARY_MI2S_RX: u16 = 0x1006;
pub const QUATERNARY_MI2S_TX: u16 = 0x1007;
/// `SLIMBUS_7_TX`: the port the Bluetooth chip's `bt_sco_tx` feeds (plan `bluetooth-headset-mic.md`,
/// section 4). Upstream numbers the SLIMbus ports by channel, TX first:
/// `AFE_PORT_ID_SLIMBUS_MULTI_CHAN_0_TX` = `0x4001` and every channel adds two, so channel 7 is
/// `0x400F` (Linux v6.12 `adc218676eef25575469234709c2d87185ca223a`,
/// `sound/soc/qcom/qdsp6/q6afe.c:89-115`; the stock mixer path names `SLIM_7_TX`).
pub const SLIMBUS_7_TX: u16 = 0x400F;
pub const SET_PARAM_V2: u32 = 0x0001_00ef;
pub const DEVICE_START: u32 = 0x0001_00e5;
pub const DEVICE_STOP: u32 = 0x0001_00e6;
/// `AFE_MODULE_AUDIO_DEV_INTERFACE` and `AFE_PARAM_ID_SLIMBUS_CONFIG` (same file, `q6afe.c:34,42`).
const AUDIO_DEV_INTERFACE: u32 = 0x0001_020c;
const SLIMBUS_CONFIG: u32 = 0x0001_0212;
/// `AFE_API_VERSION_SLIMBUS_CONFIG` (`q6afe.c:81`).
const SLIMBUS_API_VERSION: u32 = 1;
/// `AFE_SLIMBUS_DEVICE_1` and `_2` (`q6afe.c:420-436`): which SLIMbus hardware block the port is
/// on. The Bluetooth chip is a slave of the *second* controller, `slim@17240000`
/// (`results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb`: the `wcn3990` child of
/// `/soc/slim@17240000`), so this route names the second device. The exact number is a Stage A check
/// against the OnePlus techpack headers (plan `microphones.md`, section 11.4).
pub const SLIMBUS_DEVICE_SECOND: u16 = 2;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Configuring,
    Configured,
    /// A device start is out; the port runs when the DSP answers.
    Starting,
    Running,
    Stopping,
    Stopped,
    Uncertain,
}
/// The wire format supports these values; the board route additionally requires
/// source-qualified pinmux/bitclock/DSM protection before any playback start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2sConfig {
    pub rate: u32,
    pub bits: u16,
    pub data_line: u16,
    pub stereo: bool,
    pub internal_ws: bool,
}
impl I2sConfig {
    /// Actual stock quat RX mask2 selects SD1; CPU is MI2S master.
    /// Stereo slots feed the board's mono MAX98927 mixer, not two speakers.
    pub const fn oneplus6_speaker_48k16() -> Self {
        Self { rate: 48_000, bits: 16, data_line: 2, stereo: true, internal_ws: true }
    }
    pub fn encode(&self, port: u16) -> Result<[u8; 48]> {
        if ![QUATERNARY_MI2S_RX, QUATERNARY_MI2S_TX].contains(&port)
            || ![8000, 16000, 48000, 96000, 192000].contains(&self.rate)
            || ![16, 24].contains(&self.bits)
            || !(1..=4).contains(&self.data_line)
        {
            return Err(Error::Unsupported);
        }
        let mut b = [0u8; 48];
        b[..2].copy_from_slice(&port.to_le_bytes());
        b[2..4].copy_from_slice(&32u16.to_le_bytes()); // param header12 + I2S20
        // addresses + memory-map handle remain zero: strictly in-band
        b[16..20].copy_from_slice(&0x0001_020cu32.to_le_bytes());
        b[20..24].copy_from_slice(&0x0001_020du32.to_le_bytes());
        b[24..26].copy_from_slice(&20u16.to_le_bytes());
        b[28..32].copy_from_slice(&1u32.to_le_bytes());
        b[32..34].copy_from_slice(&self.bits.to_le_bytes());
        b[34..36].copy_from_slice(&self.data_line.to_le_bytes());
        b[36..38].copy_from_slice(&u16::from(self.stereo).to_le_bytes());
        b[38..40].copy_from_slice(&u16::from(self.internal_ws).to_le_bytes());
        b[40..44].copy_from_slice(&self.rate.to_le_bytes());
        // data_format=LINEAR_PCM, reserved=0
        Ok(b)
    }
}
/// A SLIMbus port's configuration: `afe_param_id_slimbus_cfg` (Linux v6.12
/// `adc218676eef25575469234709c2d87185ca223a`, `q6afe.c:420-466`), mono s16 at a hands-free rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlimbusConfig {
    /// 8 000 for CVSD's back end, 16 000 for mSBC's.
    pub rate: u32,
    pub bits: u16,
    pub channels: u16,
    /// `slimbus_dev_id`: the SLIMbus hardware block, not the port.
    pub device: u16,
    /// 0: the hardware converts nothing (`AFE_SB_DATA_FORMAT_NOT_INDICATED`).
    pub data_format: u16,
    /// Shared channel ids 128-255 this port is connected to; none for a single port.
    pub shared: [u8; 8],
}
impl SlimbusConfig {
    /// A hands-free capture port: mono, 16-bit, nothing converted, no shared channels.
    pub const fn hands_free(rate: u32) -> Self {
        Self { rate, bits: 16, channels: 1, device: SLIMBUS_DEVICE_SECOND, data_format: 0, shared: [0; 8] }
    }
    /// The set-param payload: the v2 envelope, the parameter header, then the configuration.
    pub fn encode(&self, port: u16) -> Result<[u8; 52]> {
        if port != SLIMBUS_7_TX
            || ![8_000, 16_000].contains(&self.rate)
            || ![16, 24].contains(&self.bits)
            || !(1..=8).contains(&self.channels)
            || !(1..=2).contains(&self.device)
            || self.data_format > 1
        {
            return Err(Error::Unsupported);
        }
        let mut b = [0u8; 52];
        b[..2].copy_from_slice(&port.to_le_bytes());
        b[2..4].copy_from_slice(&36u16.to_le_bytes()); // param header 12 + SLIMbus cfg 24
        // Addresses and the memory-map handle stay zero: strictly in-band.
        b[16..20].copy_from_slice(&AUDIO_DEV_INTERFACE.to_le_bytes());
        b[20..24].copy_from_slice(&SLIMBUS_CONFIG.to_le_bytes());
        b[24..26].copy_from_slice(&24u16.to_le_bytes());
        b[28..32].copy_from_slice(&SLIMBUS_API_VERSION.to_le_bytes());
        b[32..34].copy_from_slice(&self.device.to_le_bytes());
        b[34..36].copy_from_slice(&self.bits.to_le_bytes());
        b[36..38].copy_from_slice(&self.data_format.to_le_bytes());
        b[38..40].copy_from_slice(&self.channels.to_le_bytes());
        b[40..48].copy_from_slice(&self.shared);
        b[48..52].copy_from_slice(&self.rate.to_le_bytes());
        Ok(b)
    }
}

pub struct Port<T: Transport, P> {
    endpoint: Endpoint<T, P>,
    port: u16,
    state: State,
    token: Option<u32>,
}
impl<T: Transport, P> Port<T, P> {
    pub fn new(endpoint: Endpoint<T, P>, port: u16) -> Result<Self> {
        if ![QUATERNARY_MI2S_RX, QUATERNARY_MI2S_TX, SLIMBUS_7_TX].contains(&port) {
            return Err(Error::Unsupported);
        }
        Ok(Self { endpoint, port, state: State::Idle, token: None })
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn configure(&mut self, config: I2sConfig) -> Result<()> {
        if ![State::Idle, State::Stopped].contains(&self.state) {
            return Err(Error::Busy);
        }
        let packet = config.encode(self.port)?;
        self.state = State::Uncertain;
        let token = self.endpoint.submit(SET_PARAM_V2, &packet, 100_000)?;
        self.token = Some(token);
        self.state = State::Configuring;
        Ok(())
    }
    /// Configures the SLIMbus capture port. Only `SLIMBUS_7_TX` takes one: the route's other end is
    /// the Bluetooth chip's `bt_sco_tx`.
    pub fn configure_slimbus(&mut self, config: SlimbusConfig) -> Result<()> {
        if self.port != SLIMBUS_7_TX {
            return Err(Error::Unsupported);
        }
        if ![State::Idle, State::Stopped].contains(&self.state) {
            return Err(Error::Busy);
        }
        let packet = config.encode(self.port)?;
        self.state = State::Uncertain;
        let token = self.endpoint.submit(SET_PARAM_V2, &packet, 100_000)?;
        self.token = Some(token);
        self.state = State::Configuring;
        Ok(())
    }

    /// Starts the configured capture port (`AFE_PORT_CMD_DEVICE_START`): the DSP begins moving the
    /// Bluetooth chip's PCM into the read stream. Only a configured TX port starts.
    pub fn start_capture(&mut self) -> Result<()> {
        if self.state != State::Configured || self.port != SLIMBUS_7_TX {
            return Err(Error::Busy);
        }
        let mut packet = [0u8; 4];
        packet[..2].copy_from_slice(&self.port.to_le_bytes());
        self.state = State::Uncertain;
        let token = self.endpoint.submit(DEVICE_START, &packet, 100_000)?;
        self.token = Some(token);
        self.state = State::Starting;
        Ok(())
    }

    /// Submits and waits for this command's own answer. The wait is the command's deadline, kept by
    /// the endpoint: a DSP that never answers is a timeout, not a busy loop.
    fn wait(&mut self) -> Result<()> {
        loop {
            match self.poll() {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Configures the port and starts it, one command at a time: the AFE endpoint carries one
    /// outstanding command, so the configuration's answer comes before the start is sent. Ok means
    /// the DSP answered both and the port is running.
    pub fn configure_slimbus_and_start(&mut self, config: SlimbusConfig) -> Result<()> {
        self.configure_slimbus(config)?;
        self.wait()?;
        self.start_capture()?;
        self.wait()
    }

    /// Stops the port and waits for the answer: the caller's stream closes only after this.
    pub fn stop_and_wait(&mut self) -> Result<()> {
        self.stop()?;
        self.wait()
    }

    /// Explicit bounded stop, for a start that is still out, a running session, or a configured
    /// port that never started: the port stops before the read stream is closed, so nothing is left
    /// reading a port that is still filling.
    pub fn stop(&mut self) -> Result<()> {
        if ![State::Configured, State::Starting, State::Running].contains(&self.state) {
            return Err(Error::Busy);
        }
        let mut packet = [0u8; 4];
        packet[..2].copy_from_slice(&self.port.to_le_bytes());
        self.state = State::Uncertain;
        let token = self.endpoint.submit(DEVICE_STOP, &packet, 100_000)?;
        self.token = Some(token);
        self.state = State::Stopping;
        Ok(())
    }
    pub fn poll(&mut self) -> Result<bool> {
        if ![State::Configuring, State::Starting, State::Stopping].contains(&self.state) {
            return Err(Error::Invalid);
        }
        match self.endpoint.poll() {
            Ok(None) => Ok(false),
            Ok(Some(token)) if self.token == Some(token) => {
                self.token = None;
                self.state = match self.state {
                    State::Configuring => State::Configured,
                    State::Starting => State::Running,
                    _ => State::Stopped,
                };
                Ok(true)
            }
            Ok(Some(_)) => {
                self.state = State::Uncertain;
                Err(Error::Malformed)
            }
            Err(e) => {
                self.state = State::Uncertain;
                Err(e)
            }
        }
    }
    /// Exact missing dependency, not a fake successful start. Stock speaker
    /// playback requires ADSP ASM/ADM routing + LPASS clocks/TLMM + DSM profile.
    pub fn start_playback(&mut self) -> Result<()> {
        Err(Error::Unsupported)
    }
}
