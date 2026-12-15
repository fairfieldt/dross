// SPDX-License-Identifier: GPL-2.0-only
//! Fixed-size binary IPC wire formats for `hoki-pmicd` and `hoki-inputd`.

pub const PMIC_MAGIC: u32 = 0x4850_4D31; // "HPM1"
pub const INPUT_MAGIC: u32 = 0x4849_4E31; // "HIN1"
pub const AUDIO_MAGIC: u32 = 0x4841_5531; // "HAU1"
pub const WIFI_MAGIC: u32 = 0x4857_4631; // "HWF1"
pub const PCM_MAGIC: u32 = 0x4850_4331; // "HPC1"

pub const PMIC_REQ_BYTES: usize = 12;
pub const PMIC_REPLY_BYTES: usize = 40;
pub const INPUT_EVENT_BYTES: usize = 20;
pub const AUDIO_REQ_BYTES: usize = 12;
pub const AUDIO_REPLY_BYTES: usize = 56;
pub const WIFI_REQ_BYTES: usize = 104;
pub const WIFI_REPLY_BYTES: usize = 96;
pub const PCM_HEADER_BYTES: usize = 8;

/// Named haptic feedback patterns played on the PM660 ERM motor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HapticPattern {
    Click = 0,
    DoubleTap = 1,
    Heartbeat = 2,
    Buzz = 3,
    Tick = 4,
}

impl HapticPattern {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Click),
            1 => Some(Self::DoubleTap),
            2 => Some(Self::Heartbeat),
            3 => Some(Self::Buzz),
            4 => Some(Self::Tick),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Click => "Click",
            Self::DoubleTap => "Double",
            Self::Heartbeat => "Pulse",
            Self::Buzz => "Buzz",
            Self::Tick => "Tick",
        }
    }
}

/// Request from watch UI or input daemon to `hoki-pmicd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PmicRequest {
    GetTelemetry,
    PlayHaptic { pattern: HapticPattern, strength_pct: u8 },
    StopHaptic,
    Reboot { bootloader: bool },
}

impl PmicRequest {
    pub fn encode(self) -> [u8; PMIC_REQ_BYTES] {
        let mut out = [0u8; PMIC_REQ_BYTES];
        out[0..4].copy_from_slice(&PMIC_MAGIC.to_le_bytes());
        match self {
            Self::GetTelemetry => {
                out[4] = 1;
            }
            Self::PlayHaptic { pattern, strength_pct } => {
                out[4] = 2;
                out[5] = pattern as u8;
                out[6] = strength_pct.min(100);
            }
            Self::StopHaptic => {
                out[4] = 3;
            }
            Self::Reboot { bootloader } => {
                out[4] = 4;
                out[5] = u8::from(bootloader);
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < PMIC_REQ_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != PMIC_MAGIC {
            return None;
        }
        match bytes[4] {
            1 => Some(Self::GetTelemetry),
            2 => Some(Self::PlayHaptic {
                pattern: HapticPattern::from_u8(bytes[5])?,
                strength_pct: bytes[6].min(100),
            }),
            3 => Some(Self::StopHaptic),
            4 => Some(Self::Reboot { bootloader: bytes[5] != 0 }),
            _ => None,
        }
    }
}

/// Snapshot of PM660 RTC, Fuel Gauge Gen3, PON keys, and haptics status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PmicTelemetry {
    /// Hardware RTC epoch seconds (0 if unavailable).
    pub rtc_epoch_secs: u64,
    /// Battery state of charge (0..=100).
    pub soc_pct: u8,
    /// True if real PM660 SPMI hardware responded; false in simulated/QEMU mode.
    pub hw_present: bool,
    /// True if USB/charger is supplying power or battery current indicates charging.
    pub charging: bool,
    /// Live PM660 PON key bits: bit 0 = KPDPWR (crown press), bit 1 = RESIN.
    pub pon_keys: u8,
    /// Battery voltage in millivolts (e.g. 4120).
    pub vbatt_mv: u16,
    /// Signed battery current in milliamps (negative = charging on PM660, positive = discharging).
    pub ibatt_ma: i16,
    /// Battery temperature in tenths of a degree Celsius (e.g. 285 = 28.5 C).
    pub temp_deci_c: i16,
    /// Total haptic pulses played since daemon start.
    pub haptics_count: u32,
    /// Status code of last operation (0 = ok, nonzero = error).
    pub last_status: u8,
}

impl PmicTelemetry {
    pub fn encode(self) -> [u8; PMIC_REPLY_BYTES] {
        let mut out = [0u8; PMIC_REPLY_BYTES];
        out[0..4].copy_from_slice(&PMIC_MAGIC.to_le_bytes());
        out[4..12].copy_from_slice(&self.rtc_epoch_secs.to_le_bytes());
        out[12] = self.soc_pct.min(100);
        out[13] = u8::from(self.hw_present) | (u8::from(self.charging) << 1);
        out[14] = self.pon_keys;
        out[15] = self.last_status;
        out[16..18].copy_from_slice(&self.vbatt_mv.to_le_bytes());
        out[18..20].copy_from_slice(&self.ibatt_ma.to_le_bytes());
        out[20..22].copy_from_slice(&self.temp_deci_c.to_le_bytes());
        out[24..28].copy_from_slice(&self.haptics_count.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < PMIC_REPLY_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != PMIC_MAGIC {
            return None;
        }
        let flags = bytes[13];
        Some(Self {
            rtc_epoch_secs: u64::from_le_bytes(bytes[4..12].try_into().ok()?),
            soc_pct: bytes[12].min(100),
            hw_present: (flags & 1) != 0,
            charging: (flags & 2) != 0,
            pon_keys: bytes[14],
            last_status: bytes[15],
            vbatt_mv: u16::from_le_bytes(bytes[16..18].try_into().ok()?),
            ibatt_ma: i16::from_le_bytes(bytes[18..20].try_into().ok()?),
            temp_deci_c: i16::from_le_bytes(bytes[20..22].try_into().ok()?),
            haptics_count: u32::from_le_bytes(bytes[24..28].try_into().ok()?),
        })
    }
}

/// Physical buttons on the Fossil Gen 6 case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ButtonId {
    /// Upper pusher (TLMM GPIO 35).
    Top = 0,
    /// Middle rotating crown push button (PM660 PON KPDPWR).
    Crown = 1,
    /// Lower pusher (TLMM GPIO 126).
    Bottom = 2,
    /// Auxiliary function button (TLMM GPIO 74).
    Fn1 = 3,
}

impl ButtonId {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Top),
            1 => Some(Self::Crown),
            2 => Some(Self::Bottom),
            3 => Some(Self::Fn1),
            _ => None,
        }
    }
}

/// Unified watch input event emitted by `hoki-inputd` to `oscar-watch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Button { id: ButtonId, pressed: bool },
    TouchDown { slot: u8, x: u16, y: u16, pressure: u16 },
    TouchMove { slot: u8, x: u16, y: u16, pressure: u16 },
    TouchUp { slot: u8 },
    Palm,
    /// Periodic status advertisement from `hoki-inputd` (touch controller found, bus index).
    Status { gpio_hw: bool, touch_hw: bool, touch_bus: u8 },
}

impl InputEvent {
    pub fn encode(self) -> [u8; INPUT_EVENT_BYTES] {
        let mut out = [0u8; INPUT_EVENT_BYTES];
        out[0..4].copy_from_slice(&INPUT_MAGIC.to_le_bytes());
        match self {
            Self::Button { id, pressed } => {
                out[4] = 1;
                out[5] = id as u8;
                out[6] = u8::from(pressed);
            }
            Self::TouchDown { slot, x, y, pressure } => {
                out[4] = 2;
                out[5] = slot;
                out[6..8].copy_from_slice(&x.to_le_bytes());
                out[8..10].copy_from_slice(&y.to_le_bytes());
                out[10..12].copy_from_slice(&pressure.to_le_bytes());
            }
            Self::TouchMove { slot, x, y, pressure } => {
                out[4] = 3;
                out[5] = slot;
                out[6..8].copy_from_slice(&x.to_le_bytes());
                out[8..10].copy_from_slice(&y.to_le_bytes());
                out[10..12].copy_from_slice(&pressure.to_le_bytes());
            }
            Self::TouchUp { slot } => {
                out[4] = 4;
                out[5] = slot;
            }
            Self::Palm => {
                out[4] = 5;
            }
            Self::Status { gpio_hw, touch_hw, touch_bus } => {
                out[4] = 6;
                out[5] = u8::from(gpio_hw) | (u8::from(touch_hw) << 1);
                out[6] = touch_bus;
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < INPUT_EVENT_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != INPUT_MAGIC {
            return None;
        }
        match bytes[4] {
            1 => Some(Self::Button {
                id: ButtonId::from_u8(bytes[5])?,
                pressed: bytes[6] != 0,
            }),
            2 => Some(Self::TouchDown {
                slot: bytes[5],
                x: u16::from_le_bytes(bytes[6..8].try_into().ok()?),
                y: u16::from_le_bytes(bytes[8..10].try_into().ok()?),
                pressure: u16::from_le_bytes(bytes[10..12].try_into().ok()?),
            }),
            3 => Some(Self::TouchMove {
                slot: bytes[5],
                x: u16::from_le_bytes(bytes[6..8].try_into().ok()?),
                y: u16::from_le_bytes(bytes[8..10].try_into().ok()?),
                pressure: u16::from_le_bytes(bytes[10..12].try_into().ok()?),
            }),
            4 => Some(Self::TouchUp { slot: bytes[5] }),
            5 => Some(Self::Palm),
            6 => Some(Self::Status {
                gpio_hw: (bytes[5] & 1) != 0,
                touch_hw: (bytes[5] & 2) != 0,
                touch_bus: bytes[6],
            }),
            _ => None,
        }
    }
}

/// Request from `oscar-watch` to `hoki-audiod` (ADSP DMIC0 microphone + low-power listen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRequest {
    GetStatus,
    SetCapture { active: bool },
    SetListen { armed: bool },
    ResetWakeCount,
    PlayChime,
}

impl AudioRequest {
    pub fn encode(self) -> [u8; AUDIO_REQ_BYTES] {
        let mut out = [0u8; AUDIO_REQ_BYTES];
        out[0..4].copy_from_slice(&AUDIO_MAGIC.to_le_bytes());
        match self {
            Self::GetStatus => out[4] = 1,
            Self::SetCapture { active } => {
                out[4] = 2;
                out[5] = u8::from(active);
            }
            Self::SetListen { armed } => {
                out[4] = 3;
                out[5] = u8::from(armed);
            }
            Self::ResetWakeCount => out[4] = 4,
            Self::PlayChime => out[4] = 5,
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < AUDIO_REQ_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != AUDIO_MAGIC {
            return None;
        }
        match bytes[4] {
            1 => Some(Self::GetStatus),
            2 => Some(Self::SetCapture { active: bytes[5] != 0 }),
            3 => Some(Self::SetListen { armed: bytes[5] != 0 }),
            4 => Some(Self::ResetWakeCount),
            5 => Some(Self::PlayChime),
            _ => None,
        }
    }
}

/// Live audio (ADSP DMIC0 + TFA9897 speaker) & wireless (WCNSS Wi-Fi/BT + PN544 NFC) telemetry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioTelemetry {
    /// True when Hexagon ADSP booted via TZ PAS and answered Q6CORE GET_STATE.
    pub adsp_online: bool,
    /// True when real DMIC0 PCM frames are streaming from ADSP Q6ASM.
    pub mic_live: bool,
    /// True when ADSP Q6LSM (Listen Sound Model) service opened a session on APR.
    pub lsm_ready: bool,
    /// True when user enabled continuous capture / metering.
    pub capture_on: bool,
    /// True when low-power listen / voice-wake detector is armed.
    pub listen_armed: bool,
    /// True while voice energy is currently above the wake threshold.
    pub voice_active: bool,
    /// True when NXP TFA9897 speaker PA + Quaternary MI2S RX playback pipeline is live.
    pub speaker_live: bool,
    /// True when Pronto WCNSS Wi-Fi/BT booted via TZ PAS and answered WCNSS_VERSION_RESP.
    pub wcnss_online: bool,
    /// True when Pronto Bluetooth HCI channel answered HCI Reset.
    pub bt_hci_ok: bool,
    /// True when NXP PN544 NFC controller answered NCI CORE_RESET.
    pub nfc_ok: bool,
    /// True when Blackghost QCC1110 co-processor is online.
    pub bg_online: bool,
    /// Current negative dBFS (0 = full scale, 96 = silence).
    pub dbfs_neg: u8,
    /// Current RMS (0..32767) and peak (0..32767).
    pub rms_level: u16,
    pub peak_level: u16,
    /// Total PCM periods captured from ADSP (or simulated in QEMU).
    pub frame_count: u32,
    /// Count of low-power voice-wake triggers detected while armed.
    pub wake_count: u32,
    /// WCNSS firmware version `[major, minor, version, revision]`.
    pub wcnss_ver: [u8; 4],
    /// NXP PN544 NCI version and manufacturer ID (`0x04` = NXP).
    pub nfc_nci_ver: u8,
    pub nfc_mfr_id: u8,
    /// NXP TFA9897 revision (`0x0b97`) and live status register (`0x00`).
    pub tfa_rev: u16,
    pub tfa_status: u16,
    /// Diagnostic stage code (0=vm, 1=emmc_err, 2=pas_err, 3=smd_err, 4=adsp_ok, 5=mic_live).
    pub stage: u8,
    /// 16 recent level bars (0..100) for live waveform display.
    pub bars: [u8; 16],
}

impl AudioTelemetry {
    pub fn encode(self) -> [u8; AUDIO_REPLY_BYTES] {
        let mut out = [0u8; AUDIO_REPLY_BYTES];
        out[0..4].copy_from_slice(&AUDIO_MAGIC.to_le_bytes());
        out[4] = u8::from(self.adsp_online)
            | (u8::from(self.mic_live) << 1)
            | (u8::from(self.lsm_ready) << 2)
            | (u8::from(self.capture_on) << 3)
            | (u8::from(self.listen_armed) << 4)
            | (u8::from(self.voice_active) << 5)
            | (u8::from(self.speaker_live) << 6)
            | (u8::from(self.wcnss_online) << 7);
        out[5] = self.dbfs_neg.min(96);
        out[6] = self.stage;
        out[7] = u8::from(self.bt_hci_ok)
            | (u8::from(self.nfc_ok) << 1)
            | (u8::from(self.bg_online) << 2);
        out[8..10].copy_from_slice(&self.rms_level.to_le_bytes());
        out[10..12].copy_from_slice(&self.peak_level.to_le_bytes());
        out[12..16].copy_from_slice(&self.frame_count.to_le_bytes());
        out[16..20].copy_from_slice(&self.wake_count.to_le_bytes());
        out[20..24].copy_from_slice(&self.wcnss_ver);
        out[24..40].copy_from_slice(&self.bars);
        out[40] = self.nfc_nci_ver;
        out[41] = self.nfc_mfr_id;
        out[42..44].copy_from_slice(&self.tfa_rev.to_le_bytes());
        out[44..46].copy_from_slice(&self.tfa_status.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < AUDIO_REPLY_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != AUDIO_MAGIC {
            return None;
        }
        let flags = bytes[4];
        let flags2 = bytes[7];
        let mut bars = [0u8; 16];
        bars.copy_from_slice(&bytes[24..40]);
        let mut wcnss_ver = [0u8; 4];
        wcnss_ver.copy_from_slice(&bytes[20..24]);
        Some(Self {
            adsp_online: (flags & 1) != 0,
            mic_live: (flags & 2) != 0,
            lsm_ready: (flags & 4) != 0,
            capture_on: (flags & 8) != 0,
            listen_armed: (flags & 16) != 0,
            voice_active: (flags & 32) != 0,
            speaker_live: (flags & 64) != 0,
            wcnss_online: (flags & 128) != 0,
            bt_hci_ok: (flags2 & 1) != 0,
            nfc_ok: (flags2 & 2) != 0,
            bg_online: (flags2 & 4) != 0,
            dbfs_neg: bytes[5].min(96),
            stage: bytes[6],
            rms_level: u16::from_le_bytes(bytes[8..10].try_into().ok()?),
            peak_level: u16::from_le_bytes(bytes[10..12].try_into().ok()?),
            frame_count: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            wake_count: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
            wcnss_ver,
            nfc_nci_ver: bytes[40],
            nfc_mfr_id: bytes[41],
            tfa_rev: u16::from_le_bytes(bytes[42..44].try_into().ok()?),
            tfa_status: u16::from_le_bytes(bytes[44..46].try_into().ok()?),
            bars,
        })
    }
}

/// High-level Wi-Fi station status reported to `oscar-watch` (`"HWF1"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum WifiLinkStage {
    #[default]
    Off = 0,
    Starting = 1,
    Ready = 2,
    Scanning = 3,
    Connecting = 4,
    Associated = 5,
    Online = 6,
    Error = 7,
}

impl WifiLinkStage {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Starting,
            2 => Self::Ready,
            3 => Self::Scanning,
            4 => Self::Connecting,
            5 => Self::Associated,
            6 => Self::Online,
            7 => Self::Error,
            _ => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiRequest {
    GetStatus,
    StartScan,
    Connect {
        ssid: [u8; 32],
        ssid_len: u8,
        pass: [u8; 64],
        pass_len: u8,
    },
    Disconnect,
    TestHttp,
}

impl WifiRequest {
    pub fn connect_str(ssid_s: &str, pass_s: &str) -> Self {
        let mut ssid = [0u8; 32];
        let ssid_len = ssid_s.len().min(32);
        ssid[..ssid_len].copy_from_slice(&ssid_s.as_bytes()[..ssid_len]);
        let mut pass = [0u8; 64];
        let pass_len = pass_s.len().min(64);
        pass[..pass_len].copy_from_slice(&pass_s.as_bytes()[..pass_len]);
        Self::Connect {
            ssid,
            ssid_len: ssid_len as u8,
            pass,
            pass_len: pass_len as u8,
        }
    }

    pub fn encode(self) -> [u8; WIFI_REQ_BYTES] {
        let mut out = [0u8; WIFI_REQ_BYTES];
        out[0..4].copy_from_slice(&WIFI_MAGIC.to_le_bytes());
        match self {
            Self::GetStatus => out[4] = 1,
            Self::StartScan => out[4] = 2,
            Self::Connect { ssid, ssid_len, pass, pass_len } => {
                out[4] = 3;
                out[5] = ssid_len.min(32);
                out[6] = pass_len.min(64);
                out[8..40].copy_from_slice(&ssid);
                out[40..104].copy_from_slice(&pass);
            }
            Self::Disconnect => out[4] = 4,
            Self::TestHttp => out[4] = 5,
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < WIFI_REQ_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != WIFI_MAGIC {
            return None;
        }
        match bytes[4] {
            1 => Some(Self::GetStatus),
            2 => Some(Self::StartScan),
            3 => {
                let mut ssid = [0u8; 32];
                let mut pass = [0u8; 64];
                ssid.copy_from_slice(&bytes[8..40]);
                pass.copy_from_slice(&bytes[40..104]);
                Some(Self::Connect {
                    ssid,
                    ssid_len: bytes[5].min(32),
                    pass,
                    pass_len: bytes[6].min(64),
                })
            }
            4 => Some(Self::Disconnect),
            5 => Some(Self::TestHttp),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiTelemetry {
    pub stage: WifiLinkStage,
    pub channel: u8,
    pub rssi_dbm: i8,
    pub ap_count: u8,
    pub bssid: [u8; 6],
    pub ipv4: [u8; 4],
    pub http_status: u16,
    pub https_status: u16,
    pub tx_frames: u32,
    pub rx_frames: u32,
    pub ssid_len: u8,
    pub ssid: [u8; 32],
    pub note_len: u8,
    pub note: [u8; 32],
}

impl Default for WifiTelemetry {
    fn default() -> Self {
        Self {
            stage: WifiLinkStage::Off,
            channel: 0,
            rssi_dbm: -100,
            ap_count: 0,
            bssid: [0; 6],
            ipv4: [0; 4],
            http_status: 0,
            https_status: 0,
            tx_frames: 0,
            rx_frames: 0,
            ssid_len: 0,
            ssid: [0; 32],
            note_len: 0,
            note: [0; 32],
        }
    }
}

impl WifiTelemetry {
    pub fn set_ssid(&mut self, s: &str) {
        self.ssid = [0; 32];
        let n = s.len().min(32);
        self.ssid[..n].copy_from_slice(&s.as_bytes()[..n]);
        self.ssid_len = n as u8;
    }

    pub fn ssid_str(&self) -> &str {
        core::str::from_utf8(&self.ssid[..self.ssid_len.min(32) as usize]).unwrap_or("")
    }

    pub fn set_note(&mut self, s: &str) {
        self.note = [0; 32];
        let n = s.len().min(32);
        self.note[..n].copy_from_slice(&s.as_bytes()[..n]);
        self.note_len = n as u8;
    }

    pub fn note_str(&self) -> &str {
        core::str::from_utf8(&self.note[..self.note_len.min(32) as usize]).unwrap_or("")
    }

    pub fn encode(self) -> [u8; WIFI_REPLY_BYTES] {
        let mut out = [0u8; WIFI_REPLY_BYTES];
        out[0..4].copy_from_slice(&WIFI_MAGIC.to_le_bytes());
        out[4] = self.stage as u8;
        out[5] = self.channel;
        out[6] = self.rssi_dbm as u8;
        out[7] = self.ap_count;
        out[8..14].copy_from_slice(&self.bssid);
        out[14..18].copy_from_slice(&self.ipv4);
        out[18..20].copy_from_slice(&self.http_status.to_le_bytes());
        out[20..22].copy_from_slice(&self.https_status.to_le_bytes());
        out[22] = self.ssid_len.min(32);
        out[23] = self.note_len.min(32);
        out[24..28].copy_from_slice(&self.tx_frames.to_le_bytes());
        out[28..32].copy_from_slice(&self.rx_frames.to_le_bytes());
        out[32..64].copy_from_slice(&self.ssid);
        out[64..96].copy_from_slice(&self.note);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < WIFI_REPLY_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != WIFI_MAGIC {
            return None;
        }
        let mut bssid = [0u8; 6];
        let mut ipv4 = [0u8; 4];
        let mut ssid = [0u8; 32];
        let mut note = [0u8; 32];
        bssid.copy_from_slice(&bytes[8..14]);
        ipv4.copy_from_slice(&bytes[14..18]);
        ssid.copy_from_slice(&bytes[32..64]);
        note.copy_from_slice(&bytes[64..96]);
        Some(Self {
            stage: WifiLinkStage::from_u8(bytes[4]),
            channel: bytes[5],
            rssi_dbm: bytes[6] as i8,
            ap_count: bytes[7],
            bssid,
            ipv4,
            http_status: u16::from_le_bytes(bytes[18..20].try_into().ok()?),
            https_status: u16::from_le_bytes(bytes[20..22].try_into().ok()?),
            tx_frames: u32::from_le_bytes(bytes[24..28].try_into().ok()?),
            rx_frames: u32::from_le_bytes(bytes[28..32].try_into().ok()?),
            ssid_len: bytes[22].min(32),
            ssid,
            note_len: bytes[23].min(32),
            note,
        })
    }
}

/// Opcode byte for `hoki-audiod` <-> `hoki-chatd` 16 kHz s16le PCM streaming (`"HPC1"`).
pub const PCM_OP_MIC_FRAME: u8 = 1;
pub const PCM_OP_SPK_FRAME: u8 = 2;
pub const PCM_OP_SET_ROUTE: u8 = 3;
pub const PCM_OP_SET_STREAMING: u8 = 4;
/// Internal `bt_thread` -> `hoki-audiod` main thread notification of BT eSCO audio link state:
/// payload byte `[5]` = `1` (up) / `0` (down), bytes `[6..8]` = `rate_hz: u16` LE (8000 or 16000).
pub const PCM_OP_SCO_STATE: u8 = 5;
/// `hoki-chatd` <-> `hoki-audiod` persistent config IPC (TLV payload after 8-byte `HPC1` header).
pub const PCM_OP_CFG_LOAD: u8 = 6;
pub const PCM_OP_CFG_SAVE: u8 = 7;
/// Immediately discard queued speaker/BT playback frames (e.g. user barge-in).
pub const PCM_OP_FLUSH_SPK: u8 = 8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pmic_request_roundtrip() {
        for req in [
            PmicRequest::GetTelemetry,
            PmicRequest::PlayHaptic { pattern: HapticPattern::Heartbeat, strength_pct: 85 },
            PmicRequest::StopHaptic,
            PmicRequest::Reboot { bootloader: true },
            PmicRequest::Reboot { bootloader: false },
        ] {
            let enc = req.encode();
            assert_eq!(PmicRequest::decode(&enc), Some(req));
        }
        assert_eq!(PmicRequest::decode(&[0; 4]), None);
    }

    #[test]
    fn pmic_telemetry_roundtrip() {
        let t = PmicTelemetry {
            rtc_epoch_secs: 1_765_550_400,
            soc_pct: 84,
            hw_present: true,
            charging: true,
            pon_keys: 0x01,
            vbatt_mv: 4185,
            ibatt_ma: -240,
            temp_deci_c: 312,
            haptics_count: 17,
            last_status: 0,
        };
        assert_eq!(PmicTelemetry::decode(&t.encode()), Some(t));
    }

    #[test]
    fn input_event_roundtrip() {
        for ev in [
            InputEvent::Button { id: ButtonId::Crown, pressed: true },
            InputEvent::Button { id: ButtonId::Bottom, pressed: false },
            InputEvent::TouchDown { slot: 0, x: 208, y: 120, pressure: 42 },
            InputEvent::TouchMove { slot: 1, x: 300, y: 250, pressure: 15 },
            InputEvent::TouchUp { slot: 0 },
            InputEvent::Palm,
            InputEvent::Status { gpio_hw: true, touch_hw: true, touch_bus: 2 },
        ] {
            let enc = ev.encode();
            assert_eq!(InputEvent::decode(&enc), Some(ev));
        }
    }

    #[test]
    fn audio_request_and_telemetry_roundtrip() {
        for req in [
            AudioRequest::GetStatus,
            AudioRequest::SetCapture { active: true },
            AudioRequest::SetListen { armed: false },
            AudioRequest::ResetWakeCount,
            AudioRequest::PlayChime,
        ] {
            assert_eq!(AudioRequest::decode(&req.encode()), Some(req));
        }
        let tel = AudioTelemetry {
            adsp_online: true,
            mic_live: true,
            lsm_ready: false,
            capture_on: true,
            listen_armed: true,
            voice_active: false,
            speaker_live: true,
            wcnss_online: true,
            bt_hci_ok: true,
            nfc_ok: true,
            bg_online: false,
            dbfs_neg: 48,
            rms_level: 320,
            peak_level: 880,
            frame_count: 42,
            wake_count: 3,
            wcnss_ver: [1, 5, 1, 2],
            nfc_nci_ver: 0x20,
            nfc_mfr_id: 0x04,
            tfa_rev: 0x0b97,
            tfa_status: 0xd85e,
            stage: 5,
            bars: [5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 65, 70, 75, 80],
        };
        assert_eq!(AudioTelemetry::decode(&tel.encode()), Some(tel));
    }
}
