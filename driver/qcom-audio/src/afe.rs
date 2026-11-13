// SPDX-License-Identifier: GPL-2.0-only
//! In-band AFE v2 interface configuration. Never exports a DSP/physical address.
use crate::{
    Error, Result,
    apr::{Endpoint, Transport},
};
pub const QUATERNARY_MI2S_RX: u16 = 0x1006;
pub const QUATERNARY_MI2S_TX: u16 = 0x1007;
pub const SET_PARAM_V2: u32 = 0x0001_00ef;
const DEVICE_STOP: u32 = 0x0001_00e6;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Configuring,
    Configured,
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
pub struct Port<T: Transport, P> {
    endpoint: Endpoint<T, P>,
    port: u16,
    state: State,
    token: Option<u32>,
}
impl<T: Transport, P> Port<T, P> {
    pub fn new(endpoint: Endpoint<T, P>, port: u16) -> Result<Self> {
        if ![QUATERNARY_MI2S_RX, QUATERNARY_MI2S_TX].contains(&port) {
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
    /// Explicit bounded stop is useful for a future admitted running session.
    /// This foundation has no path that starts a device or emits PCM samples.
    pub fn stop(&mut self) -> Result<()> {
        if self.state != State::Configured {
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
        if ![State::Configuring, State::Stopping].contains(&self.state) {
            return Err(Error::Invalid);
        }
        match self.endpoint.poll() {
            Ok(None) => Ok(false),
            Ok(Some(token)) if self.token == Some(token) => {
                self.token = None;
                self.state = if self.state == State::Configuring { State::Configured } else { State::Stopped };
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
