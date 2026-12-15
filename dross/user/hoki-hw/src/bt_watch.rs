// SPDX-License-Identifier: GPL-2.0-only
//! Multi-device Bluetooth controller (`BtWatch`) for Fossil Gen 6 (SDM429W / `hoki`)
//! over discrete QCA WCN3990 ("Cherokee") on BLSP2 UART2 (`uartdm`).
//!
//! Reuses `qca-bt`, `bt-host`, and `hfp` to support:
//! - **BR/EDR + BLE discovery & device classification** (`Headset`, `Keyboard`, `Other`).
//! - **Headset (e.g., AirPods Pro 3)**: Classic BR/EDR SSP connect (`bt_host::classic::Link`),
//!   SDP HFP 1.8 Audio Gateway (`bt_host::sdp::Server::hands_free`), RFCOMM AT channel +
//!   `hfp::ag::Ag`, `Setup_Synchronous_Connection` eSCO (`bt_host::sco`), and **HCI-over-UART SCO**
//!   (`qca_bt::h4::PacketType::Sco`) bidirectional audio with a pure-Rust **CVSD 8 kHz codec**
//!   (Core Spec Vol 2 Part B §9) and **8 kHz <-> 16 kHz 2x resampler** for `hoki-audiod`.
//! - **Keyboard (Classic HIDP with SSP + BLE HID-over-GATT)**:
//!   - Classic BR/EDR HIDP with Secure Simple Pairing (`Write_Simple_Pairing_Mode`,
//!     `IO_Capability_Request_Reply` `DisplayOnly = 0x00`, `User_Passkey_Notification` `0x3B`
//!     exposing the 6-digit passkey for the watch UI, `Set_Connection_Encryption`, L2CAP PSM
//!     `0x0011`/`0x0013` reusing `bt_host::hidp::channels::Channels` + `Boot`).
//!   - BLE HID-over-GATT boot protocol (`bt_host::hid::Hid` over `bt_host::Host`).
//! - **Fixed-size binary IPC wire codecs** (`BtRequest`, `BtTelemetry`, `BtDeviceInfo`)
//!   ready for `hoki-btd` <-> `oscar-watch`.
//!
//! ## WCN3990 SCO-over-HCI Routing
//!
//! By default some Qualcomm WCN3990 NVM files (`crnv21.bin`, NVM Tag 28 / `0x001C`) route
//! SCO/eSCO audio to the chip's PCM/SLIMbus interface. To route SCO/eSCO audio over the
//! 4-wire HCI UART (`H4 PacketType::Sco = 0x03`), send the Qualcomm vendor command
//! **`HCI_VS_WRITE_SCO_PCM_INT_PARAM` (`opcode = 0xFC1C`)** with 5 parameter bytes
//! `[0x01, 0x00, 0x00, 0x00, 0x00]` (byte 0 `SCO_Routing = 0x01` selects HCI transport
//! instead of `0x00` PCM/I2S) after `HCI_Reset`, plus standard
//! `Write_Synchronous_Flow_Control_Enable` (`0x0C2F`, `[0x01]`). [`BtWatch`] queues both
//! automatically once [`bt_host::Host`] finishes initialization.

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bt_host::att::Uuid;
use bt_host::classic::{self, Admission, Config as ClassicConfig, Link as ClassicLink};
use bt_host::discovery::{Device as DiscoveredDevice, Transport};
use bt_host::hci::{
    self, Boundary, Command, Event as HciEvent, PACKET_TYPE_ACL, PacketType as HostPacketType,
};
use bt_host::hid::{
    self, Hid as BleHid, Inputs as BleHidInputs, Outcome as BleHidOutcome, Request as BleHidRequest,
};
use bt_host::hidp::{Device as HidpRole, Input as HidpInput, channels::Channels as HidpChannels};
use bt_host::host::{
    Config as HostConfig, ConnectConfig, DiscoveryConfig, Host, HostEvent, State as HostState,
};
use bt_host::l2cap;
use bt_host::sco;
use bt_host::smp::Bond as BleBond;
use bt_host::{Address, AddressKind, Error as BtError, Peer};
use hfp::ag::{Ag, Asked, Config as AgConfig, Out as AgOut, State as AgState};
use hfp::features::{self, Codec};
use qca_bt::h4::PacketType as H4PacketType;
use qca_bt::link::{Link as QcaLink, LinkError};
use qca_bt::port::Port;

// ---------------------------------------------------------------------------
// HCI Constants & WCN3990 Vendor Commands
// ---------------------------------------------------------------------------

/// Qualcomm WCN3990 ("Cherokee") vendor command to route SCO/eSCO over HCI UART (`0x01`)
/// instead of PCM/SLIMbus (`0x00`). Params: `[sco_routing, pcm_rate, frame_sync, sync_mode, clk_mode]`.
/// (Alternatively configured statically in `crnv21.bin` NVM Tag 28 / `0x001C`.)
pub const QCA_VS_WRITE_SCO_PCM_INT_PARAM: u16 = 0xFC1C;
/// HCI `Write_Synchronous_Flow_Control_Enable` (Core Spec Vol 4 Part E §7.3.37).
pub const HCI_OP_WRITE_SYNC_FLOW_CONTROL: u16 = 0x0C2F;
/// HCI `Set_Connection_Encryption` (Core Spec Vol 4 Part E §7.1.16).
pub const HCI_OP_SET_CONNECTION_ENCRYPTION: u16 = 0x0413;
/// HCI `PIN_Code_Request_Negative_Reply` (Core Spec Vol 4 Part E §7.1.15).
pub const HCI_OP_PIN_CODE_NEG_REPLY: u16 = 0x040E;

/// HCI event code `PIN_Code_Request` (Core Spec Vol 4 Part E §7.7.22).
pub const HCI_EV_PIN_CODE_REQUEST: u8 = 0x16;

/// SSP I/O Capability `DisplayOnly` (Core Spec Vol 4 Part E §7.1.29):
/// paired with a `KeyboardOnly` keyboard, triggers 6-digit passkey display on the watch
/// (`User_Passkey_Notification` `0x3B`) typed on the keyboard.
pub const IO_CAPABILITY_DISPLAY_ONLY: u8 = 0x00;
/// SSP Authentication Requirement: MITM Protection Required + General Bonding (`0x05`).
pub const AUTH_MITM_GENERAL_BONDING: u8 = 0x05;

/// Comprehensive HCI `Set_Event_Mask` covering LE, Inquiry/EIR, Remote Name, BR/EDR
/// Connection/Auth/Encryption, SSP (including `User_Passkey_Notification` bit 58),
/// and Synchronous Connection Complete/Changed (bits 43-44).
pub const WATCH_EVENT_MASK: u64 = hci::SECURITY_EVENT_MASK
    | (1 << 2)  // Connection Complete (0x03)
    | (1 << 3)  // Connection Request (0x04)
    | (1 << 5)  // Authentication Complete (0x06)
    | (1 << 6)  // Remote Name Request Complete (0x07)
    | (1 << 21) // PIN Code Request (0x16)
    | (1 << 22) // Link Key Request (0x17)
    | (1 << 23) // Link Key Notification (0x18)
    | (1 << 43) // Synchronous Connection Complete (0x2C)
    | (1 << 44) // Synchronous Connection Changed (0x2D)
    | (1 << 48) // IO Capability Request (0x31)
    | (1 << 49) // IO Capability Response (0x32)
    | (1 << 50) // User Confirmation Request (0x33)
    | (1 << 51) // User Passkey Request (0x34)
    | (1 << 53) // Simple Pairing Complete (0x36)
    | (1 << 58); // User Passkey Notification (0x3B)

/// Encode an HCI command payload (without H4 type byte): `[op_lo, op_hi, len, params...]`.
pub fn encode_hci_cmd(opcode: u16, params: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + params.len());
    out.extend_from_slice(&opcode.to_le_bytes());
    out.push(params.len() as u8);
    out.extend_from_slice(params);
    out
}

/// Encode WCN3990 `HCI_VS_WRITE_SCO_PCM_INT_PARAM` (`0xFC1C`) selecting HCI-over-UART SCO routing (`0x01`).
pub fn encode_qca_sco_over_hci() -> Vec<u8> {
    encode_hci_cmd(QCA_VS_WRITE_SCO_PCM_INT_PARAM, &[0x01, 0x00, 0x00, 0x00, 0x00])
}

/// Encode `Write_Synchronous_Flow_Control_Enable` (`0x0C2F`).
pub fn encode_write_sync_flow_control(enable: bool) -> Vec<u8> {
    encode_hci_cmd(HCI_OP_WRITE_SYNC_FLOW_CONTROL, &[u8::from(enable)])
}

/// Encode `Write_Class_Of_Device` (`0x0C24`): Wearable Wristwatch + Audio/Telephony/Capturing (`0x5A0704`).
pub fn encode_write_class_of_device(cod: [u8; 3]) -> Vec<u8> {
    encode_hci_cmd(0x0C24, &cod)
}

/// Encode `Write_Local_Name` (`0x0C13`): 248-byte NUL-padded UTF-8 name.
pub fn encode_write_local_name(name: &str) -> Vec<u8> {
    let mut buf = [0u8; 248];
    let n = name.as_bytes().len().min(247);
    buf[..n].copy_from_slice(&name.as_bytes()[..n]);
    encode_hci_cmd(0x0C13, &buf)
}

/// Encode `Write_Scan_Enable` (`0x0C1A`): `0x02` = Page Scan enabled (connectable).
pub fn encode_write_scan_enable(mode: u8) -> Vec<u8> {
    encode_hci_cmd(0x0C1A, &[mode])
}

/// Encode `Set_Connection_Encryption` (`0x0413`).
pub fn encode_set_connection_encryption(handle: u16, enable: bool) -> Vec<u8> {
    let [lo, hi] = (handle & 0x0FFF).to_le_bytes();
    encode_hci_cmd(HCI_OP_SET_CONNECTION_ENCRYPTION, &[lo, hi, u8::from(enable)])
}

// ---------------------------------------------------------------------------
// HCI SCO Framing (Core Spec Vol 4 Part E §5.4.3)
// ---------------------------------------------------------------------------

/// Default EV3/2-EV3 SCO payload size: 60 bytes = 30 samples of 16-bit 8 kHz PCM (3.75 ms)
/// or 60 bytes of raw CVSD (7.5 ms).
pub const DEFAULT_SCO_PACKET_BYTES: usize = 60;

/// Parsed HCI synchronous (SCO/eSCO) data header (3 bytes, without H4 type byte `0x03`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScoHeader {
    pub handle: u16,
    /// Packet Status Flag (`0` = correctly received, `1` = possibly invalid, `2` = no data, `3` = partially lost).
    pub packet_status: u8,
    pub length: u8,
}

/// Parse an HCI SCO packet (without H4 `0x03` indicator byte).
pub fn parse_sco_packet(packet: &[u8]) -> Option<(ScoHeader, &[u8])> {
    if packet.len() < 3 {
        return None;
    }
    let word = u16::from_le_bytes([packet[0], packet[1]]);
    let length = packet[2];
    if packet.len() != 3 + usize::from(length) {
        return None;
    }
    Some((
        ScoHeader {
            handle: word & 0x0FFF,
            packet_status: ((word >> 12) & 0x03) as u8,
            length,
        },
        &packet[3..],
    ))
}

/// Encode an HCI SCO packet (without H4 `0x03` indicator byte).
pub fn encode_sco_packet(handle: u16, payload: &[u8]) -> Option<Vec<u8>> {
    let len = u8::try_from(payload.len()).ok()?;
    let mut out = Vec::with_capacity(3 + payload.len());
    out.extend_from_slice(&(handle & 0x0FFF).to_le_bytes());
    out.push(len);
    out.extend_from_slice(payload);
    Some(out)
}

/// Format of SCO payloads exchanged with the controller over HCI UART.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoFormat {
    /// Controller transcodes air CVSD <-> 16-bit LE Linear PCM at 8 kHz (`Voice::Cvsd = 0x0060`).
    LinearPcm8k,
    /// Raw 64 kbit/s CVSD bitstream over HCI SCO (1 byte = 8 CVSD bits = 1 sample at 8 kHz),
    /// encoded/decoded in software by [`CvsdEncoder`] / [`CvsdDecoder`].
    RawCvsd,
}

// ---------------------------------------------------------------------------
// Pure-Rust CVSD 8 kHz Encoder / Decoder (Bluetooth Core Spec Vol 2 Part B §9)
// + 8 kHz <-> 16 kHz 2x Resampler
// ---------------------------------------------------------------------------

const CVSD_SHIFT: i32 = 10;
const CVSD_ACC_MIN: i32 = -32_768 << CVSD_SHIFT;
const CVSD_ACC_MAX: i32 = 32_767 << CVSD_SHIFT;
/// Core Spec Vol 2 Part B Table 9.1: `delta_min = 10` (in 16-bit PCM units, Q10 scaled).
const CVSD_DELTA_MIN: i32 = 10 << CVSD_SHIFT;
/// Core Spec Vol 2 Part B Table 9.1: `delta_max = 1280` (in 16-bit PCM units, Q10 scaled).
const CVSD_DELTA_MAX: i32 = 1_280 << CVSD_SHIFT;
/// `h = 1 - 2^-5` (principal integrator decay shift = 5).
const CVSD_H_DECAY_SHIFT: i32 = 5;
/// `beta = 1 - 2^-10` (syllabic step-size decay shift = 10).
const CVSD_BETA_DECAY_SHIFT: i32 = 10;

/// Bluetooth Core Spec Vol 2 Part B §9.2 CVSD step state (64 kHz bit clock).
#[derive(Clone, Copy, Debug)]
struct CvsdCore {
    /// Principal integrator accumulator `x_hat` in Q10 fixed-point (`[-32768<<10, 32767<<10]`).
    acc: i32,
    /// Syllabic step size `delta` in Q10 fixed-point (`[10<<10, 1280<<10]`).
    delta: i32,
    /// Last 4 output bits (`J = 4`, `K = 4`) in bits 3:0.
    shift_reg: u8,
}

impl CvsdCore {
    const fn new() -> Self {
        Self { acc: 0, delta: CVSD_DELTA_MIN, shift_reg: 0x05 }
    }

    /// Update syllabic step size `delta(k)` and accumulator `x_hat(k)` for one CVSD bit `b`
    /// (`b = 0` -> positive step `+delta`, `b = 1` -> negative step `-delta`, Core Spec §9.2).
    /// Returns the reconstructed 16-bit sample at this 64 kHz tick.
    #[inline]
    fn step(&mut self, bit: u8) -> i16 {
        self.shift_reg = ((self.shift_reg << 1) | (bit & 1)) & 0x0F;
        if self.shift_reg == 0x0F || self.shift_reg == 0x00 {
            self.delta = (self.delta + CVSD_DELTA_MIN).min(CVSD_DELTA_MAX);
        } else {
            self.delta = (self.delta - (self.delta >> CVSD_BETA_DECAY_SHIFT)).max(CVSD_DELTA_MIN);
        }
        let step = if bit == 0 { self.delta } else { -self.delta };
        let y = (self.acc + step).clamp(CVSD_ACC_MIN, CVSD_ACC_MAX);
        // Symmetric decay `y * (1 - 2^-5)` without negative arithmetic-shift DC bias.
        self.acc = y - (y / (1 << CVSD_H_DECAY_SHIFT));
        (y >> CVSD_SHIFT).clamp(-32_768, 32_767) as i16
    }
}

/// Pure-Rust Bluetooth CVSD encoder: 8 kHz signed 16-bit PCM -> 64 kbit/s CVSD bytes
/// (1 byte = 8 LSB-first bits per 8 kHz sample, using 8x linear interpolation to 64 kHz).
#[derive(Clone, Copy, Debug)]
pub struct CvsdEncoder {
    core: CvsdCore,
    prev_pcm: i16,
}

impl Default for CvsdEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl CvsdEncoder {
    pub const fn new() -> Self {
        Self { core: CvsdCore::new(), prev_pcm: 0 }
    }

    pub fn reset(&mut self) {
        self.core = CvsdCore::new();
        self.prev_pcm = 0;
    }

    /// Encode one 8 kHz PCM sample into 8 CVSD bits packed LSB-first into 1 byte.
    pub fn encode_sample(&mut self, sample: i16) -> u8 {
        let s0 = i32::from(self.prev_pcm);
        let s1 = i32::from(sample);
        self.prev_pcm = sample;
        let mut byte = 0u8;
        for i in 0..8i32 {
            // Linear 8x upsampling between `s0` and `s1` at tick `(i + 1) / 8`.
            let interp = s0 + (((s1 - s0) * (i + 1)) >> 3);
            let target_q10 = interp << CVSD_SHIFT;
            // Core Spec §9.2: b(k) = 0 if x(k) >= x_hat(k-1), else 1.
            let bit = u8::from(target_q10 < self.core.acc);
            let _ = self.core.step(bit);
            byte |= bit << (i as u8);
        }
        byte
    }

    /// Encode a slice of 8 kHz PCM samples into `out` (1 byte per input sample).
    pub fn encode(&mut self, pcm_8k: &[i16], out: &mut Vec<u8>) {
        out.reserve(pcm_8k.len());
        for &s in pcm_8k {
            out.push(self.encode_sample(s));
        }
    }
}

/// Pure-Rust Bluetooth CVSD decoder: 64 kbit/s CVSD bytes -> 8 kHz signed 16-bit PCM
/// (8 LSB-first bits per byte, boxcar-decimated 8x from 64 kHz to 8 kHz).
#[derive(Clone, Copy, Debug)]
pub struct CvsdDecoder {
    core: CvsdCore,
}

impl Default for CvsdDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl CvsdDecoder {
    pub const fn new() -> Self {
        Self { core: CvsdCore::new() }
    }

    pub fn reset(&mut self) {
        self.core = CvsdCore::new();
    }

    /// Decode 1 CVSD byte (8 LSB-first bits at 64 kHz) into one 8 kHz PCM sample.
    pub fn decode_byte(&mut self, byte: u8) -> i16 {
        let mut sum = 0i32;
        for i in 0..8u8 {
            let bit = (byte >> i) & 1;
            sum += i32::from(self.core.step(bit));
        }
        (sum / 8).clamp(-32_768, 32_767) as i16
    }

    /// Decode CVSD bytes into `out` (1 sample per input byte).
    pub fn decode(&mut self, cvsd: &[u8], out: &mut Vec<i16>) {
        out.reserve(cvsd.len());
        for &b in cvsd {
            out.push(self.decode_byte(b));
        }
    }
}

/// Streaming 8 kHz -> 16 kHz linear 2x upsampler preserving continuity across SCO packets.
#[derive(Clone, Copy, Debug, Default)]
pub struct Resampler8to16 {
    prev: i16,
    primed: bool,
}

impl Resampler8to16 {
    pub const fn new() -> Self {
        Self { prev: 0, primed: false }
    }

    pub fn reset(&mut self) {
        self.prev = 0;
        self.primed = false;
    }

    /// Upsample 8 kHz samples into `out_16k` (appends `2 * input.len()` samples).
    pub fn push(&mut self, input_8k: &[i16], out_16k: &mut Vec<i16>) {
        out_16k.reserve(input_8k.len() * 2);
        for &s in input_8k {
            let prev = if self.primed { self.prev } else { s };
            self.primed = true;
            let mid = ((i32::from(prev) + i32::from(s)) / 2) as i16;
            out_16k.push(mid);
            out_16k.push(s);
            self.prev = s;
        }
    }
}

/// 16 kHz -> 8 kHz 2x half-band boxcar downsampler (appends `input_16k.len() / 2` samples).
pub fn downsample_16k_to_8k(input_16k: &[i16], out_8k: &mut Vec<i16>) {
    out_8k.reserve(input_16k.len() / 2);
    for pair in input_16k.chunks_exact(2) {
        out_8k.push(((i32::from(pair[0]) + i32::from(pair[1])) / 2) as i16);
    }
}

// ---------------------------------------------------------------------------
// Device Classification & IPC Wire Codecs (for `oscar-watch` <-> `hoki-btd`)
// ---------------------------------------------------------------------------

pub const BT_MAGIC: u32 = 0x4842_5431; // "HBT1"
pub const BT_REQ_BYTES: usize = 16;
pub const BT_REPLY_BYTES: usize = 64;
pub const BT_DEVICE_INFO_BYTES: usize = 48;
pub const BT_MAX_NAME_LEN: usize = 32;
pub const BT_MAX_DEVICES: usize = 32;

/// High-level watch Bluetooth device category.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum BtDeviceClass {
    #[default]
    Other = 0,
    Headset = 1,
    Keyboard = 2,
}

impl BtDeviceClass {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Other),
            1 => Some(Self::Headset),
            2 => Some(Self::Keyboard),
            _ => None,
        }
    }
}

/// Transport type on the watch IPC wire.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum BtTransport {
    #[default]
    Classic = 0,
    Le = 1,
}

impl BtTransport {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Classic),
            1 => Some(Self::Le),
            _ => None,
        }
    }
}

impl From<Transport> for BtTransport {
    fn from(t: Transport) -> Self {
        match t {
            Transport::Classic => Self::Classic,
            Transport::Le => Self::Le,
        }
    }
}

/// Classify a discovered Bluetooth device as `Keyboard`, `Headset`, or `Other`
/// from its Class of Device (BR/EDR), GAP Appearance (BLE), and advertised 16-bit UUIDs.
pub fn classify_device(dev: &DiscoveredDevice) -> BtDeviceClass {
    // 1. Check Keyboard / HID first.
    let cod_is_keyboard = dev.class_of_device.is_some_and(|cod| {
        let major = (cod >> 8) & 0x1F;
        let minor_kbd = (cod >> 6) & 0x01 != 0;
        major == 0x05 && minor_kbd
    });
    let cod_is_mouse_only = dev.class_of_device.is_some_and(|cod| {
        let major = (cod >> 8) & 0x1F;
        let minor_bits = (cod >> 6) & 0x03;
        major == 0x05 && minor_bits == 0x02
    });
    let app_is_keyboard = matches!(dev.appearance, Some(0x03C1 | 0x03C0));
    let app_is_mouse = matches!(dev.appearance, Some(0x03C2));
    let has_hid_uuid = dev.services.iter().any(|&u| u == 0x1812 || u == 0x1124);

    if cod_is_keyboard || app_is_keyboard || (has_hid_uuid && !cod_is_mouse_only && !app_is_mouse) {
        return BtDeviceClass::Keyboard;
    }

    // 2. Check Headset / Headphones / Hands-Free / A2DP Audio.
    const AUDIO_UUIDS: &[u16] = &[
        0x1108, // Headset (HSP)
        0x110B, // Audio Sink (A2DP)
        0x110D, // Advanced Audio Distribution
        0x110E, // A/V Remote Control (AVRCP)
        0x111E, // Hands-Free (HFP HF)
        0x111F, // Hands-Free Audio Gateway (HFP AG)
        0x1131, // Headset HS
        0x184E, // Audio Stream Control Service (LE Audio)
        0x1853, // Common Audio Service (LE Audio)
    ];
    let has_audio_uuid = dev.services.iter().any(|u| AUDIO_UUIDS.contains(u));
    let app_is_audio = dev.appearance.is_some_and(|a| (0x0840..=0x087F).contains(&a));
    let cod_is_headset = dev.class_of_device.is_some_and(|cod| {
        let major = (cod >> 8) & 0x1F;
        let minor = (cod >> 2) & 0x3F;
        // Major 0x04 = Audio/Video; minor 1=Wearable Headset, 2=Hands-free, 5=Loudspeaker,
        // 6=Headphones, 7=Portable Audio, 10=HiFi Audio.
        major == 0x04 && matches!(minor, 0x01 | 0x02 | 0x05 | 0x06 | 0x07 | 0x0A)
    });

    if cod_is_headset || app_is_audio || has_audio_uuid {
        return BtDeviceClass::Headset;
    }

    BtDeviceClass::Other
}

/// Fixed-size IPC record describing one discovered or paired Bluetooth device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BtDeviceInfo {
    pub addr: [u8; 6],
    pub addr_type: u8,
    pub transport: BtTransport,
    pub class: BtDeviceClass,
    /// Signal strength in dBm (`127` = unavailable).
    pub rssi: i8,
    pub paired: bool,
    pub connected: bool,
    pub name_len: u8,
    pub name: [u8; BT_MAX_NAME_LEN],
}

impl Default for BtDeviceInfo {
    fn default() -> Self {
        Self {
            addr: [0; 6],
            addr_type: 0,
            transport: BtTransport::Classic,
            class: BtDeviceClass::Other,
            rssi: 127,
            paired: false,
            connected: false,
            name_len: 0,
            name: [0; BT_MAX_NAME_LEN],
        }
    }
}

impl BtDeviceInfo {
    pub fn from_discovered(dev: &DiscoveredDevice, paired: bool, connected: bool) -> Self {
        let mut info = Self {
            addr: dev.address.0,
            addr_type: dev.address_type,
            transport: BtTransport::from(dev.transport),
            class: classify_device(dev),
            rssi: dev.rssi.unwrap_or(127),
            paired,
            connected,
            name_len: 0,
            name: [0; BT_MAX_NAME_LEN],
        };
        if let Some(name) = dev.name.as_deref() {
            info.set_name(name);
        }
        info
    }

    pub fn set_name(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let mut len = bytes.len().min(BT_MAX_NAME_LEN);
        // Never split a UTF-8 codepoint.
        while len > 0 && core::str::from_utf8(&bytes[..len]).is_err() {
            len -= 1;
        }
        self.name = [0; BT_MAX_NAME_LEN];
        self.name[..len].copy_from_slice(&bytes[..len]);
        self.name_len = len as u8;
    }

    pub fn name_str(&self) -> &str {
        let len = usize::from(self.name_len).min(BT_MAX_NAME_LEN);
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }

    pub fn encode(&self) -> [u8; BT_DEVICE_INFO_BYTES] {
        let mut out = [0u8; BT_DEVICE_INFO_BYTES];
        out[0..4].copy_from_slice(&BT_MAGIC.to_le_bytes());
        out[4..10].copy_from_slice(&self.addr);
        out[10] = self.addr_type;
        out[11] = self.transport as u8;
        out[12] = self.class as u8;
        out[13] = self.rssi as u8;
        out[14] = u8::from(self.paired) | (u8::from(self.connected) << 1);
        out[15] = self.name_len.min(BT_MAX_NAME_LEN as u8);
        out[16..48].copy_from_slice(&self.name);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < BT_DEVICE_INFO_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != BT_MAGIC {
            return None;
        }
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&bytes[4..10]);
        let mut name = [0u8; BT_MAX_NAME_LEN];
        name.copy_from_slice(&bytes[16..48]);
        let flags = bytes[14];
        Some(Self {
            addr,
            addr_type: bytes[10],
            transport: BtTransport::from_u8(bytes[11])?,
            class: BtDeviceClass::from_u8(bytes[12])?,
            rssi: bytes[13] as i8,
            paired: (flags & 1) != 0,
            connected: (flags & 2) != 0,
            name_len: bytes[15].min(BT_MAX_NAME_LEN as u8),
            name,
        })
    }
}

/// Request from `oscar-watch` UI to `hoki-btd`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BtRequest {
    GetTelemetry,
    StartScan,
    StopScan,
    ConnectHeadset { addr: [u8; 6], pair: bool },
    DisconnectHeadset,
    SetHeadsetAudio { active: bool },
    ConnectKeyboard { addr: [u8; 6], addr_type: u8, transport: BtTransport, pair: bool },
    DisconnectKeyboard,
    ConfirmPasskey { accept: bool },
    GetDevice { index: u8 },
}

impl BtRequest {
    pub fn encode(self) -> [u8; BT_REQ_BYTES] {
        let mut out = [0u8; BT_REQ_BYTES];
        out[0..4].copy_from_slice(&BT_MAGIC.to_le_bytes());
        match self {
            Self::GetTelemetry => out[4] = 1,
            Self::StartScan => out[4] = 2,
            Self::StopScan => out[4] = 3,
            Self::ConnectHeadset { addr, pair } => {
                out[4] = 4;
                out[5] = u8::from(pair);
                out[6..12].copy_from_slice(&addr);
            }
            Self::DisconnectHeadset => out[4] = 5,
            Self::SetHeadsetAudio { active } => {
                out[4] = 6;
                out[5] = u8::from(active);
            }
            Self::ConnectKeyboard { addr, addr_type, transport, pair } => {
                out[4] = 7;
                out[5] = u8::from(pair);
                out[6..12].copy_from_slice(&addr);
                out[12] = addr_type;
                out[13] = transport as u8;
            }
            Self::DisconnectKeyboard => out[4] = 8,
            Self::ConfirmPasskey { accept } => {
                out[4] = 9;
                out[5] = u8::from(accept);
            }
            Self::GetDevice { index } => {
                out[4] = 10;
                out[5] = index;
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < BT_REQ_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != BT_MAGIC {
            return None;
        }
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&bytes[6..12]);
        match bytes[4] {
            1 => Some(Self::GetTelemetry),
            2 => Some(Self::StartScan),
            3 => Some(Self::StopScan),
            4 => Some(Self::ConnectHeadset { addr, pair: bytes[5] != 0 }),
            5 => Some(Self::DisconnectHeadset),
            6 => Some(Self::SetHeadsetAudio { active: bytes[5] != 0 }),
            7 => Some(Self::ConnectKeyboard {
                addr,
                addr_type: bytes[12],
                transport: BtTransport::from_u8(bytes[13])?,
                pair: bytes[5] != 0,
            }),
            8 => Some(Self::DisconnectKeyboard),
            9 => Some(Self::ConfirmPasskey { accept: bytes[5] != 0 }),
            10 => Some(Self::GetDevice { index: bytes[5] }),
            _ => None,
        }
    }
}

/// Overall Bluetooth controller state reported in [`BtTelemetry`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum BtState {
    #[default]
    Off = 0,
    Booting = 1,
    Ready = 2,
    Scanning = 3,
    Fault = 4,
}

impl BtState {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Off),
            1 => Some(Self::Booting),
            2 => Some(Self::Ready),
            3 => Some(Self::Scanning),
            4 => Some(Self::Fault),
            _ => None,
        }
    }
}

/// Fixed-size live Bluetooth telemetry snapshot for `oscar-watch`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BtTelemetry {
    pub state: BtState,
    pub wcn3990_online: bool,
    pub scanning: bool,
    pub headset_connected: bool,
    pub headset_audio_live: bool,
    pub keyboard_connected: bool,
    /// True while a 6-digit passkey should be displayed on the watch face (Classic SSP `0x3B` or BLE).
    pub passkey_active: bool,
    /// True while user must accept/reject a numeric comparison on the watch face.
    pub confirm_active: bool,
    pub discovered_count: u8,
    /// Active SCO codec ID (`0` = none, `1` = CVSD 8 kHz, `2` = mSBC 16 kHz).
    pub sco_codec: u8,
    pub last_error: u8,
    /// 6-digit passkey (`0..=999_999`) when `passkey_active` or `confirm_active`.
    pub passkey: u32,
    pub local_addr: [u8; 6],
    pub headset_addr: [u8; 6],
    pub keyboard_addr: [u8; 6],
    pub sco_rx_packets: u32,
    pub sco_tx_packets: u32,
    pub hid_reports: u32,
    pub soc_rom_ver: u16,
    pub soc_patch_ver: u16,
}

impl BtTelemetry {
    pub fn encode(self) -> [u8; BT_REPLY_BYTES] {
        let mut out = [0u8; BT_REPLY_BYTES];
        out[0..4].copy_from_slice(&BT_MAGIC.to_le_bytes());
        out[4] = self.state as u8;
        out[5] = u8::from(self.wcn3990_online)
            | (u8::from(self.scanning) << 1)
            | (u8::from(self.headset_connected) << 2)
            | (u8::from(self.headset_audio_live) << 3)
            | (u8::from(self.keyboard_connected) << 4)
            | (u8::from(self.passkey_active) << 5)
            | (u8::from(self.confirm_active) << 6);
        out[6] = self.discovered_count;
        out[7] = self.sco_codec;
        out[8] = self.last_error;
        out[12..16].copy_from_slice(&self.passkey.to_le_bytes());
        out[16..22].copy_from_slice(&self.local_addr);
        out[22..28].copy_from_slice(&self.headset_addr);
        out[28..34].copy_from_slice(&self.keyboard_addr);
        out[36..40].copy_from_slice(&self.sco_rx_packets.to_le_bytes());
        out[40..44].copy_from_slice(&self.sco_tx_packets.to_le_bytes());
        out[44..48].copy_from_slice(&self.hid_reports.to_le_bytes());
        out[48..50].copy_from_slice(&self.soc_rom_ver.to_le_bytes());
        out[50..52].copy_from_slice(&self.soc_patch_ver.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < BT_REPLY_BYTES {
            return None;
        }
        if u32::from_le_bytes(bytes[0..4].try_into().ok()?) != BT_MAGIC {
            return None;
        }
        let f = bytes[5];
        let mut local_addr = [0u8; 6];
        let mut headset_addr = [0u8; 6];
        let mut keyboard_addr = [0u8; 6];
        local_addr.copy_from_slice(&bytes[16..22]);
        headset_addr.copy_from_slice(&bytes[22..28]);
        keyboard_addr.copy_from_slice(&bytes[28..34]);
        Some(Self {
            state: BtState::from_u8(bytes[4])?,
            wcn3990_online: (f & 1) != 0,
            scanning: (f & 2) != 0,
            headset_connected: (f & 4) != 0,
            headset_audio_live: (f & 8) != 0,
            keyboard_connected: (f & 16) != 0,
            passkey_active: (f & 32) != 0,
            confirm_active: (f & 64) != 0,
            discovered_count: bytes[6],
            sco_codec: bytes[7],
            last_error: bytes[8],
            passkey: u32::from_le_bytes(bytes[12..16].try_into().ok()?),
            local_addr,
            headset_addr,
            keyboard_addr,
            sco_rx_packets: u32::from_le_bytes(bytes[36..40].try_into().ok()?),
            sco_tx_packets: u32::from_le_bytes(bytes[40..44].try_into().ok()?),
            hid_reports: u32::from_le_bytes(bytes[44..48].try_into().ok()?),
            soc_rom_ver: u16::from_le_bytes(bytes[48..50].try_into().ok()?),
            soc_patch_ver: u16::from_le_bytes(bytes[50..52].try_into().ok()?),
        })
    }
}

// ---------------------------------------------------------------------------
// Classic HIDP Keyboard Session with SSP (`DisplayOnly` + `0x3B` Passkey)
// ---------------------------------------------------------------------------

/// How [`ClassicHidpSsp`] authenticates the keyboard.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HidpSspMode {
    /// Pair via Secure Simple Pairing (`DisplayOnly` -> 6-digit passkey notification `0x3B`).
    Pair,
    /// Reconnect using a stored 16-byte BR/EDR link key.
    Bond([u8; 16]),
}

/// Lifecycle state of [`ClassicHidpSsp`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClassicHidpState {
    Idle,
    Paging,
    Authenticating,
    Encrypting,
    OpeningChannels,
    Ready,
    Down,
}

/// Events emitted by [`ClassicHidpSsp`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClassicHidpEvent {
    /// Display this 6-digit passkey (`0..=999_999`) on the watch UI for the user to type on the keyboard.
    DisplayPasskey(u32),
    /// Ask the user to confirm this 6-digit numeric comparison code.
    ConfirmPasskey(u32),
    /// New SSP link key earned after authentication + encryption; store it for reconnects.
    Bonded { peer: Address, key: [u8; 16], key_type: u8 },
    /// HIDP Control (`0x0011`) + Interrupt (`0x0013`) channels are open in Boot Protocol.
    Ready,
    /// Boot keyboard 8-byte HID report `[mods, 0, k0..k5]`.
    Keyboard([u8; 8]),
    /// Boot mouse report.
    Mouse { buttons: u8, dx: i32, dy: i32, wheel: i32 },
    /// Session ended (peer disconnected, timeout, or security failure).
    Down,
}

/// Classic BR/EDR HIDP keyboard session with Secure Simple Pairing (`DisplayOnly` + `0x3B`
/// `User_Passkey_Notification` + `Set_Connection_Encryption` + `bt_host::hidp::channels::Channels`).
pub struct ClassicHidpSsp {
    peer: Address,
    role: HidpRole,
    mode: HidpSspMode,
    state: ClassicHidpState,
    handle: Option<u16>,
    acl_mtu: u16,
    /// Stored-key or SSP authentication completed cleanly.
    proved_stored: bool,
    ssp_complete: bool,
    pending_key: Option<([u8; 16], u8)>,
    passkey: Option<u32>,
    awaiting_confirm: bool,
    encrypted: bool,
    channels: Option<HidpChannels>,
    ready_emitted: bool,
    deadline: Option<u64>,
    rx: l2cap::Reassembler,
    cmds_out: VecDeque<Vec<u8>>,
    acl_out: VecDeque<Vec<u8>>,
    events: VecDeque<ClassicHidpEvent>,
}

impl ClassicHidpSsp {
    pub fn new(peer: Address, role: HidpRole, mode: HidpSspMode, acl_mtu: u16) -> Self {
        Self {
            peer,
            role,
            mode,
            state: ClassicHidpState::Idle,
            handle: None,
            acl_mtu: acl_mtu.max(27),
            proved_stored: false,
            ssp_complete: false,
            pending_key: None,
            passkey: None,
            awaiting_confirm: false,
            encrypted: false,
            channels: None,
            ready_emitted: false,
            deadline: None,
            rx: l2cap::Reassembler::new(usize::from(bt_host::hidp::channels::MTU)),
            cmds_out: VecDeque::new(),
            acl_out: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    pub fn peer(&self) -> Address {
        self.peer
    }

    pub fn handle(&self) -> Option<u16> {
        self.handle
    }

    pub fn state(&self) -> ClassicHidpState {
        self.state
    }

    pub fn passkey(&self) -> Option<u32> {
        self.passkey
    }

    pub fn awaiting_confirm(&self) -> bool {
        self.awaiting_confirm
    }

    pub fn start(&mut self, now_ms: u64) -> Result<(), BtError> {
        if self.state != ClassicHidpState::Idle {
            return Err(BtError::InvalidState);
        }
        self.state = ClassicHidpState::Paging;
        self.deadline = Some(now_ms.saturating_add(15_000));
        if self.mode == HidpSspMode::Pair {
            self.cmds_out.push_back(Command::WriteSimplePairingMode(true).encode());
        }
        self.cmds_out.push_back(
            Command::CreateConnection {
                peer: self.peer,
                packet_type: PACKET_TYPE_ACL,
                page_scan_repetition: 0x01,
                clock_offset: 0,
                role_switch: true,
            }
            .encode(),
        );
        Ok(())
    }

    pub fn confirm(&mut self, accept: bool) -> Result<(), BtError> {
        if !self.awaiting_confirm {
            return Err(BtError::InvalidState);
        }
        self.awaiting_confirm = false;
        let cmd = if accept {
            Command::UserConfirmationRequestReply { peer: self.peer }
        } else {
            self.pending_key = None;
            Command::UserConfirmationRequestNegativeReply { peer: self.peer }
        };
        self.cmds_out.push_back(cmd.encode());
        Ok(())
    }

    pub fn shutdown(&mut self) {
        if let Some(handle) = self.handle.take()
            && self.state != ClassicHidpState::Down
        {
            self.cmds_out.push_back(Command::Disconnect { handle, reason: 0x13 }.encode());
        }
        self.fail();
    }

    pub fn pop_command(&mut self) -> Option<Vec<u8>> {
        self.cmds_out.pop_front()
    }

    pub fn pop_acl(&mut self) -> Option<Vec<u8>> {
        self.acl_out.pop_front()
    }

    pub fn poll_event(&mut self) -> Option<ClassicHidpEvent> {
        self.events.pop_front()
    }

    /// Feed an HCI event packet (without H4 type byte).
    pub fn handle_event(&mut self, event: &HciEvent<'_>, now_ms: u64) {
        if self.state == ClassicHidpState::Down {
            return;
        }
        match *event {
            HciEvent::ConnectionComplete { status, handle, peer, link_type }
                if peer == self.peer =>
            {
                if status != 0 || link_type != classic::LINK_TYPE_ACL || self.handle.is_some() {
                    self.fail();
                    return;
                }
                self.handle = Some(handle);
                self.state = ClassicHidpState::Authenticating;
                self.deadline = Some(now_ms.saturating_add(60_000));
                self.cmds_out.push_back(Command::AuthenticationRequested { handle }.encode());
            }
            HciEvent::LinkKeyRequest { peer } if peer == self.peer => match self.mode {
                HidpSspMode::Bond(key) => {
                    self.proved_stored = true;
                    self.cmds_out.push_back(Command::LinkKeyRequestReply { peer, key }.encode());
                }
                HidpSspMode::Pair => {
                    self.cmds_out
                        .push_back(Command::LinkKeyRequestNegativeReply { peer }.encode());
                }
            },
            HciEvent::IoCapabilityRequest { peer } if peer == self.peer => {
                if self.mode != HidpSspMode::Pair {
                    self.cmds_out.push_back(
                        Command::IoCapabilityRequestNegativeReply { peer, reason: 0x05 }.encode(),
                    );
                    self.fail();
                    return;
                }
                self.cmds_out.push_back(
                    Command::IoCapabilityRequestReply {
                        peer,
                        capability: IO_CAPABILITY_DISPLAY_ONLY,
                        oob_data: hci::OOB_DATA_NONE,
                        authentication: AUTH_MITM_GENERAL_BONDING,
                    }
                    .encode(),
                );
            }
            HciEvent::Other { code: hci::event_code::USER_PASSKEY_NOTIFICATION, params } => {
                if params.len() == 10 {
                    let peer = Address(params[0..6].try_into().unwrap());
                    if peer == self.peer {
                        let pk = u32::from_le_bytes([params[6], params[7], params[8], params[9]]);
                        if pk <= 999_999 {
                            self.passkey = Some(pk);
                            self.events.push_back(ClassicHidpEvent::DisplayPasskey(pk));
                        }
                    }
                }
            }
            HciEvent::UserConfirmationRequest { peer, passkey } if peer == self.peer => {
                if self.mode != HidpSspMode::Pair {
                    self.cmds_out.push_back(
                        Command::UserConfirmationRequestNegativeReply { peer }.encode(),
                    );
                    return;
                }
                self.passkey = Some(passkey);
                self.awaiting_confirm = true;
                self.events.push_back(ClassicHidpEvent::ConfirmPasskey(passkey));
            }
            HciEvent::UserPasskeyRequest { peer } if peer == self.peer => {
                self.cmds_out
                    .push_back(Command::UserPasskeyRequestNegativeReply { peer }.encode());
                self.fail();
            }
            HciEvent::Other { code: HCI_EV_PIN_CODE_REQUEST, params } if params.len() == 6 => {
                let peer = Address(params[0..6].try_into().unwrap());
                if peer == self.peer {
                    // Reject legacy PIN when running SSP.
                    self.cmds_out.push_back(encode_hci_cmd(HCI_OP_PIN_CODE_NEG_REPLY, &peer.0));
                }
            }
            HciEvent::SimplePairingComplete { status, peer } if peer == self.peer => {
                self.passkey = None;
                self.awaiting_confirm = false;
                if status != 0 || self.mode != HidpSspMode::Pair {
                    self.pending_key = None;
                    self.fail();
                    return;
                }
                self.ssp_complete = true;
            }
            HciEvent::LinkKeyNotification { peer, key, key_type } if peer == self.peer => {
                // Reject zero keys or SSP Debug Combination Keys (type 0x03).
                if self.mode == HidpSspMode::Pair && key != [0; 16] && key_type != 0x03 {
                    self.pending_key = Some((key, key_type));
                } else {
                    self.fail();
                }
            }
            HciEvent::AuthenticationComplete { status, handle }
                if Some(handle) == self.handle =>
            {
                let proved = match self.mode {
                    HidpSspMode::Bond(_) => self.proved_stored,
                    HidpSspMode::Pair => self.ssp_complete && self.pending_key.is_some(),
                };
                if status != 0 || !proved {
                    self.shutdown();
                    return;
                }
                self.state = ClassicHidpState::Encrypting;
                self.deadline = Some(now_ms.saturating_add(10_000));
                self.cmds_out.push_back(encode_set_connection_encryption(handle, true));
            }
            HciEvent::Other { code: hci::event_code::ENCRYPTION_CHANGE, params }
                if params.len() == 4 =>
            {
                let status = params[0];
                let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
                let enabled = params[3];
                if Some(handle) != self.handle {
                    return;
                }
                if status != 0 || enabled == 0 || self.state != ClassicHidpState::Encrypting {
                    self.shutdown();
                    return;
                }
                self.encrypted = true;
                if let Some((key, key_type)) = self.pending_key.take() {
                    self.mode = HidpSspMode::Bond(key);
                    self.events.push_back(ClassicHidpEvent::Bonded {
                        peer: self.peer,
                        key,
                        key_type,
                    });
                }
                self.state = ClassicHidpState::OpeningChannels;
                self.deadline = Some(now_ms.saturating_add(15_000));
                self.channels = Some(HidpChannels::new(self.role, false, now_ms));
                self.drain_channels();
            }
            HciEvent::DisconnectionComplete { handle, .. } if Some(handle) == self.handle => {
                self.handle = None;
                self.fail();
            }
            _ => {}
        }
    }

    /// Feed an incoming ACL packet belonging to this session's handle.
    pub fn handle_acl(
        &mut self,
        handle: u16,
        boundary: Boundary,
        payload: &[u8],
        now_ms: u64,
    ) -> Result<(), BtError> {
        if !self.encrypted || self.handle != Some(handle) {
            return Ok(());
        }
        let Some((cid, sdu)) = self.rx.push(boundary, payload)? else {
            return Ok(());
        };
        let Some(ch) = self.channels.as_mut() else {
            return Ok(());
        };
        match ch.receive(cid, &sdu, now_ms) {
            Ok(Some(HidpInput::Keyboard(rep))) => {
                self.events.push_back(ClassicHidpEvent::Keyboard(rep));
            }
            Ok(Some(HidpInput::Mouse { buttons, dx, dy, wheel })) => {
                self.events.push_back(ClassicHidpEvent::Mouse { buttons, dx, dy, wheel });
            }
            Ok(None) => {}
            Err(_) => {
                self.shutdown();
                return Err(BtError::NotConnected);
            }
        }
        if ch.ready() && !self.ready_emitted {
            self.ready_emitted = true;
            self.state = ClassicHidpState::Ready;
            self.deadline = None;
            self.events.push_back(ClassicHidpEvent::Ready);
        }
        self.drain_channels();
        Ok(())
    }

    pub fn tick(&mut self, now_ms: u64) {
        if self.state == ClassicHidpState::Down {
            return;
        }
        if let Some(ch) = self.channels.as_mut() {
            if ch.tick(now_ms).is_err() {
                self.shutdown();
                return;
            }
            self.drain_channels();
        }
        if let Some(d) = self.deadline
            && now_ms >= d
        {
            self.shutdown();
        }
    }

    fn drain_channels(&mut self) {
        let Some(handle) = self.handle else { return };
        let Some(ch) = self.channels.as_mut() else { return };
        while let Some((cid, pdu)) = ch.take() {
            let mut pieces = l2cap::fragment(handle, cid, &pdu, self.acl_mtu);
            // BR/EDR ACL uses PB=0b10 (`FirstFlushable`) on the first fragment.
            if let Some(first) = pieces.first_mut() {
                first[1] = (first[1] & 0xCF) | 0x20;
            }
            self.acl_out.extend(pieces);
        }
    }

    fn fail(&mut self) {
        if self.state == ClassicHidpState::Down {
            return;
        }
        self.state = ClassicHidpState::Down;
        self.encrypted = false;
        self.passkey = None;
        self.awaiting_confirm = false;
        self.channels = None;
        self.deadline = None;
        self.events.push_back(ClassicHidpEvent::Down);
    }
}

/// Decode a USB HID Boot Keyboard usage code + modifier byte to printable ASCII / control bytes.
pub fn hid_boot_key_to_ascii(modifiers: u8, usage: u8) -> Option<u8> {
    let shift = (modifiers & 0x22) != 0; // Left or Right Shift
    match usage {
        0x04..=0x1D => {
            let base = if shift { b'A' } else { b'a' };
            Some(base + (usage - 0x04))
        }
        0x1E..=0x26 => {
            const UNSHIFTED: &[u8; 9] = b"123456789";
            const SHIFTED: &[u8; 9] = b"!@#$%^&*(";
            let i = usize::from(usage - 0x1E);
            Some(if shift { SHIFTED[i] } else { UNSHIFTED[i] })
        }
        0x27 => Some(if shift { b')' } else { b'0' }),
        0x28 => Some(b'\n'), // Enter
        0x29 => Some(0x1B),  // Escape
        0x2A => Some(0x08),  // Backspace
        0x2B => Some(b'\t'), // Tab
        0x2C => Some(b' '),  // Space
        0x2D => Some(if shift { b'_' } else { b'-' }),
        0x2E => Some(if shift { b'+' } else { b'=' }),
        0x2F => Some(if shift { b'{' } else { b'[' }),
        0x30 => Some(if shift { b'}' } else { b']' }),
        0x33 => Some(if shift { b':' } else { b';' }),
        0x34 => Some(if shift { b'"' } else { b'\'' }),
        0x36 => Some(if shift { b'<' } else { b',' }),
        0x37 => Some(if shift { b'>' } else { b'.' }),
        0x38 => Some(if shift { b'?' } else { b'/' }),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Headset Session (BR/EDR HFP 1.8 AG + HCI-over-UART SCO + CVSD/PCM 16 kHz)
// ---------------------------------------------------------------------------

/// Events emitted by [`HeadsetSession`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HeadsetEvent {
    /// Classic link authenticated.
    LinkReady,
    /// User confirmation requested during SSP pairing.
    ConfirmPasskey(u32),
    /// New BR/EDR bond earned during SSP pairing.
    Bond { peer: Address, key: [u8; 16], key_type: u8 },
    /// RFCOMM AT channel opened.
    ChannelOpen,
    /// HFP Service-Level Connection ready (`AT+CMER` complete).
    SlcReady,
    /// eSCO voice link active (bidirectional HCI SCO audio).
    AudioUp { codec: Codec, rate: u32, sco_handle: u16 },
    /// eSCO voice link ended.
    AudioDown,
    /// Headset pressed its button (`AT+BVRA=1` or `AT+BCC`).
    HeadsetWantsAudio,
    /// Decoded 16 kHz mono microphone PCM samples from HCI SCO RX.
    MicPcm16k(Vec<i16>),
    /// Link went down.
    Down(classic::Failure),
}

/// Complete HFP 1.8 Audio Gateway headset session over `bt_host::classic::Link` + `hfp::ag::Ag`
/// + HCI-over-UART SCO (`CvsdEncoder`/`CvsdDecoder` + 8 kHz <-> 16 kHz resampler).
pub struct HeadsetSession {
    link: ClassicLink,
    ag: Ag,
    sco_format: ScoFormat,
    sco_handle: Option<u16>,
    sco_codec: Option<Codec>,
    sco_pkt_bytes: usize,
    slc_announced: bool,
    cvsd_enc: CvsdEncoder,
    cvsd_dec: CvsdDecoder,
    upsampler: Resampler8to16,
    tx_pcm_8k: Vec<i16>,
    sco_rx_packets: u32,
    sco_tx_packets: u32,
    cmds_out: VecDeque<Vec<u8>>,
    acl_out: VecDeque<Vec<u8>>,
    sco_out: VecDeque<Vec<u8>>,
    events: VecDeque<HeadsetEvent>,
    traces: VecDeque<String>,
}

impl HeadsetSession {
    /// Create a new HFP 1.8 Audio Gateway session.
    /// Defaults to CVSD narrowband (`wideband = false`) over HCI SCO so our pure-Rust
    /// CVSD / 8 kHz <-> 16 kHz path works uniformly with every HFP headset (including AirPods).
    pub fn new(
        peer: Address,
        admission: Admission,
        acl_mtu: u16,
        sco_format: ScoFormat,
    ) -> Result<Self, BtError> {
        let mut link_cfg = ClassicConfig::new(peer, admission, features::GATEWAY);
        link_cfg.acl_payload = acl_mtu.max(27);
        let mut link = ClassicLink::new(link_cfg)?;
        link.allow_audio(true);

        let ag_cfg = AgConfig {
            gateway_features: features::GATEWAY,
            slc_timeout_ms: 30_000,
            codec_timeout_ms: 5_000,
            sco_timeout_ms: 5_000,
            audio_max_ms: 60_000,
            wideband: false,
        };
        let ag = Ag::new(ag_cfg).map_err(|_| BtError::InvalidParameter)?;

        Ok(Self {
            link,
            ag,
            sco_format,
            sco_handle: None,
            sco_codec: None,
            sco_pkt_bytes: DEFAULT_SCO_PACKET_BYTES,
            slc_announced: false,
            cvsd_enc: CvsdEncoder::new(),
            cvsd_dec: CvsdDecoder::new(),
            upsampler: Resampler8to16::new(),
            tx_pcm_8k: Vec::new(),
            sco_rx_packets: 0,
            sco_tx_packets: 0,
            cmds_out: VecDeque::new(),
            acl_out: VecDeque::new(),
            sco_out: VecDeque::new(),
            events: VecDeque::new(),
            traces: VecDeque::new(),
        })
    }

    pub fn peer(&self) -> Address {
        self.link.peer()
    }

    pub fn acl_handle(&self) -> Option<u16> {
        self.link.acl_handle()
    }

    pub fn sco_handle(&self) -> Option<u16> {
        self.sco_handle
    }

    pub fn ag_state(&self) -> AgState {
        self.ag.state()
    }

    pub fn sco_codec(&self) -> Option<Codec> {
        self.sco_codec
    }

    pub fn sco_stats(&self) -> (u32, u32) {
        (self.sco_rx_packets, self.sco_tx_packets)
    }

    pub fn awaiting_confirmation(&self) -> bool {
        self.link.awaiting_confirmation()
    }

    pub fn start(&mut self, now_ms: u64) -> Result<(), BtError> {
        self.link.start(now_ms)?;
        self.pump(now_ms);
        Ok(())
    }

    /// Actively initiate L2CAP SDP (`0x111E`) + RFCOMM client connect if the headset did not
    /// initiate HFP on its own after encryption (e.g. Apple AirPods Pro 3).
    pub fn initiate_hfp(&mut self, now_ms: u64) -> bool {
        let started = self.link.initiate_hfp();
        if started {
            self.pump(now_ms);
        }
        started
    }

    pub fn confirm(&mut self, accept: bool, now_ms: u64) -> Result<(), BtError> {
        self.link.confirm(accept)?;
        self.pump(now_ms);
        Ok(())
    }

    /// Returns `true` when the HFP eSCO voice link is currently open.
    pub fn audio_active(&self) -> bool {
        self.ag.audio().is_some()
    }

    /// Extend active HFP eSCO deadline so long interactive voice sessions do not time out at 60 s.
    pub fn keep_audio_alive(&mut self, now_ms: u64) -> bool {
        self.ag.keep_audio_alive(now_ms)
    }

    /// Initiate HFP `+BCS` codec negotiation followed by `Setup_Synchronous_Connection` eSCO.
    pub fn request_audio(&mut self, now_ms: u64) -> Asked {
        let asked = self.ag.request_audio(now_ms);
        self.pump(now_ms);
        asked
    }

    /// End active eSCO voice link while keeping the HFP service-level connection up.
    pub fn end_audio(&mut self, now_ms: u64) {
        self.ag.end_audio();
        self.sco_handle = None;
        self.sco_codec = None;
        self.tx_pcm_8k.clear();
        self.pump(now_ms);
    }

    pub fn shutdown(&mut self, now_ms: u64) {
        if let Some(sh) = self.sco_handle.take() {
            self.link.disconnect(sh, 0x13);
        }
        self.ag.peer_gone();
        self.link.shutdown();
        self.pump(now_ms);
    }

    pub fn pop_command(&mut self) -> Option<Vec<u8>> {
        self.cmds_out.pop_front()
    }

    pub fn pop_acl(&mut self) -> Option<Vec<u8>> {
        self.acl_out.pop_front()
    }

    pub fn pop_sco(&mut self) -> Option<Vec<u8>> {
        self.sco_out.pop_front()
    }

    pub fn poll_event(&mut self) -> Option<HeadsetEvent> {
        self.events.pop_front()
    }

    pub fn pop_trace(&mut self) -> Option<String> {
        self.traces.pop_front()
    }

    /// Handle an incoming HCI event relevant to this headset.
    pub fn handle_event(&mut self, event: &HciEvent<'_>, now_ms: u64) {
        match *event {
            HciEvent::Other { code: sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE, params } => {
                if let Ok(complete) = sco::Complete::parse(params) {
                    self.traces.push_back(format!(
                        "SyncConnComplete st={:#04x} h={:#06x} lt={:?} air={:?} rx_sz={} tx_sz={}",
                        complete.status,
                        complete.handle,
                        complete.link_type,
                        complete.air_mode,
                        complete.receive_codec_frame_size,
                        complete.transmit_codec_frame_size,
                    ));
                    if complete.status == 0 && self.ag.sco_pending() {
                        if complete.transmit_codec_frame_size > 0 {
                            self.sco_pkt_bytes =
                                usize::from(complete.transmit_codec_frame_size).clamp(24, 120);
                        }
                        self.sco_handle = Some(complete.handle);
                        self.cvsd_enc.reset();
                        self.cvsd_dec.reset();
                        self.upsampler.reset();
                        self.tx_pcm_8k.clear();
                    }
                    self.ag.sync_complete(now_ms, &complete);
                    self.pump(now_ms);
                }
                return;
            }
            HciEvent::DisconnectionComplete { handle, .. } if Some(handle) == self.sco_handle => {
                self.sco_handle = None;
                self.sco_codec = None;
                self.tx_pcm_8k.clear();
                self.ag.end_audio();
                self.pump(now_ms);
                return;
            }
            HciEvent::CommandStatus { status, opcode, .. }
                if (opcode == sco::op::SETUP_SYNCHRONOUS_CONNECTION
                    || opcode == sco::op::ENHANCED_SETUP_SYNCHRONOUS_CONNECTION)
                    && status != 0 =>
            {
                self.ag.sco_failed(status);
                self.pump(now_ms);
                return;
            }
            _ => {}
        }
        self.link.hci(event, now_ms);
        self.pump(now_ms);
    }

    /// Handle an incoming ACL fragment for this headset's handle.
    pub fn handle_acl(
        &mut self,
        handle: u16,
        boundary: Boundary,
        data: &[u8],
        now_ms: u64,
    ) -> Result<(), BtError> {
        self.link.acl(handle, boundary, data, now_ms)?;
        self.pump(now_ms);
        Ok(())
    }

    /// Decode an incoming HCI SCO packet (without H4 `0x03` byte) into 16 kHz mono mic PCM.
    pub fn handle_sco(&mut self, packet: &[u8]) -> Option<Vec<i16>> {
        let (hdr, payload) = parse_sco_packet(packet)?;
        if Some(hdr.handle) != self.sco_handle {
            return None;
        }
        self.sco_rx_packets = self.sco_rx_packets.saturating_add(1);
        let mut pcm_8k = Vec::new();
        match self.sco_format {
            ScoFormat::LinearPcm8k => {
                pcm_8k.reserve(payload.len() / 2);
                for pair in payload.chunks_exact(2) {
                    pcm_8k.push(i16::from_le_bytes([pair[0], pair[1]]));
                }
            }
            ScoFormat::RawCvsd => {
                self.cvsd_dec.decode(payload, &mut pcm_8k);
            }
        }
        let mut pcm_16k = Vec::with_capacity(pcm_8k.len() * 2);
        self.upsampler.push(&pcm_8k, &mut pcm_16k);
        if !pcm_16k.is_empty() {
            self.events.push_back(HeadsetEvent::MicPcm16k(pcm_16k.clone()));
            Some(pcm_16k)
        } else {
            None
        }
    }

    /// Queue 16 kHz mono speaker PCM for transmission over the live HCI SCO link.
    /// Downsamples 16 kHz -> 8 kHz, encodes to Linear PCM or CVSD, and enqueues whole SCO packets.
    pub fn push_speaker_pcm_16k(&mut self, pcm_16k: &[i16]) -> usize {
        let Some(handle) = self.sco_handle else { return 0 };
        downsample_16k_to_8k(pcm_16k, &mut self.tx_pcm_8k);
        let samples_per_pkt = match self.sco_format {
            ScoFormat::LinearPcm8k => (self.sco_pkt_bytes / 2).max(1),
            ScoFormat::RawCvsd => self.sco_pkt_bytes.max(1),
        };
        let mut queued = 0usize;
        while self.tx_pcm_8k.len() >= samples_per_pkt {
            let chunk: Vec<i16> = self.tx_pcm_8k.drain(..samples_per_pkt).collect();
            let mut payload = Vec::with_capacity(self.sco_pkt_bytes);
            match self.sco_format {
                ScoFormat::LinearPcm8k => {
                    for s in chunk {
                        payload.extend_from_slice(&s.to_le_bytes());
                    }
                }
                ScoFormat::RawCvsd => {
                    self.cvsd_enc.encode(&chunk, &mut payload);
                }
            }
            if let Some(pkt) = encode_sco_packet(handle, &payload) {
                self.sco_out.push_back(pkt);
                self.sco_tx_packets = self.sco_tx_packets.saturating_add(1);
                queued += 1;
            }
        }
        queued
    }

    pub fn tick(&mut self, now_ms: u64) {
        self.link.tick(now_ms);
        self.ag.tick(now_ms);
        self.pump(now_ms);
    }

    fn pump(&mut self, now_ms: u64) {
        for _ in 0..16 {
            self.drain_link(now_ms);
            if !self.slc_announced && self.ag.state() == AgState::Ready {
                self.slc_announced = true;
                self.events.push_back(HeadsetEvent::SlcReady);
            }
            let outs = self.ag.take();
            if outs.is_empty() {
                break;
            }
            for out in outs {
                match out {
                    AgOut::Reply(bytes) => {
                        if let Ok(s) = core::str::from_utf8(&bytes) {
                            self.traces.push_back(format!("AT TX {:?}", s.trim()));
                        }
                        let mut sent = 0;
                        while sent < bytes.len() {
                            let n = self.link.send(&bytes[sent..]);
                            if n == 0 {
                                break;
                            }
                            sent += n;
                        }
                    }
                    AgOut::SetupSco(mut params) => {
                        // Bluetooth Core Spec Vol 4 Part E §7.1.26: bits 6..9 of Packet_Type are
                        // inverted ("NOT ALLOWED"). Allow EDR 2-EV3 + EV3 (`0x0388`: EV3 allowed,
                        // 2-EV3 allowed, 3-EV3/2-EV5/3-EV5 excluded) so eSCO uses half the 2.4 GHz
                        // airtime for much better coexistence with 2.4 GHz Wi-Fi on the watch.
                        params.packet_type = 0x0388;
                        params.max_latency = 13;
                        params.retransmission_effort = 1;
                        self.traces.push_back(format!(
                            "HFP SetupSco voice={:?} tx_bw={} rx_bw={} pkt={:#06x}",
                            params.voice,
                            params.transmit_bandwidth,
                            params.receive_bandwidth,
                            params.packet_type,
                        ));
                        // Linux sets HCI_QUIRK_BROKEN_ENHANCED_SETUP_SYNC_CONN for QCA WCN3990,
                        // so use standard Setup_Synchronous_Connection (0x0428).
                        if !self.link.setup_synchronous(params) {
                            self.ag.sco_failed(0x02);
                        }
                    }
                    AgOut::ReleaseSco { handle } => {
                        self.sco_handle = None;
                        self.sco_codec = None;
                        self.link.disconnect(handle, 0x13);
                    }
                    AgOut::AudioUp { codec, rate } => {
                        self.sco_codec = Some(codec);
                        if let Some(audio) = self.ag.audio() {
                            self.sco_handle = Some(audio.handle);
                            self.events.push_back(HeadsetEvent::AudioUp {
                                codec,
                                rate,
                                sco_handle: audio.handle,
                            });
                        }
                    }
                    AgOut::AudioDown(_) => {
                        self.sco_handle = None;
                        self.sco_codec = None;
                        self.events.push_back(HeadsetEvent::AudioDown);
                    }
                    AgOut::HeadsetWantsAudio => {
                        self.events.push_back(HeadsetEvent::HeadsetWantsAudio);
                    }
                    AgOut::Refused(r) => {
                        self.traces.push_back(format!("HFP refused={r:?}"));
                    }
                    AgOut::Fault(f) => {
                        self.traces.push_back(format!("HFP fault={f:?}"));
                        self.link.shutdown();
                    }
                }
            }
        }
        self.drain_link(now_ms);
    }

    fn drain_link(&mut self, now_ms: u64) {
        for action in self.link.take() {
            match action {
                classic::Action::Packet(framed) => {
                    // `bt_host::classic::Link` prepends the H4 packet type byte.
                    if let Some((&tag, body)) = framed.split_first() {
                        match H4PacketType::from_byte(tag) {
                            Some(H4PacketType::Command) => self.cmds_out.push_back(body.to_vec()),
                            Some(H4PacketType::Acl) => self.acl_out.push_back(body.to_vec()),
                            Some(H4PacketType::Sco) => self.sco_out.push_back(body.to_vec()),
                            _ => {}
                        }
                    }
                }
                classic::Action::Event(ev) => match ev {
                    classic::Event::Ready => self.events.push_back(HeadsetEvent::LinkReady),
                    classic::Event::Confirm { passkey } => {
                        self.events.push_back(HeadsetEvent::ConfirmPasskey(passkey));
                    }
                    classic::Event::Bond { key, key_type } => {
                        self.events.push_back(HeadsetEvent::Bond {
                            peer: self.link.peer(),
                            key,
                            key_type,
                        });
                    }
                    classic::Event::Opened => self.events.push_back(HeadsetEvent::ChannelOpen),
                    classic::Event::Data(bytes) => {
                        if let Ok(s) = core::str::from_utf8(&bytes) {
                            self.traces.push_back(format!("AT RX {:?}", s.trim()));
                        }
                        let _ = self.ag.push(&bytes, now_ms);
                    }
                    classic::Event::Ended(_) => {
                        self.ag.peer_gone();
                        self.sco_handle = None;
                        self.sco_codec = None;
                    }
                    classic::Event::Down(failure) => {
                        self.ag.peer_gone();
                        self.sco_handle = None;
                        self.sco_codec = None;
                        self.events.push_back(HeadsetEvent::Down(failure));
                    }
                },
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Top-Level Watch Bluetooth Controller (`BtWatch`)
// ---------------------------------------------------------------------------

/// High-level events emitted by [`BtWatch`] for the daemon (`hoki-btd`) and watch UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BtWatchEvent {
    Ready { local_addr: [u8; 6] },
    DiscoveryComplete { count: usize },
    HeadsetConnected { addr: [u8; 6] },
    HeadsetAudioUp { codec: Codec, rate: u32 },
    HeadsetAudioDown,
    HeadsetMicPcm16k(Vec<i16>),
    HeadsetDisconnected,
    KeyboardConnected { addr: [u8; 6], transport: BtTransport },
    KeyboardDisconnected,
    /// Show this 6-digit passkey (`0..=999_999`) on the watch screen (Classic SSP `0x3B` or BLE).
    DisplayPasskey(u32),
    /// Ask the user to confirm this 6-digit numeric comparison code.
    ConfirmPasskey(u32),
    /// 8-byte boot keyboard HID report `[modifiers, 0, k0..k5]`.
    HidKeyboardReport([u8; 8]),
    /// Boot mouse HID report.
    HidMouseReport { buttons: u8, dx: i32, dy: i32, wheel: i32 },
    /// New Classic BR/EDR link key (persist to storage).
    ClassicBonded { addr: [u8; 6], key: [u8; 16], key_type: u8 },
    /// New BLE SMP bond (persist to storage).
    BleBonded { peer: Peer, bond: BleBond },
    /// Diagnostic HCI/profile trace emitted during active headset/keyboard connections.
    Trace(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CmdOwner {
    WatchInit,
    Host,
    Headset,
    ClassicKbd,
}

struct BleHidState {
    peer: Peer,
    pair_on_connect: bool,
    hid: Option<BleHid>,
    inputs: BleHidInputs,
    ready: bool,
}

/// Multi-device watch Bluetooth controller orchestrating WCN3990 HCI init, BR/EDR+BLE discovery,
/// HFP 1.8 Headset (with HCI-over-UART SCO CVSD/PCM), Classic SSP HIDP Keyboard, and BLE HOGP Keyboard.
pub struct BtWatch {
    host: Host,
    state: BtState,
    sco_format: ScoFormat,
    soc_rom_ver: u16,
    soc_patch_ver: u16,
    local_addr: [u8; 6],
    acl_mtu: u16,
    devices: Vec<BtDeviceInfo>,
    classic_bonds: Vec<([u8; 6], [u8; 16])>,
    ble_bonds: Vec<(Peer, BleBond)>,
    headset: Option<HeadsetSession>,
    classic_kbd: Option<ClassicHidpSsp>,
    ble_kbd: Option<BleHidState>,
    init_cmds: VecDeque<Vec<u8>>,
    in_flight: Option<(CmdOwner, u16)>,
    in_flight_since_ms: u64,
    tx_queue: VecDeque<(H4PacketType, Vec<u8>)>,
    events: VecDeque<BtWatchEvent>,
    passkey: Option<u32>,
    confirm_active: bool,
    hid_reports: u32,
    last_error: u8,
    rng_state: u64,
    last_headset_failure: Option<classic::Failure>,
    headset_stage: &'static str,
    hfp_initiate_at: Option<u64>,
}

impl BtWatch {
    pub fn new(sco_format: ScoFormat) -> Self {
        let cfg = HostConfig {
            command_timeout_ms: 3_000,
            ..HostConfig::default()
        };
        let host = Host::new(cfg).expect("HostConfig valid");
        Self {
            host,
            state: BtState::Off,
            sco_format,
            soc_rom_ver: 0,
            soc_patch_ver: 0,
            local_addr: [0; 6],
            acl_mtu: 256,
            devices: Vec::new(),
            classic_bonds: Vec::new(),
            ble_bonds: Vec::new(),
            headset: None,
            classic_kbd: None,
            ble_kbd: None,
            init_cmds: VecDeque::new(),
            in_flight: None,
            in_flight_since_ms: 0,
            tx_queue: VecDeque::new(),
            events: VecDeque::new(),
            passkey: None,
            confirm_active: false,
            hid_reports: 0,
            last_error: 0,
            rng_state: 0x5EED_CAFE_1234_5678,
            last_headset_failure: None,
            headset_stage: "idle",
            hfp_initiate_at: None,
        }
    }

    pub fn last_headset_failure(&self) -> Option<classic::Failure> {
        self.last_headset_failure
    }

    pub fn headset_stage(&self) -> &'static str {
        self.headset_stage
    }

    /// True while a headset ACL/HFP session is actively connecting or connected.
    pub fn has_headset_session(&self) -> bool {
        self.headset.is_some()
    }

    /// Record WCN3990 SoC ROM & patch version from `qca_bt::startup::Report`.
    pub fn set_soc_version(&mut self, rom_ver: u16, patch_ver: u16) {
        self.soc_rom_ver = rom_ver;
        self.soc_patch_ver = patch_ver;
    }

    /// Seed the internal PRNG (used for BLE SMP pairing random/passkey).
    pub fn seed_rng(&mut self, seed: u64) {
        self.rng_state = seed.max(1);
    }

    /// Pre-load a stored Classic BR/EDR link key for automatic bonded reconnects.
    pub fn add_classic_bond(&mut self, addr: [u8; 6], key: [u8; 16]) {
        if let Some(e) = self.classic_bonds.iter_mut().find(|(a, _)| *a == addr) {
            e.1 = key;
        } else {
            self.classic_bonds.push((addr, key));
        }
    }

    /// Pre-load a stored BLE SMP bond.
    pub fn add_ble_bond(&mut self, peer: Peer, bond: BleBond) {
        if let Some(e) = self.ble_bonds.iter_mut().find(|(p, _)| *p == peer) {
            e.1 = bond;
        } else {
            self.ble_bonds.push((peer, bond));
        }
    }

    /// Start HCI host initialization after `qca_bt::startup::Startup` finishes.
    pub fn start(&mut self, now_ms: u64) -> Result<(), BtError> {
        self.state = BtState::Booting;
        self.in_flight = None;
        self.init_cmds.clear();
        self.host.start(now_ms)?;
        self.pump_tx(now_ms);
        Ok(())
    }

    /// Start a combined BLE active scan + BR/EDR Extended Inquiry + Remote Name discovery.
    pub fn start_scan(&mut self, now_ms: u64) -> Result<(), BtError> {
        let cfg = DiscoveryConfig {
            interval: 0x0060,
            window: 0x0030,
            le_ms: 4_000,
            active: true,
            inquiry_length: 4, // 5.12 s BR/EDR inquiry
            names: true,
        };
        self.host.start_discovery(now_ms, cfg)?;
        self.state = BtState::Scanning;
        self.pump_tx(now_ms);
        Ok(())
    }

    /// Connect (and optionally SSP-pair) a Bluetooth headset (e.g. AirPods Pro 3).
    pub fn connect_headset(
        &mut self,
        addr: [u8; 6],
        pair: bool,
        now_ms: u64,
    ) -> Result<(), BtError> {
        // Cancel any active BR/EDR inquiry before CreateConnection so WCN3990 doesn't return 0x0C.
        if self.state == BtState::Scanning {
            self.init_cmds.push_back(alloc::vec![0x02, 0x04, 0x00]); // HCI_Inquiry_Cancel
            self.state = BtState::Ready;
        }
        // Re-assert WATCH_EVENT_MASK before paging so ConnectionComplete / SSP / eSCO events
        // are always unmasked even after Host::start_discovery().
        self.init_cmds.push_back(Command::SetEventMask(WATCH_EVENT_MASK).encode());
        self.last_error = 0;
        self.last_headset_failure = None;
        self.headset_stage = "paging";
        self.hfp_initiate_at = None;
        if let Some(mut old) = self.headset.take() {
            old.shutdown(now_ms);
            self.drain_headset_tx(&mut old);
        }
        let admission = if pair {
            Admission::Pair
        } else if let Some((_, key)) = self.classic_bonds.iter().find(|(a, _)| *a == addr) {
            Admission::Bond(*key)
        } else {
            Admission::Pair
        };
        let mut hs = HeadsetSession::new(Address(addr), admission, self.acl_mtu, self.sco_format)?;
        hs.start(now_ms)?;
        self.headset = Some(hs);
        self.pump_all(now_ms);
        Ok(())
    }

    pub fn disconnect_headset(&mut self, now_ms: u64) {
        self.hfp_initiate_at = None;
        self.headset_stage = "idle";
        if let Some(mut hs) = self.headset.take() {
            hs.shutdown(now_ms);
            self.drain_headset_tx(&mut hs);
            self.events.push_back(BtWatchEvent::HeadsetDisconnected);
        }
    }

    pub fn set_headset_audio(&mut self, active: bool, now_ms: u64) -> bool {
        let Some(hs) = self.headset.as_mut() else {
            return false;
        };
        let ok = if active {
            if hs.audio_active() {
                hs.keep_audio_alive(now_ms);
                true
            } else {
                matches!(hs.request_audio(now_ms), Asked::Accepted(_))
            }
        } else {
            hs.end_audio(now_ms);
            true
        };
        self.pump_all(now_ms);
        ok
    }

    /// Refresh active headset eSCO deadline while voice streaming is ongoing.
    pub fn keep_headset_audio_alive(&mut self, now_ms: u64) -> bool {
        self.headset
            .as_mut()
            .is_some_and(|hs| hs.keep_audio_alive(now_ms))
    }

    /// Connect (and optionally pair) a Classic SSP HIDP or BLE HID-over-GATT keyboard.
    pub fn connect_keyboard(
        &mut self,
        addr: [u8; 6],
        addr_type: u8,
        transport: BtTransport,
        pair: bool,
        now_ms: u64,
    ) -> Result<(), BtError> {
        if self.state == BtState::Scanning {
            self.init_cmds.push_back(alloc::vec![0x02, 0x04, 0x00]); // HCI_Inquiry_Cancel
            self.state = BtState::Ready;
        }
        self.init_cmds.push_back(Command::SetEventMask(WATCH_EVENT_MASK).encode());
        self.last_error = 0;
        self.disconnect_keyboard(now_ms);
        match transport {
            BtTransport::Classic => {
                let mode = if pair {
                    HidpSspMode::Pair
                } else if let Some((_, key)) = self.classic_bonds.iter().find(|(a, _)| *a == addr) {
                    HidpSspMode::Bond(*key)
                } else {
                    HidpSspMode::Pair
                };
                let mut kbd =
                    ClassicHidpSsp::new(Address(addr), HidpRole::Keyboard, mode, self.acl_mtu);
                kbd.start(now_ms)?;
                self.classic_kbd = Some(kbd);
            }
            BtTransport::Le => {
                let kind = if addr_type & 1 != 0 {
                    AddressKind::Random
                } else {
                    AddressKind::Public
                };
                let peer = Peer { kind, address: Address(addr) };
                self.host.connect(now_ms, ConnectConfig::new(peer))?;
                self.ble_kbd = Some(BleHidState {
                    peer,
                    pair_on_connect: pair,
                    hid: None,
                    inputs: BleHidInputs::default(),
                    ready: false,
                });
            }
        }
        self.pump_all(now_ms);
        Ok(())
    }

    pub fn disconnect_keyboard(&mut self, now_ms: u64) {
        if let Some(mut kbd) = self.classic_kbd.take() {
            kbd.shutdown();
            while let Some(c) = kbd.pop_command() {
                self.init_cmds.push_back(c);
            }
            self.events.push_back(BtWatchEvent::KeyboardDisconnected);
        }
        if self.ble_kbd.take().is_some() {
            let _ = self.host.disconnect(now_ms);
            self.events.push_back(BtWatchEvent::KeyboardDisconnected);
        }
        self.pump_tx(now_ms);
    }

    pub fn confirm_passkey(&mut self, accept: bool, now_ms: u64) -> bool {
        self.confirm_active = false;
        if let Some(hs) = self.headset.as_mut()
            && hs.awaiting_confirmation()
        {
            let ok = hs.confirm(accept, now_ms).is_ok();
            self.pump_all(now_ms);
            return ok;
        }
        if let Some(kbd) = self.classic_kbd.as_mut()
            && kbd.awaiting_confirm()
        {
            let ok = kbd.confirm(accept).is_ok();
            self.pump_all(now_ms);
            return ok;
        }
        false
    }

    /// Dispatch a decoded IPC [`BtRequest`] from `oscar-watch`.
    pub fn handle_request(&mut self, req: BtRequest, now_ms: u64) {
        let res = match req {
            BtRequest::GetTelemetry | BtRequest::GetDevice { .. } => Ok(()),
            BtRequest::StartScan => self.start_scan(now_ms),
            BtRequest::StopScan => Ok(()),
            BtRequest::ConnectHeadset { addr, pair } => self.connect_headset(addr, pair, now_ms),
            BtRequest::DisconnectHeadset => {
                self.disconnect_headset(now_ms);
                Ok(())
            }
            BtRequest::SetHeadsetAudio { active } => {
                let _ = self.set_headset_audio(active, now_ms);
                Ok(())
            }
            BtRequest::ConnectKeyboard { addr, addr_type, transport, pair } => {
                self.connect_keyboard(addr, addr_type, transport, pair, now_ms)
            }
            BtRequest::DisconnectKeyboard => {
                self.disconnect_keyboard(now_ms);
                Ok(())
            }
            BtRequest::ConfirmPasskey { accept } => {
                let _ = self.confirm_passkey(accept, now_ms);
                Ok(())
            }
        };
        if res.is_err() {
            self.last_error = 1;
        }
    }

    /// Queue 16 kHz mono speaker PCM for transmission over the live headset eSCO link.
    pub fn push_speaker_pcm_16k(&mut self, pcm_16k: &[i16]) -> usize {
        let Some(hs) = self.headset.as_mut() else {
            return 0;
        };
        let n = hs.push_speaker_pcm_16k(pcm_16k);
        while let Some(sco) = hs.pop_sco() {
            self.tx_queue.push_back((H4PacketType::Sco, sco));
        }
        n
    }

    /// Build a live [`BtTelemetry`] snapshot for IPC to `oscar-watch`.
    pub fn telemetry(&self) -> BtTelemetry {
        let (sco_rx, sco_tx) = self.headset.as_ref().map_or((0, 0), HeadsetSession::sco_stats);
        let headset_addr = self.headset.as_ref().map_or([0; 6], |h| h.peer().0);
        let keyboard_addr = if let Some(k) = self.classic_kbd.as_ref() {
            k.peer().0
        } else if let Some(b) = self.ble_kbd.as_ref() {
            b.peer.address.0
        } else {
            [0; 6]
        };
        let keyboard_connected = self
            .classic_kbd
            .as_ref()
            .is_some_and(|k| k.state() == ClassicHidpState::Ready)
            || self.ble_kbd.as_ref().is_some_and(|b| b.ready);
        let headset_connected = self
            .headset
            .as_ref()
            .is_some_and(|h| matches!(h.ag_state(), AgState::Ready | AgState::CodecSetup | AgState::ScoPending | AgState::Audio));
        let headset_audio_live = self.headset.as_ref().is_some_and(|h| h.sco_handle().is_some());
        let sco_codec = self.headset.as_ref().and_then(|h| h.sco_codec()).map_or(0, Codec::id);

        BtTelemetry {
            state: self.state,
            wcn3990_online: matches!(self.state, BtState::Ready | BtState::Scanning),
            scanning: self.state == BtState::Scanning,
            headset_connected,
            headset_audio_live,
            keyboard_connected,
            passkey_active: self.passkey.is_some() && !self.confirm_active,
            confirm_active: self.confirm_active,
            discovered_count: self.devices.len().min(255) as u8,
            sco_codec,
            last_error: self.last_error,
            passkey: self.passkey.unwrap_or(0),
            local_addr: self.local_addr,
            headset_addr,
            keyboard_addr,
            sco_rx_packets: sco_rx,
            sco_tx_packets: sco_tx,
            hid_reports: self.hid_reports,
            soc_rom_ver: self.soc_rom_ver,
            soc_patch_ver: self.soc_patch_ver,
        }
    }

    pub fn devices(&self) -> &[BtDeviceInfo] {
        &self.devices
    }

    pub fn device(&self, index: usize) -> Option<BtDeviceInfo> {
        self.devices.get(index).copied()
    }

    pub fn poll_tx(&mut self) -> Option<(H4PacketType, Vec<u8>)> {
        self.tx_queue.pop_front()
    }

    pub fn poll_event(&mut self) -> Option<BtWatchEvent> {
        self.events.pop_front()
    }

    /// Advance deadlines and drain outgoing queues.
    pub fn tick(&mut self, now_ms: u64) {
        if let Some((owner, op)) = self.in_flight
            && now_ms.saturating_sub(self.in_flight_since_ms) >= 2_500
        {
            self.in_flight = None;
            self.events.push_back(BtWatchEvent::Trace(format!(
                "HCI in_flight timeout cleared ({owner:?} op={op:#06x})"
            )));
        }
        self.host.tick(now_ms);
        if let Some(hs) = self.headset.as_mut() {
            if let Some(at) = self.hfp_initiate_at
                && now_ms >= at
            {
                self.hfp_initiate_at = None;
                if hs.initiate_hfp(now_ms) {
                    self.headset_stage = "sdp-client";
                    self.events.push_back(BtWatchEvent::Trace(String::from(
                        "headset AG-initiated SDP(0x111E) + RFCOMM client",
                    )));
                }
            }
            hs.tick(now_ms);
        }
        if let Some(kbd) = self.classic_kbd.as_mut() {
            kbd.tick(now_ms);
        }
        self.pump_all(now_ms);
    }

    /// Feed one H4 packet received from the controller (without H4 indicator byte).
    pub fn handle_packet(&mut self, kind: H4PacketType, packet: &[u8], now_ms: u64) {
        match kind {
            H4PacketType::Sco => {
                if let Some(hs) = self.headset.as_mut() {
                    let _ = hs.handle_sco(packet);
                }
            }
            H4PacketType::Acl => {
                if let Ok((hdr, data)) = hci::parse_acl(packet) {
                    if self.headset.as_ref().is_some_and(|h| h.acl_handle() == Some(hdr.handle)) {
                        if let Some(hs) = self.headset.as_mut() {
                            let res = hs.handle_acl(hdr.handle, hdr.boundary, data, now_ms);
                            if let Err(e) = res {
                                self.events.push_back(BtWatchEvent::Trace(format!(
                                    "ACL RX headset err={e:?}"
                                )));
                            }
                        }
                    } else if self
                        .classic_kbd
                        .as_ref()
                        .is_some_and(|k| k.handle() == Some(hdr.handle))
                    {
                        if let Some(kbd) = self.classic_kbd.as_mut() {
                            let _ = kbd.handle_acl(hdr.handle, hdr.boundary, data, now_ms);
                        }
                    } else {
                        let _ = self.host.handle_acl_at(now_ms, packet);
                    }
                }
            }
            H4PacketType::Event => self.route_event(packet, now_ms),
            H4PacketType::Command => {}
        }
        self.pump_all(now_ms);
    }

    /// Convenience loop helper: flush outgoing packets into `qca_bt::link::Link` and poll incoming
    /// packets from `link` into [`BtWatch`].
    pub fn drive_link<P: Port>(
        &mut self,
        link: &mut QcaLink<P>,
        now_ms: u64,
    ) -> Result<(), LinkError<P::Error>> {
        self.tick(now_ms);
        while let Some((kind, bytes)) = self.tx_queue.front() {
            match link.send(*kind, bytes) {
                Ok(()) => {
                    self.tx_queue.pop_front();
                }
                Err(LinkError::QueueFull) => break,
                Err(e) => return Err(e),
            }
        }
        for _ in 0..64 {
            match link.recv()? {
                Some((kind, bytes)) => self.handle_packet(kind, &bytes, now_ms),
                None => break,
            }
        }
        while let Some((kind, bytes)) = self.tx_queue.front() {
            match link.send(*kind, bytes) {
                Ok(()) => {
                    self.tx_queue.pop_front();
                }
                Err(LinkError::QueueFull) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn tracing(&self) -> bool {
        self.headset.is_some() || self.classic_kbd.is_some() || self.ble_kbd.is_some()
    }

    fn route_event(&mut self, packet: &[u8], now_ms: u64) {
        let Ok(ev) = HciEvent::parse(packet) else {
            let _ = self.host.handle_event(now_ms, packet);
            return;
        };

        // Command completion / status arbitration.
        match ev {
            HciEvent::CommandComplete { opcode, params, .. } => {
                let st = params.first().copied().unwrap_or(0);
                if let Some((owner, pending_op)) = self.in_flight
                    && pending_op == opcode
                {
                    if self.tracing() && (owner != CmdOwner::Host || st != 0) {
                        self.events.push_back(BtWatchEvent::Trace(format!(
                            "HCI EVT CmdComplete {owner:?} op={opcode:#06x} st={st:#04x}"
                        )));
                    }
                    self.in_flight = None;
                    match owner {
                        CmdOwner::Host => {
                            let _ = self.host.handle_event(now_ms, packet);
                        }
                        CmdOwner::Headset => {
                            if let Some(hs) = self.headset.as_mut() {
                                hs.handle_event(&ev, now_ms);
                            }
                        }
                        CmdOwner::ClassicKbd => {
                            if let Some(kbd) = self.classic_kbd.as_mut() {
                                kbd.handle_event(&ev, now_ms);
                            }
                        }
                        CmdOwner::WatchInit => {}
                    }
                    return;
                }
                let _ = self.host.handle_event(now_ms, packet);
                return;
            }
            HciEvent::CommandStatus { status, opcode, .. } => {
                if let Some((owner, pending_op)) = self.in_flight
                    && pending_op == opcode
                {
                    if self.tracing() && (owner != CmdOwner::Host || status != 0) {
                        self.events.push_back(BtWatchEvent::Trace(format!(
                            "HCI EVT CmdStatus {owner:?} op={opcode:#06x} st={status:#04x}"
                        )));
                    }
                    self.in_flight = None;
                    match owner {
                        CmdOwner::Host => {
                            let _ = self.host.handle_event(now_ms, packet);
                        }
                        CmdOwner::Headset => {
                            if let Some(hs) = self.headset.as_mut() {
                                hs.handle_event(&ev, now_ms);
                            }
                        }
                        CmdOwner::ClassicKbd => {
                            if let Some(kbd) = self.classic_kbd.as_mut() {
                                kbd.handle_event(&ev, now_ms);
                            }
                        }
                        CmdOwner::WatchInit => {}
                    }
                    return;
                }
                let _ = self.host.handle_event(now_ms, packet);
                return;
            }
            _ => {}
        }

        if self.tracing() {
            match ev {
                HciEvent::ConnectionComplete { status, handle, peer, link_type } => {
                    self.events.push_back(BtWatchEvent::Trace(format!(
                        "HCI EVT ConnComplete st={status:#04x} h={handle:#06x} lt={link_type} peer={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                        peer.0[5], peer.0[4], peer.0[3], peer.0[2], peer.0[1], peer.0[0]
                    )));
                }
                HciEvent::ConnectionRequest { peer, link_type } => {
                    self.events.push_back(BtWatchEvent::Trace(format!(
                        "HCI EVT ConnReq lt={link_type} peer={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                        peer.0[5], peer.0[4], peer.0[3], peer.0[2], peer.0[1], peer.0[0]
                    )));
                }
                HciEvent::LinkKeyRequest { .. } => {
                    self.events.push_back(BtWatchEvent::Trace(String::from("HCI EVT LinkKeyReq")));
                }
                HciEvent::LinkKeyNotification { key_type, .. } => {
                    self.events.push_back(BtWatchEvent::Trace(format!("HCI EVT LinkKeyNotif type={key_type}")));
                }
                HciEvent::IoCapabilityRequest { .. } => {
                    self.events.push_back(BtWatchEvent::Trace(String::from("HCI EVT IoCapReq")));
                }
                HciEvent::Other { code: 0x32, params } if params.len() >= 9 => {
                    self.events.push_back(BtWatchEvent::Trace(format!(
                        "HCI EVT IoCapRsp cap={:#04x} oob={:#04x} auth={:#04x}",
                        params[6], params[7], params[8]
                    )));
                }
                HciEvent::UserConfirmationRequest { passkey, .. } => {
                    self.events.push_back(BtWatchEvent::Trace(format!("HCI EVT UserConfirm pk={passkey:06}")));
                }
                HciEvent::UserPasskeyRequest { .. } => {
                    self.events.push_back(BtWatchEvent::Trace(String::from("HCI EVT UserPasskeyReq")));
                }
                HciEvent::SimplePairingComplete { status, .. } => {
                    self.events.push_back(BtWatchEvent::Trace(format!("HCI EVT SspComplete st={status:#04x}")));
                }
                HciEvent::AuthenticationComplete { status, handle } => {
                    self.events.push_back(BtWatchEvent::Trace(format!("HCI EVT AuthComplete st={status:#04x} h={handle:#06x}")));
                }
                HciEvent::DisconnectionComplete { status, handle, reason } => {
                    self.events.push_back(BtWatchEvent::Trace(format!("HCI EVT DiscComplete st={status:#04x} h={handle:#06x} reason={reason:#04x}")));
                }
                HciEvent::Other { code: hci::event_code::ENCRYPTION_CHANGE, params } if params.len() == 4 => {
                    let h = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
                    self.events.push_back(BtWatchEvent::Trace(format!(
                        "HCI EVT EncChange st={:#04x} h={h:#06x} en={}",
                        params[0], params[3]
                    )));
                }
                HciEvent::Other { code: sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE, params } => {
                    let st = params.first().copied().unwrap_or(0xFF);
                    self.events.push_back(BtWatchEvent::Trace(format!("HCI EVT SyncConnComplete st={st:#04x} len={}", params.len())));
                }
                _ => {}
            }
        }

        // Route classic / SCO / SSP events by peer address or handle.
        match ev {
            HciEvent::Other {
                code:
                    sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE
                    | sco::event_code::SYNCHRONOUS_CONNECTION_CHANGED,
                ..
            } => {
                if let Some(hs) = self.headset.as_mut() {
                    hs.handle_event(&ev, now_ms);
                }
            }
            HciEvent::Other { code: hci::event_code::USER_PASSKEY_NOTIFICATION, .. }
            | HciEvent::Other { code: HCI_EV_PIN_CODE_REQUEST, .. } => {
                if let Some(kbd) = self.classic_kbd.as_mut() {
                    kbd.handle_event(&ev, now_ms);
                }
            }
            HciEvent::Other { code: hci::event_code::ENCRYPTION_CHANGE, params }
                if params.len() == 4 =>
            {
                let handle = u16::from_le_bytes([params[1], params[2]]) & 0x0FFF;
                if self.headset.as_ref().is_some_and(|h| h.acl_handle() == Some(handle)) {
                    if params[0] == 0 && params[3] != 0 && self.hfp_initiate_at.is_none() {
                        // Give the headset 1.2s to initiate HFP itself; if it doesn't (e.g. AirPods),
                        // actively open L2CAP SDP(0x111E) -> RFCOMM from the Audio Gateway side.
                        self.hfp_initiate_at = Some(now_ms.saturating_add(1_200));
                    }
                    if let Some(hs) = self.headset.as_mut() {
                        hs.handle_event(&ev, now_ms);
                    }
                } else if self.classic_kbd.as_ref().is_some_and(|k| k.handle() == Some(handle)) {
                    if let Some(kbd) = self.classic_kbd.as_mut() {
                        kbd.handle_event(&ev, now_ms);
                    }
                } else {
                    let _ = self.host.handle_event(now_ms, packet);
                }
            }
            HciEvent::ConnectionComplete { peer, .. }
            | HciEvent::ConnectionRequest { peer, .. }
            | HciEvent::LinkKeyRequest { peer }
            | HciEvent::LinkKeyNotification { peer, .. }
            | HciEvent::IoCapabilityRequest { peer }
            | HciEvent::UserConfirmationRequest { peer, .. }
            | HciEvent::UserPasskeyRequest { peer }
            | HciEvent::SimplePairingComplete { peer, .. } => {
                if self.headset.as_ref().is_some_and(|h| h.peer() == peer) {
                    if let Some(hs) = self.headset.as_mut() {
                        hs.handle_event(&ev, now_ms);
                    }
                } else if self.classic_kbd.as_ref().is_some_and(|k| k.peer() == peer) {
                    if let Some(kbd) = self.classic_kbd.as_mut() {
                        kbd.handle_event(&ev, now_ms);
                    }
                }
            }
            HciEvent::AuthenticationComplete { handle, .. }
            | HciEvent::DisconnectionComplete { handle, .. } => {
                if self.headset.as_ref().is_some_and(|h| {
                    h.acl_handle() == Some(handle) || h.sco_handle() == Some(handle)
                }) {
                    if let Some(hs) = self.headset.as_mut() {
                        hs.handle_event(&ev, now_ms);
                    }
                } else if self.classic_kbd.as_ref().is_some_and(|k| k.handle() == Some(handle)) {
                    if let Some(kbd) = self.classic_kbd.as_mut() {
                        kbd.handle_event(&ev, now_ms);
                    }
                } else {
                    let _ = self.host.handle_event(now_ms, packet);
                }
            }
            _ => {
                let _ = self.host.handle_event(now_ms, packet);
            }
        }
    }

    fn pump_all(&mut self, now_ms: u64) {
        self.drain_host_events(now_ms);
        self.drain_headset_events(now_ms);
        self.drain_classic_kbd_events();
        self.pump_tx(now_ms);
    }

    fn drain_host_events(&mut self, now_ms: u64) {
        while let Some(ev) = self.host.poll_event() {
            match ev {
                HostEvent::Ready(info) => {
                    self.state = BtState::Ready;
                    self.acl_mtu = info.acl_length.max(27);
                    if let Some(a) = self.host.public_address() {
                        self.local_addr = a.0;
                    }
                    // Enable full BR/EDR + SSP + eSCO event mask, synchronous flow control,
                    // Wearable/Audio Gateway Class of Device, local name, and Page Scan.
                    self.init_cmds.push_back(Command::SetEventMask(WATCH_EVENT_MASK).encode());
                    self.init_cmds.push_back(encode_write_sync_flow_control(true));
                    self.init_cmds.push_back(encode_write_class_of_device([0x04, 0x07, 0x5A]));
                    self.init_cmds.push_back(encode_write_local_name("Dross Watch"));
                    self.init_cmds.push_back(encode_write_scan_enable(0x02));
                    self.events.push_back(BtWatchEvent::Ready { local_addr: self.local_addr });
                }
                HostEvent::DiscoveryComplete { devices, .. } => {
                    self.state = BtState::Ready;
                    self.devices.clear();
                    for d in &devices {
                        if self.devices.len() >= BT_MAX_DEVICES {
                            break;
                        }
                        let paired = self.classic_bonds.iter().any(|(a, _)| *a == d.address.0)
                            || self.ble_bonds.iter().any(|(p, _)| p.address == d.address);
                        let connected = self
                            .headset
                            .as_ref()
                            .is_some_and(|h| h.peer() == d.address)
                            || self.classic_kbd.as_ref().is_some_and(|k| k.peer() == d.address)
                            || self.ble_kbd.as_ref().is_some_and(|b| b.peer.address == d.address);
                        self.devices.push(BtDeviceInfo::from_discovered(d, paired, connected));
                    }
                    // Sort headsets & keyboards ahead of `Other`, then strongest RSSI first.
                    self.devices.sort_by(|a, b| {
                        let prio = |c: BtDeviceClass| match c {
                            BtDeviceClass::Headset => 0u8,
                            BtDeviceClass::Keyboard => 1u8,
                            BtDeviceClass::Other => 2u8,
                        };
                        prio(a.class).cmp(&prio(b.class)).then_with(|| {
                            let ra = if a.rssi == 127 { -128 } else { a.rssi };
                            let rb = if b.rssi == 127 { -128 } else { b.rssi };
                            rb.cmp(&ra)
                        })
                    });
                    self.events.push_back(BtWatchEvent::DiscoveryComplete {
                        count: self.devices.len(),
                    });
                }
                HostEvent::Connected(conn) => {
                    if let Some(ble) = self.ble_kbd.as_ref()
                        && ble.peer == conn.peer
                    {
                        if !ble.pair_on_connect
                            && let Some((_, bond)) =
                                self.ble_bonds.iter().find(|(p, _)| *p == conn.peer).cloned()
                        {
                            let _ = self.host.encrypt(now_ms, &bond);
                        } else {
                            let rand = self.next_rand16();
                            let pk = self.next_passkey();
                            let _ = self.host.pair(now_ms, rand, pk);
                        }
                    }
                }
                HostEvent::Passkey(pk) => {
                    self.passkey = Some(pk);
                    self.confirm_active = false;
                    self.events.push_back(BtWatchEvent::DisplayPasskey(pk));
                }
                HostEvent::Paired(bond) => {
                    self.passkey = None;
                    if let Some(peer) = self.ble_kbd.as_ref().map(|b| b.peer) {
                        self.add_ble_bond(peer, bond.clone());
                        self.events.push_back(BtWatchEvent::BleBonded { peer, bond });
                    }
                }
                HostEvent::Encrypted { enabled: true } => {
                    if let Some(ble) = self.ble_kbd.as_mut()
                        && ble.hid.is_none()
                    {
                        let mut h = BleHid::new();
                        let req = h.request();
                        ble.hid = Some(h);
                        if let Some(r) = req {
                            self.send_ble_hid_req(r, now_ms);
                        }
                    }
                }
                HostEvent::ReadByType(list) => {
                    let outcome =
                        self.ble_kbd.as_mut().and_then(|b| b.hid.as_mut()).map(|h| h.read_by_type(&list));
                    if let Some(o) = outcome {
                        self.on_ble_hid_outcome(o, now_ms);
                    }
                }
                HostEvent::Information(list) => {
                    let outcome =
                        self.ble_kbd.as_mut().and_then(|b| b.hid.as_mut()).map(|h| h.information(&list));
                    if let Some(o) = outcome {
                        self.on_ble_hid_outcome(o, now_ms);
                    }
                }
                HostEvent::Written { .. } => {
                    let outcome =
                        self.ble_kbd.as_mut().and_then(|b| b.hid.as_mut()).map(|h| h.written(true));
                    if let Some(o) = outcome {
                        self.on_ble_hid_outcome(o, now_ms);
                    }
                }
                HostEvent::AttError(err) => {
                    let outcome =
                        self.ble_kbd.as_mut().and_then(|b| b.hid.as_mut()).map(|h| h.att_error(&err));
                    if let Some(o) = outcome {
                        self.on_ble_hid_outcome(o, now_ms);
                    }
                }
                HostEvent::Notification { handle, value } => {
                    if let Some(ble) = self.ble_kbd.as_ref() {
                        if ble.inputs.keyboard == Some(handle)
                            && let Some(rep) = hid::keyboard(&value)
                        {
                            self.hid_reports = self.hid_reports.saturating_add(1);
                            self.events.push_back(BtWatchEvent::HidKeyboardReport(rep));
                        } else if ble.inputs.mouse == Some(handle)
                            && let Some((buttons, dx, dy, wheel)) = hid::mouse(&value)
                        {
                            self.hid_reports = self.hid_reports.saturating_add(1);
                            self.events.push_back(BtWatchEvent::HidMouseReport {
                                buttons,
                                dx,
                                dy,
                                wheel,
                            });
                        }
                    }
                }
                HostEvent::Disconnected { .. } => {
                    if self.ble_kbd.take().is_some() {
                        self.passkey = None;
                        self.events.push_back(BtWatchEvent::KeyboardDisconnected);
                    }
                }
                HostEvent::Failed(f) => {
                    self.last_error = 2;
                    self.events.push_back(BtWatchEvent::Trace(format!(
                        "Host failed step={:?} kind={:?} host_state={:?}",
                        f.step,
                        f.kind,
                        self.host.state()
                    )));
                    if self.host.state() == HostState::Broken {
                        // Recover automatically via HCI_Reset instead of staying wedged in Fault.
                        self.state = BtState::Booting;
                        self.in_flight = None;
                        self.init_cmds.clear();
                        let _ = self.host.start(now_ms);
                    } else if self.state == BtState::Scanning {
                        self.state = BtState::Ready;
                    }
                }
                _ => {}
            }
        }
    }

    fn send_ble_hid_req(&mut self, req: BleHidRequest, now_ms: u64) {
        match req {
            BleHidRequest::ReadByType { start, end } => {
                let _ = self.host.read_by_type(now_ms, start, end, Uuid::Uuid16(hid::CHARACTERISTIC));
            }
            BleHidRequest::FindInformation { start, end } => {
                let _ = self.host.find_information(now_ms, start, end);
            }
            BleHidRequest::Write { handle, value } => {
                let _ = self.host.write(now_ms, handle, &value);
            }
            BleHidRequest::WriteCommand { handle, value } => {
                if self.host.write_command(handle, &value).is_ok()
                    && let Some(o) =
                        self.ble_kbd.as_mut().and_then(|b| b.hid.as_mut()).map(BleHid::sent)
                {
                    self.on_ble_hid_outcome(o, now_ms);
                }
            }
        }
    }

    fn on_ble_hid_outcome(&mut self, outcome: BleHidOutcome, now_ms: u64) {
        match outcome {
            BleHidOutcome::Send => {
                if let Some(req) =
                    self.ble_kbd.as_mut().and_then(|b| b.hid.as_mut()).and_then(BleHid::request)
                {
                    self.send_ble_hid_req(req, now_ms);
                }
            }
            BleHidOutcome::Ready(inputs) => {
                if let Some(ble) = self.ble_kbd.as_mut() {
                    ble.inputs = inputs;
                    ble.ready = true;
                    let addr = ble.peer.address.0;
                    self.events.push_back(BtWatchEvent::KeyboardConnected {
                        addr,
                        transport: BtTransport::Le,
                    });
                }
            }
            BleHidOutcome::Unsupported | BleHidOutcome::Malformed => {
                let _ = self.host.disconnect(now_ms);
            }
        }
    }

    fn drain_headset_events(&mut self, now_ms: u64) {
        let mut drop_hs = false;
        let mut disconnect_acl = None;
        let mut new_bond = None;
        let mut auto_confirm = false;
        let mut encrypt_handle = None;
        if let Some(hs) = self.headset.as_mut() {
            let addr = hs.peer().0;
            let prev_acl = hs.acl_handle();
            while let Some(t) = hs.pop_trace() {
                self.events.push_back(BtWatchEvent::Trace(t));
            }
            while let Some(ev) = hs.poll_event() {
                match ev {
                    HeadsetEvent::LinkReady => {
                        self.headset_stage = "link-ready";
                        encrypt_handle = hs.acl_handle();
                        self.events.push_back(BtWatchEvent::Trace(format!(
                            "headset stage=link-ready acl={encrypt_handle:?}"
                        )));
                    }
                    HeadsetEvent::ChannelOpen => {
                        self.hfp_initiate_at = None;
                        self.headset_stage = "rfcomm-open";
                        self.events.push_back(BtWatchEvent::Trace(String::from(
                            "headset stage=rfcomm-open",
                        )));
                    }
                    HeadsetEvent::SlcReady => {
                        self.headset_stage = "slc-ready";
                        self.events.push_back(BtWatchEvent::HeadsetConnected { addr });
                    }
                    HeadsetEvent::ConfirmPasskey(pk) => {
                        // Headsets use Just Works SSP (IO_CAPABILITY_NO_INPUT_NO_OUTPUT — no display);
                        // auto-confirm immediately per Bluetooth Core Spec so AirPods pair smoothly.
                        self.headset_stage = "ssp-confirm";
                        auto_confirm = true;
                        self.events.push_back(BtWatchEvent::Trace(format!(
                            "headset auto-confirming Just Works SSP pk={pk:06}"
                        )));
                    }
                    HeadsetEvent::Bond { peer, key, key_type } => {
                        self.headset_stage = "bonded";
                        self.passkey = None;
                        self.confirm_active = false;
                        self.events.push_back(BtWatchEvent::Trace(format!(
                            "headset bonded key_type={key_type}"
                        )));
                        new_bond = Some((peer.0, key, key_type));
                    }
                    HeadsetEvent::AudioUp { codec, rate, .. } => {
                        self.headset_stage = "sco-up";
                        self.events.push_back(BtWatchEvent::HeadsetAudioUp { codec, rate });
                    }
                    HeadsetEvent::AudioDown => {
                        self.headset_stage = "slc-ready";
                        self.events.push_back(BtWatchEvent::HeadsetAudioDown);
                    }
                    HeadsetEvent::HeadsetWantsAudio => {}
                    HeadsetEvent::MicPcm16k(pcm) => {
                        self.events.push_back(BtWatchEvent::HeadsetMicPcm16k(pcm));
                    }
                    HeadsetEvent::Down(failure) => {
                        self.last_headset_failure = Some(failure);
                        self.last_error = 3;
                        drop_hs = true;
                        if !matches!(
                            failure,
                            bt_host::classic::Failure::PeerGone
                                | bt_host::classic::Failure::Connection(_)
                        ) {
                            disconnect_acl = prev_acl;
                        }
                        self.events.push_back(BtWatchEvent::HeadsetDisconnected);
                    }
                }
            }
        }
        if auto_confirm && let Some(hs) = self.headset.as_mut() {
            let _ = hs.confirm(true, now_ms);
        }
        if let Some(handle) = encrypt_handle {
            // Bluetooth Security Mode 4 (SSP) headsets like AirPods require ACL link encryption
            // after authentication before opening L2CAP SDP/RFCOMM channels.
            self.init_cmds.push_back(encode_set_connection_encryption(handle, true));
        }
        if let Some((addr, key, key_type)) = new_bond {
            self.add_classic_bond(addr, key);
            self.events.push_back(BtWatchEvent::ClassicBonded { addr, key, key_type });
        }
        if drop_hs && let Some(mut hs) = self.headset.take() {
            self.hfp_initiate_at = None;
            self.headset_stage = "idle";
            let queued_before = self.init_cmds.len();
            self.drain_headset_tx(&mut hs);
            let sent_disconnect = self.init_cmds.iter().skip(queued_before).any(|c| {
                c.len() >= 2 && u16::from_le_bytes([c[0], c[1]]) == hci::op::DISCONNECT
            });
            if !sent_disconnect && let Some(handle) = disconnect_acl {
                self.init_cmds.push_back(
                    Command::Disconnect { handle, reason: 0x13 }.encode(),
                );
            }
        }
    }

    fn drain_classic_kbd_events(&mut self) {
        let mut drop_kbd = false;
        let mut new_bond = None;
        if let Some(kbd) = self.classic_kbd.as_mut() {
            let addr = kbd.peer().0;
            while let Some(ev) = kbd.poll_event() {
                match ev {
                    ClassicHidpEvent::DisplayPasskey(pk) => {
                        self.passkey = Some(pk);
                        self.confirm_active = false;
                        self.events.push_back(BtWatchEvent::DisplayPasskey(pk));
                    }
                    ClassicHidpEvent::ConfirmPasskey(pk) => {
                        self.passkey = Some(pk);
                        self.confirm_active = true;
                        self.events.push_back(BtWatchEvent::ConfirmPasskey(pk));
                    }
                    ClassicHidpEvent::Bonded { peer, key, key_type } => {
                        self.passkey = None;
                        self.confirm_active = false;
                        new_bond = Some((peer.0, key, key_type));
                    }
                    ClassicHidpEvent::Ready => {
                        self.events.push_back(BtWatchEvent::KeyboardConnected {
                            addr,
                            transport: BtTransport::Classic,
                        });
                    }
                    ClassicHidpEvent::Keyboard(rep) => {
                        self.hid_reports = self.hid_reports.saturating_add(1);
                        self.events.push_back(BtWatchEvent::HidKeyboardReport(rep));
                    }
                    ClassicHidpEvent::Mouse { buttons, dx, dy, wheel } => {
                        self.hid_reports = self.hid_reports.saturating_add(1);
                        self.events.push_back(BtWatchEvent::HidMouseReport {
                            buttons,
                            dx,
                            dy,
                            wheel,
                        });
                    }
                    ClassicHidpEvent::Down => {
                        drop_kbd = true;
                        self.passkey = None;
                        self.confirm_active = false;
                        self.events.push_back(BtWatchEvent::KeyboardDisconnected);
                    }
                }
            }
        }
        if let Some((addr, key, key_type)) = new_bond {
            self.add_classic_bond(addr, key);
            self.events.push_back(BtWatchEvent::ClassicBonded { addr, key, key_type });
        }
        if drop_kbd {
            self.classic_kbd = None;
        }
    }

    fn drain_headset_tx(&mut self, hs: &mut HeadsetSession) {
        while let Some(c) = hs.pop_command() {
            self.init_cmds.push_back(c);
        }
        while let Some(a) = hs.pop_acl() {
            self.tx_queue.push_back((H4PacketType::Acl, a));
        }
        while let Some(s) = hs.pop_sco() {
            self.tx_queue.push_back((H4PacketType::Sco, s));
        }
    }

    /// Arbitrate HCI command credits (1 command in flight across Host, WatchInit, Headset, ClassicKbd)
    /// and flush ACL & SCO packets into `self.tx_queue`.
    fn pump_tx(&mut self, now_ms: u64) {
        // 1. Always drain ACL & SCO data packets.
        if let Some(hs) = self.headset.as_mut() {
            while let Some(a) = hs.pop_acl() {
                self.tx_queue.push_back((H4PacketType::Acl, a));
            }
            while let Some(s) = hs.pop_sco() {
                self.tx_queue.push_back((H4PacketType::Sco, s));
            }
        }
        if let Some(kbd) = self.classic_kbd.as_mut() {
            while let Some(a) = kbd.pop_acl() {
                self.tx_queue.push_back((H4PacketType::Acl, a));
            }
        }

        // 2. Serialize HCI commands when no command is in flight.
        if self.in_flight.is_none() {
            if let Some(cmd) = self.init_cmds.pop_front() {
                let op = u16::from_le_bytes([cmd[0], cmd[1]]);
                if self.tracing() {
                    self.events.push_back(BtWatchEvent::Trace(format!(
                        "HCI CMD WatchInit op={op:#06x} len={}",
                        cmd.len()
                    )));
                }
                self.in_flight = Some((CmdOwner::WatchInit, op));
                self.in_flight_since_ms = now_ms;
                self.tx_queue.push_back((H4PacketType::Command, cmd));
            } else if let Some(mut cmd) = self.headset.as_mut().and_then(HeadsetSession::pop_command) {
                let op = u16::from_le_bytes([cmd[0], cmd[1]]);
                // Allow role switch (`Allow_Role_Switch = 0x01`) on `Create_Connection` (`0x0405`)
                // so Apple AirPods Pro 3 and dual-bud headsets can accept pages cleanly.
                if op == 0x0405 && cmd.len() == 16 {
                    cmd[15] = 0x01;
                }
                self.events.push_back(BtWatchEvent::Trace(format!(
                    "HCI CMD Headset op={op:#06x} len={}",
                    cmd.len()
                )));
                self.in_flight = Some((CmdOwner::Headset, op));
                self.in_flight_since_ms = now_ms;
                self.tx_queue.push_back((H4PacketType::Command, cmd));
            } else if let Some(cmd) =
                self.classic_kbd.as_mut().and_then(ClassicHidpSsp::pop_command)
            {
                let op = u16::from_le_bytes([cmd[0], cmd[1]]);
                self.events.push_back(BtWatchEvent::Trace(format!(
                    "HCI CMD ClassicKbd op={op:#06x} len={}",
                    cmd.len()
                )));
                self.in_flight = Some((CmdOwner::ClassicKbd, op));
                self.in_flight_since_ms = now_ms;
                self.tx_queue.push_back((H4PacketType::Command, cmd));
            } else if let Some(mut tx) = self.host.poll_transmit() {
                match tx.kind {
                    HostPacketType::Command => {
                        let op = u16::from_le_bytes([tx.bytes[0], tx.bytes[1]]);
                        // Never let `bt_host::Host` (`start_discovery`, `pair`, `encrypt`) clear
                        // Classic BR/EDR ConnectionComplete / SSP / eSCO bits from Set_Event_Mask!
                        if op == 0x0C01 && tx.bytes.len() == 11 {
                            let existing = u64::from_le_bytes([
                                tx.bytes[3], tx.bytes[4], tx.bytes[5], tx.bytes[6],
                                tx.bytes[7], tx.bytes[8], tx.bytes[9], tx.bytes[10],
                            ]);
                            let merged = existing | WATCH_EVENT_MASK;
                            tx.bytes[3..11].copy_from_slice(&merged.to_le_bytes());
                        }
                        if self.ble_kbd.is_some() {
                            self.events.push_back(BtWatchEvent::Trace(format!(
                                "HCI CMD Host op={op:#06x} len={}",
                                tx.bytes.len()
                            )));
                        }
                        self.in_flight = Some((CmdOwner::Host, op));
                        self.in_flight_since_ms = now_ms;
                        self.tx_queue.push_back((H4PacketType::Command, tx.bytes));
                    }
                    HostPacketType::Acl => {
                        self.tx_queue.push_back((H4PacketType::Acl, tx.bytes));
                    }
                    HostPacketType::Event => {}
                }
            }
        } else {
            // Even while a command is in flight, drain any ready BLE ACL packets from Host.
            while self.host.command_credits() == 0 {
                let Some(tx) = self.host.poll_transmit() else { break };
                if tx.kind == HostPacketType::Acl {
                    self.tx_queue.push_back((H4PacketType::Acl, tx.bytes));
                }
            }
        }
    }

    fn next_u64(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_rand16(&mut self) -> [u8; 16] {
        let a = self.next_u64().to_le_bytes();
        let b = self.next_u64().to_le_bytes();
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&a);
        out[8..].copy_from_slice(&b);
        out
    }

    fn next_passkey(&mut self) -> u32 {
        (self.next_u64() % 1_000_000) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec;
    use bt_host::rfcomm;

    fn make_event(code: u8, params: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + params.len());
        out.push(code);
        out.push(params.len() as u8);
        out.extend_from_slice(params);
        out
    }

    fn make_cmd_complete(opcode: u16, status: u8, rest: &[u8]) -> Vec<u8> {
        let mut p = Vec::with_capacity(4 + rest.len());
        p.push(1); // Num_HCI_Command_Packets
        p.extend_from_slice(&opcode.to_le_bytes());
        p.push(status);
        p.extend_from_slice(rest);
        make_event(hci::event_code::COMMAND_COMPLETE, &p)
    }

    #[test]
    fn cvsd_encode_decode_silence_and_tone_roundtrip() {
        // 1. Silence should stay close to zero.
        let mut enc = CvsdEncoder::new();
        let mut dec = CvsdDecoder::new();
        let silence = vec![0i16; 80];
        let mut bits = Vec::new();
        enc.encode(&silence, &mut bits);
        assert_eq!(bits.len(), 80);
        // Alternating bits produce 0x55 or 0xAA in steady state.
        assert!(bits[10..].iter().all(|&b| b == 0x55 || b == 0xAA));
        let mut decoded = Vec::new();
        dec.decode(&bits, &mut decoded);
        assert_eq!(decoded.len(), 80);
        assert!(decoded.iter().all(|&s| s.abs() < 64));

        // 2. 400 Hz triangle/sine-like wave at 8 kHz (20 samples/period, amplitude 12000).
        enc.reset();
        dec.reset();
        let mut tone = Vec::with_capacity(200);
        for i in 0..200i32 {
            // Quarter-wave symmetric triangle approximation of 400 Hz tone
            let phase = i % 20;
            let s = if phase < 5 {
                phase * 2400
            } else if phase < 15 {
                12000 - (phase - 5) * 2400
            } else {
                -12000 + (phase - 15) * 2400
            };
            tone.push(s as i16);
        }
        bits.clear();
        decoded.clear();
        enc.encode(&tone, &mut bits);
        dec.decode(&bits, &mut decoded);

        // Verify high correlation & small RMS error after 20-sample warmup.
        let mut sig_energy = 0f64;
        let mut err_energy = 0f64;
        for (&orig, &rec) in tone[20..].iter().zip(decoded[20..].iter()) {
            let o = f64::from(orig);
            let e = o - f64::from(rec);
            sig_energy += o * o;
            err_energy += e * e;
        }
        let snr_db = 10.0 * (sig_energy / err_energy.max(1.0)).log10();
        assert!(snr_db > 15.0, "CVSD 400 Hz SNR too low: {snr_db:.2} dB");
    }

    #[test]
    fn resampler_8k_16k_roundtrip_and_sco_framing() {
        let mut up = Resampler8to16::new();
        let mut out16 = Vec::new();
        up.push(&[0, 1000, 2000, 3000], &mut out16);
        assert_eq!(out16, [0, 0, 500, 1000, 1500, 2000, 2500, 3000]);
        // Continuity across packet boundary (prev = 3000 -> next = 5000 -> mid = 4000).
        let mut out16_next = Vec::new();
        up.push(&[5000], &mut out16_next);
        assert_eq!(out16_next, [4000, 5000]);

        let mut down8 = Vec::new();
        downsample_16k_to_8k(&[1000, 1000, 2000, 4000], &mut down8);
        assert_eq!(down8, [1000, 3000]);

        // HCI SCO packet framing
        let pkt = encode_sco_packet(0x0102, &[0x55; 60]).unwrap();
        let (hdr, body) = parse_sco_packet(&pkt).unwrap();
        assert_eq!(hdr.handle, 0x0102);
        assert_eq!(hdr.packet_status, 0);
        assert_eq!(hdr.length, 60);
        assert_eq!(body.len(), 60);
    }

    #[test]
    fn device_classification_headset_keyboard_other() {
        let mk = |cod: Option<u32>, app: Option<u16>, uuids: &[u16]| {
            // Build via Host discovery helper by parsing a synthetic Device directly.
            // Use `bt_host::discovery::Device` fields via inquiry/LE helper or direct struct?
            // Note `name_complete` is private in `bt_host::discovery::Device`, so drive `Host`!
            let mut host = Host::new(HostConfig::default()).unwrap();
            host.start(0).unwrap();
            // Fast-forward Host init (Reset, Version, BdAddr, BufSize, LeBufSize, EventMask, LeEventMask)
            let steps: &[(u16, &[u8])] = &[
                (hci::op::RESET, &[]),
                (hci::op::READ_LOCAL_VERSION_INFORMATION, &[8, 0, 0, 8, 0x1D, 0, 0, 0]),
                (hci::op::READ_BD_ADDR, &[1, 2, 3, 4, 5, 6]),
                (hci::op::READ_BUFFER_SIZE, &[0x00, 0x01, 60, 8, 0, 8, 0]),
                (hci::op::LE_READ_BUFFER_SIZE, &[0xFB, 0x00, 8]),
                (hci::op::SET_EVENT_MASK, &[]),
                (hci::op::LE_SET_EVENT_MASK, &[]),
            ];
            for &(op, rest) in steps {
                let tx = host.poll_transmit().unwrap();
                assert_eq!(u16::from_le_bytes([tx.bytes[0], tx.bytes[1]]), op);
                host.handle_event(10, &make_cmd_complete(op, 0, rest)).unwrap();
            }
            assert!(matches!(host.poll_event(), Some(HostEvent::Ready(_))));

            // Run discovery with 100 ms LE scan + 1.28 s inquiry
            let cfg = DiscoveryConfig {
                interval: 0x0060,
                window: 0x0030,
                le_ms: if app.is_some() || cod.is_none() { 100 } else { 0 },
                active: true,
                inquiry_length: if cod.is_some() { 1 } else { 0 },
                names: false,
            };
            host.start_discovery(20, cfg).unwrap();
            let mut t = 20u64;
            loop {
                while let Some(tx) = host.poll_transmit() {
                    let op = u16::from_le_bytes([tx.bytes[0], tx.bytes[1]]);
                    if op == hci::op::INQUIRY {
                        host.handle_event(
                            t,
                            &make_event(hci::event_code::COMMAND_STATUS, &[0, 1, 0x01, 0x04]),
                        )
                        .unwrap();
                        if let Some(c) = cod {
                            let mut eir_ev = vec![1u8]; // num_responses = 1
                            eir_ev.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
                            eir_ev.extend_from_slice(&[1, 0]);
                            let cb = c.to_le_bytes();
                            eir_ev.extend_from_slice(&[cb[0], cb[1], cb[2]]);
                            eir_ev.extend_from_slice(&[0, 0, (-50i8) as u8]);
                            let mut eir = Vec::new();
                            if !uuids.is_empty() {
                                eir.push((1 + uuids.len() * 2) as u8);
                                eir.push(0x03);
                                for u in uuids {
                                    eir.extend_from_slice(&u.to_le_bytes());
                                }
                            }
                            eir.resize(240, 0);
                            eir_ev.extend_from_slice(&eir);
                            host.handle_event(
                                t,
                                &make_event(hci::event_code::EXTENDED_INQUIRY_RESULT, &eir_ev),
                            )
                            .unwrap();
                        }
                        host.handle_event(t, &make_event(hci::event_code::INQUIRY_COMPLETE, &[0]))
                            .unwrap();
                    } else {
                        host.handle_event(t, &make_cmd_complete(op, 0, &[])).unwrap();
                        if op == hci::op::LE_SET_SCAN_ENABLE && tx.bytes[3] == 1 {
                            // Inject LE Advertising Report
                            let mut ad = Vec::new();
                            if let Some(a) = app {
                                ad.extend_from_slice(&[3, 0x19]);
                                ad.extend_from_slice(&a.to_le_bytes());
                            }
                            if !uuids.is_empty() {
                                ad.push((1 + uuids.len() * 2) as u8);
                                ad.push(0x03);
                                for u in uuids {
                                    ad.extend_from_slice(&u.to_le_bytes());
                                }
                            }
                            let mut p = vec![hci::le_subevent::ADVERTISING_REPORT, 1, 0, 1];
                            p.extend_from_slice(&[1, 2, 3, 4, 5, 0xC1]);
                            p.push(ad.len() as u8);
                            p.extend_from_slice(&ad);
                            p.push((-45i8) as u8);
                            host.handle_event(t, &make_event(hci::event_code::LE_META, &p)).unwrap();
                            t += 150;
                            host.tick(t);
                        }
                    }
                }
                while let Some(ev) = host.poll_event() {
                    if let HostEvent::DiscoveryComplete { devices, .. } = ev {
                        return devices.into_iter().next().unwrap();
                    }
                }
                t += 50;
                host.tick(t);
            }
        };

        // AirPods Pro: CoD 0x240404 (Audio/Video + Wearable Headset) + HFP/A2DP
        let airpods = mk(Some(0x240404), None, &[0x111E, 0x110B]);
        assert_eq!(classify_device(&airpods), BtDeviceClass::Headset);

        // Classic HID Keyboard: CoD 0x002540 (Peripheral + Keyboard)
        let classic_kbd = mk(Some(0x002540), None, &[0x1124]);
        assert_eq!(classify_device(&classic_kbd), BtDeviceClass::Keyboard);

        // BLE HID Keyboard: Appearance 0x03C1 + UUID 0x1812
        let ble_kbd = mk(None, Some(0x03C1), &[0x1812]);
        assert_eq!(classify_device(&ble_kbd), BtDeviceClass::Keyboard);

        // BLE Earbuds: Appearance 0x0841
        let ble_buds = mk(None, Some(0x0841), &[]);
        assert_eq!(classify_device(&ble_buds), BtDeviceClass::Headset);

        // Phone: CoD 0x5A020C
        let phone = mk(Some(0x5A020C), None, &[]);
        assert_eq!(classify_device(&phone), BtDeviceClass::Other);
    }

    #[test]
    fn classic_hidp_ssp_passkey_notification_and_boot_report_decode() {
        let peer = Address([0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        let mut sess = ClassicHidpSsp::new(peer, HidpRole::Keyboard, HidpSspMode::Pair, 256);
        sess.start(0).unwrap();

        // 1. Expect Write_Simple_Pairing_Mode(1) then Create_Connection
        let c0 = sess.pop_command().unwrap();
        assert_eq!(u16::from_le_bytes([c0[0], c0[1]]), hci::op::WRITE_SIMPLE_PAIRING_MODE);
        assert_eq!(c0[3], 1);
        let c1 = sess.pop_command().unwrap();
        assert_eq!(u16::from_le_bytes([c1[0], c1[1]]), hci::op::CREATE_CONNECTION);

        // 2. Connection Complete -> Authentication_Requested
        sess.handle_event(
            &HciEvent::ConnectionComplete {
                status: 0,
                handle: 0x0042,
                peer,
                link_type: classic::LINK_TYPE_ACL,
            },
            100,
        );
        let c2 = sess.pop_command().unwrap();
        assert_eq!(u16::from_le_bytes([c2[0], c2[1]]), hci::op::AUTHENTICATION_REQUESTED);

        // 3. Link Key Request -> Negative Reply (triggers SSP)
        sess.handle_event(&HciEvent::LinkKeyRequest { peer }, 110);
        let c3 = sess.pop_command().unwrap();
        assert_eq!(u16::from_le_bytes([c3[0], c3[1]]), hci::op::LINK_KEY_REQUEST_NEGATIVE_REPLY);

        // 4. IO Capability Request -> Reply with DisplayOnly (0x00) + MITM General Bonding (0x05)
        sess.handle_event(&HciEvent::IoCapabilityRequest { peer }, 120);
        let c4 = sess.pop_command().unwrap();
        assert_eq!(u16::from_le_bytes([c4[0], c4[1]]), hci::op::IO_CAPABILITY_REQUEST_REPLY);
        assert_eq!(c4[9], IO_CAPABILITY_DISPLAY_ONLY);
        assert_eq!(c4[10], hci::OOB_DATA_NONE);
        assert_eq!(c4[11], AUTH_MITM_GENERAL_BONDING);

        // 5. User Passkey Notification (0x3B) -> exposes 6-digit passkey 482910 for watch UI
        let mut pk_params = Vec::new();
        pk_params.extend_from_slice(&peer.0);
        pk_params.extend_from_slice(&482_910u32.to_le_bytes());
        sess.handle_event(
            &HciEvent::Other {
                code: hci::event_code::USER_PASSKEY_NOTIFICATION,
                params: &pk_params,
            },
            130,
        );
        assert_eq!(sess.passkey(), Some(482_910));
        assert_eq!(sess.poll_event(), Some(ClassicHidpEvent::DisplayPasskey(482_910)));

        // 6. Simple Pairing Complete + Link Key Notification + Authentication Complete
        let link_key = [0xABu8; 16];
        sess.handle_event(&HciEvent::SimplePairingComplete { status: 0, peer }, 200);
        sess.handle_event(
            &HciEvent::LinkKeyNotification { peer, key: link_key, key_type: 0x05 },
            210,
        );
        sess.handle_event(&HciEvent::AuthenticationComplete { status: 0, handle: 0x0042 }, 220);

        // Expect Set_Connection_Encryption(0x0042, 1)
        let c5 = sess.pop_command().unwrap();
        assert_eq!(u16::from_le_bytes([c5[0], c5[1]]), HCI_OP_SET_CONNECTION_ENCRYPTION);
        assert_eq!(&c5[3..6], &[0x42, 0x00, 0x01]);

        // 7. Encryption Change (enabled=1) -> Bonded + L2CAP Connection Request for Control PSM 0x0011
        sess.handle_event(
            &HciEvent::Other {
                code: hci::event_code::ENCRYPTION_CHANGE,
                params: &[0x00, 0x42, 0x00, 0x01],
            },
            250,
        );
        assert_eq!(
            sess.poll_event(),
            Some(ClassicHidpEvent::Bonded { peer, key: link_key, key_type: 0x05 })
        );

        // Complete L2CAP Control (PSM 0x0011) + Interrupt (PSM 0x0013) signaling
        let drive_l2cap_open = |s: &mut ClassicHidpSsp, peer_cid: u16, local_cid: u16, t: u64| {
            // Host sent Connection Request (code 2)
            let req = s.pop_acl().unwrap();
            let id = req[9]; // ACL(4) + L2CAP(4) + code(1) + id(1)
            // Peer replies Connection Response (code 3, success)
            let conn_rsp = l2cap::basic_frame(
                1,
                &[
                    3,
                    id,
                    8,
                    0,
                    peer_cid as u8,
                    (peer_cid >> 8) as u8,
                    local_cid as u8,
                    (local_cid >> 8) as u8,
                    0,
                    0,
                    0,
                    0,
                ],
            );
            s.handle_acl(0x0042, Boundary::FirstFlushable, &conn_rsp, t).unwrap();
            // Host sent Configure Request (code 4)
            let cfg = s.pop_acl().unwrap();
            let cfg_id = cfg[9];
            // Peer sends Configure Response (code 5, success) + peer Configure Request (code 4)
            let cfg_rsp = l2cap::basic_frame(
                1,
                &[5, cfg_id, 6, 0, local_cid as u8, (local_cid >> 8) as u8, 0, 0, 0, 0],
            );
            s.handle_acl(0x0042, Boundary::FirstFlushable, &cfg_rsp, t + 1).unwrap();
            let peer_cfg = l2cap::basic_frame(
                1,
                &[4, 0x55, 4, 0, local_cid as u8, (local_cid >> 8) as u8, 0, 0],
            );
            s.handle_acl(0x0042, Boundary::FirstFlushable, &peer_cfg, t + 2).unwrap();
            // Host replied Configure Response
            let _ = s.pop_acl().unwrap();
        };

        drive_l2cap_open(&mut sess, 0x0050, 0x0040, 300);
        drive_l2cap_open(&mut sess, 0x0051, 0x0041, 310);

        // Host sent SET_PROTOCOL(boot) = [0x70] on peer Control CID 0x0050
        let set_proto = sess.pop_acl().unwrap();
        assert_eq!(set_proto[8..], [0x70]);

        // Peer answers HANDSHAKE(0x00) on local Control CID 0x0040 -> Ready!
        let hs_ok = l2cap::basic_frame(0x0040, &[0x00]);
        sess.handle_acl(0x0042, Boundary::FirstFlushable, &hs_ok, 320).unwrap();
        assert_eq!(sess.state(), ClassicHidpState::Ready);
        assert_eq!(sess.poll_event(), Some(ClassicHidpEvent::Ready));

        // Peer sends HID Boot Keyboard report: Shift + 'H' (usage 0x0B) on local Interrupt CID 0x0041
        let kbd_sdu = [0xA1, 0x01, 0x02, 0x00, 0x0B, 0x00, 0x00, 0x00, 0x00, 0x00];
        let kbd_frame = l2cap::basic_frame(0x0041, &kbd_sdu);
        sess.handle_acl(0x0042, Boundary::FirstFlushable, &kbd_frame, 330).unwrap();
        assert_eq!(
            sess.poll_event(),
            Some(ClassicHidpEvent::Keyboard([0x02, 0x00, 0x0B, 0, 0, 0, 0, 0]))
        );
        assert_eq!(hid_boot_key_to_ascii(0x02, 0x0B), Some(b'H'));
        assert_eq!(hid_boot_key_to_ascii(0x00, 0x04), Some(b'a'));
        assert_eq!(hid_boot_key_to_ascii(0x00, 0x28), Some(b'\n'));
    }

    #[test]
    fn hfp_headset_session_slc_esco_and_cvsd_audio_flow() {
        let peer = Address([0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6]);
        let bond_key = [0x5Au8; 16];
        let mut hs =
            HeadsetSession::new(peer, Admission::Bond(bond_key), 256, ScoFormat::RawCvsd).unwrap();
        hs.start(0).unwrap();
        let _ = hs.pop_command().unwrap(); // Create_Connection

        // Connect + authenticate with stored link key
        hs.handle_event(
            &HciEvent::ConnectionComplete {
                status: 0,
                handle: 0x0010,
                peer,
                link_type: classic::LINK_TYPE_ACL,
            },
            10,
        );
        let _ = hs.pop_command().unwrap(); // Authentication_Requested
        hs.handle_event(&HciEvent::LinkKeyRequest { peer }, 20);
        let _ = hs.pop_command().unwrap(); // Link_Key_Request_Reply
        hs.handle_event(&HciEvent::AuthenticationComplete { status: 0, handle: 0x0010 }, 30);
        assert_eq!(hs.poll_event(), Some(HeadsetEvent::LinkReady));

        // Open L2CAP RFCOMM channel (PSM 0x0003) from headset side
        let conn_req = l2cap::basic_frame(1, &[2, 1, 4, 0, 0x03, 0x00, 0x60, 0x00]);
        hs.handle_acl(0x0010, Boundary::FirstFlushable, &conn_req, 40).unwrap();
        let _ = hs.pop_acl().unwrap(); // Connection Response
        let _ = hs.pop_acl().unwrap(); // Configure Request (our CID = 0x0040)
        // Headset configures + accepts our configure
        let peer_cfg = l2cap::basic_frame(1, &[4, 2, 4, 0, 0x40, 0x00, 0, 0]);
        hs.handle_acl(0x0010, Boundary::FirstFlushable, &peer_cfg, 45).unwrap();
        let _ = hs.pop_acl().unwrap(); // Configure Response
        let cfg_rsp = l2cap::basic_frame(1, &[5, 1, 6, 0, 0x40, 0x00, 0, 0, 0, 0]);
        hs.handle_acl(0x0010, Boundary::FirstFlushable, &cfg_rsp, 50).unwrap();

        // Open RFCOMM mux (SABM DLCI 0) and HFP AT channel (SABM DLCI 2 = channel 1, dir 0)
        let sabm0 = rfcomm::encode(0, true, true, rfcomm::frame::SABM, &[]);
        hs.handle_acl(0x0010, Boundary::FirstFlushable, &l2cap::basic_frame(0x0040, &sabm0), 60)
            .unwrap();
        let _ = hs.pop_acl().unwrap(); // UA DLCI 0
        let sabm2 = rfcomm::encode(2, true, true, rfcomm::frame::SABM, &[]);
        hs.handle_acl(0x0010, Boundary::FirstFlushable, &l2cap::basic_frame(0x0040, &sabm2), 70)
            .unwrap();
        let _ = hs.pop_acl().unwrap(); // UA DLCI 2
        assert_eq!(hs.poll_event(), Some(HeadsetEvent::ChannelOpen));

        // Drive HFP 1.8 SLC AT commands over RFCOMM UIH frames on DLCI 2
        let send_at = |h: &mut HeadsetSession, cmd: &[u8], t: u64| {
            let uih = rfcomm::encode(2, true, false, rfcomm::frame::UIH, cmd);
            h.handle_acl(0x0010, Boundary::FirstFlushable, &l2cap::basic_frame(0x0040, &uih), t)
                .unwrap();
            while h.pop_acl().is_some() {}
        };
        send_at(&mut hs, b"AT+BRSF=128\r", 80); // Codec negotiation supported
        send_at(&mut hs, b"AT+BAC=1,2\r", 90);  // Offers CVSD (1) + mSBC (2)
        send_at(&mut hs, b"AT+CIND=?\r", 100);
        send_at(&mut hs, b"AT+CIND?\r", 110);
        send_at(&mut hs, b"AT+CMER=3,0,0,1\r", 120);
        assert_eq!(hs.ag_state(), AgState::Ready);
        assert_eq!(hs.poll_event(), Some(HeadsetEvent::SlcReady));

        // Request audio -> AG selects CVSD (1) and sends +BCS: 1
        assert_eq!(hs.request_audio(200), Asked::Accepted(Codec::Cvsd));
        while hs.pop_acl().is_some() {}

        // Headset confirms AT+BCS=1 -> AG emits Setup_Synchronous_Connection
        send_at(&mut hs, b"AT+BCS=1\r", 210);
        let setup_sco = hs.pop_command().expect("expected Setup_Synchronous_Connection");
        assert_eq!(
            u16::from_le_bytes([setup_sco[0], setup_sco[1]]),
            sco::op::SETUP_SYNCHRONOUS_CONNECTION
        );

        // Controller answers Synchronous_Connection_Complete (handle=0x0101, eSCO, CVSD)
        let mut sc = [0u8; 17];
        sc[0] = 0; // status = success
        sc[1..3].copy_from_slice(&0x0101u16.to_le_bytes());
        sc[3..9].copy_from_slice(&peer.0);
        sc[9] = 0x02; // eSCO
        sc[10] = 12;
        sc[11] = 2;
        sc[12..14].copy_from_slice(&60u16.to_le_bytes());
        sc[14..16].copy_from_slice(&60u16.to_le_bytes());
        sc[16] = 0x02; // CVSD
        hs.handle_event(
            &HciEvent::Other {
                code: sco::event_code::SYNCHRONOUS_CONNECTION_COMPLETE,
                params: &sc,
            },
            250,
        );
        assert_eq!(
            hs.poll_event(),
            Some(HeadsetEvent::AudioUp { codec: Codec::Cvsd, rate: 8_000, sco_handle: 0x0101 })
        );

        // Bidirectional HCI SCO: push 120 samples of 16 kHz speaker PCM -> 1 SCO packet (60 bytes CVSD)
        let spk_16k = vec![1000i16; 120];
        assert_eq!(hs.push_speaker_pcm_16k(&spk_16k), 1);
        let sco_tx = hs.pop_sco().expect("expected SCO TX packet");
        let (hdr, payload) = parse_sco_packet(&sco_tx).unwrap();
        assert_eq!(hdr.handle, 0x0101);
        assert_eq!(payload.len(), 60);

        // Feed that SCO packet back as RX -> decodes 60 bytes CVSD to 120 samples of 16 kHz mic PCM!
        let mic_16k = hs.handle_sco(&sco_tx).expect("expected 16 kHz mic PCM");
        assert_eq!(mic_16k.len(), 120);
        assert_eq!(hs.sco_stats(), (1, 1));
    }

    #[test]
    fn ipc_wire_codecs_roundtrip() {
        for req in [
            BtRequest::GetTelemetry,
            BtRequest::StartScan,
            BtRequest::StopScan,
            BtRequest::ConnectHeadset { addr: [1, 2, 3, 4, 5, 6], pair: true },
            BtRequest::DisconnectHeadset,
            BtRequest::SetHeadsetAudio { active: true },
            BtRequest::ConnectKeyboard {
                addr: [6, 5, 4, 3, 2, 1],
                addr_type: 1,
                transport: BtTransport::Le,
                pair: false,
            },
            BtRequest::DisconnectKeyboard,
            BtRequest::ConfirmPasskey { accept: true },
            BtRequest::GetDevice { index: 3 },
        ] {
            assert_eq!(BtRequest::decode(&req.encode()), Some(req));
        }

        let mut dev = BtDeviceInfo {
            addr: [0x10, 0x20, 0x30, 0x40, 0x50, 0x60],
            addr_type: 0,
            transport: BtTransport::Classic,
            class: BtDeviceClass::Headset,
            rssi: -48,
            paired: true,
            connected: true,
            name_len: 0,
            name: [0; BT_MAX_NAME_LEN],
        };
        dev.set_name("AirPods Pro 3");
        assert_eq!(dev.name_str(), "AirPods Pro 3");
        assert_eq!(BtDeviceInfo::decode(&dev.encode()), Some(dev));

        let tel = BtTelemetry {
            state: BtState::Ready,
            wcn3990_online: true,
            scanning: false,
            headset_connected: true,
            headset_audio_live: true,
            keyboard_connected: true,
            passkey_active: true,
            confirm_active: false,
            discovered_count: 5,
            sco_codec: 1,
            last_error: 0,
            passkey: 123_456,
            local_addr: [1, 2, 3, 4, 5, 6],
            headset_addr: [7, 8, 9, 10, 11, 12],
            keyboard_addr: [13, 14, 15, 16, 17, 18],
            sco_rx_packets: 420,
            sco_tx_packets: 418,
            hid_reports: 99,
            soc_rom_ver: 0x0201,
            soc_patch_ver: 0x0014,
        };
        assert_eq!(BtTelemetry::decode(&tel.encode()), Some(tel));
    }

    #[test]
    fn bt_watch_init_queues_event_mask_and_qca_sco_over_hci() {
        let mut watch = BtWatch::new(ScoFormat::LinearPcm8k);
        watch.set_soc_version(0x0201, 0x0014);
        watch.start(0).unwrap();

        let init_replies: &[(u16, &[u8])] = &[
            (hci::op::RESET, &[]),
            (hci::op::READ_LOCAL_VERSION_INFORMATION, &[8, 0, 0, 8, 0x1D, 0, 0, 0]),
            (hci::op::READ_BD_ADDR, &[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01]),
            (hci::op::READ_BUFFER_SIZE, &[0x00, 0x01, 60, 8, 0, 8, 0]),
            (hci::op::LE_READ_BUFFER_SIZE, &[0xFB, 0x00, 8]),
            (hci::op::SET_EVENT_MASK, &[]),
            (hci::op::LE_SET_EVENT_MASK, &[]),
        ];
        for &(op, rest) in init_replies {
            let (kind, bytes) = watch.poll_tx().unwrap();
            assert_eq!(kind, H4PacketType::Command);
            assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), op);
            watch.handle_packet(H4PacketType::Event, &make_cmd_complete(op, 0, rest), 10);
        }
        assert_eq!(
            watch.poll_event(),
            Some(BtWatchEvent::Ready { local_addr: [0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01] })
        );

        // Next 5 init commands: WATCH_EVENT_MASK, sync flow control, Class of Device, Local Name, Scan Enable
        let init_watch_ops = [
            hci::op::SET_EVENT_MASK,
            HCI_OP_WRITE_SYNC_FLOW_CONTROL,
            0x0C24,
            0x0C13,
            0x0C1A,
        ];
        for op in init_watch_ops {
            let (k, c) = watch.poll_tx().unwrap();
            assert_eq!(k, H4PacketType::Command);
            assert_eq!(u16::from_le_bytes([c[0], c[1]]), op);
            watch.handle_packet(H4PacketType::Event, &make_cmd_complete(op, 0, &[]), 20);
        }

        let tel = watch.telemetry();
        assert!(tel.wcn3990_online);
        assert_eq!(tel.state, BtState::Ready);
        assert_eq!(tel.local_addr, [0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01]);
        assert_eq!(tel.soc_rom_ver, 0x0201);
        assert_eq!(String::from("ok").len(), 2);
    }

    #[test]
    fn bt_watch_discovery_preserves_event_mask_and_headset_allows_role_switch() {
        let mut watch = BtWatch::new(ScoFormat::LinearPcm8k);
        watch.start(0).unwrap();
        let init_replies: &[(u16, &[u8])] = &[
            (hci::op::RESET, &[]),
            (hci::op::READ_LOCAL_VERSION_INFORMATION, &[8, 0, 0, 8, 0x1D, 0, 0, 0]),
            (hci::op::READ_BD_ADDR, &[1, 2, 3, 4, 5, 6]),
            (hci::op::READ_BUFFER_SIZE, &[0x00, 0x01, 60, 8, 0, 8, 0]),
            (hci::op::LE_READ_BUFFER_SIZE, &[0xFB, 0x00, 8]),
            (hci::op::SET_EVENT_MASK, &[]),
            (hci::op::LE_SET_EVENT_MASK, &[]),
            (hci::op::SET_EVENT_MASK, &[]),
            (HCI_OP_WRITE_SYNC_FLOW_CONTROL, &[]),
            (0x0C24, &[]),
            (0x0C13, &[]),
            (0x0C1A, &[]),
        ];
        for &(op, rest) in init_replies {
            let (_, bytes) = watch.poll_tx().unwrap();
            assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), op);
            watch.handle_packet(H4PacketType::Event, &make_cmd_complete(op, 0, rest), 10);
        }

        // Start discovery — Host sends Set_Event_Mask(DISCOVERY_EVENT_MASK), which BtWatch MUST
        // OR with WATCH_EVENT_MASK so ConnectionComplete (bit 2) & SSP bits are never masked out!
        watch.start_scan(20).unwrap();
        let (_, disc_mask_cmd) = watch.poll_tx().unwrap();
        assert_eq!(u16::from_le_bytes([disc_mask_cmd[0], disc_mask_cmd[1]]), hci::op::SET_EVENT_MASK);
        let mask = u64::from_le_bytes(disc_mask_cmd[3..11].try_into().unwrap());
        assert_eq!(mask & WATCH_EVENT_MASK, WATCH_EVENT_MASK);
        assert_ne!(mask & (1 << 2), 0, "ConnectionComplete bit must stay enabled");

        // Now complete that command and connect a headset: CreateConnection must allow role switch.
        watch.handle_packet(
            H4PacketType::Event,
            &make_cmd_complete(hci::op::SET_EVENT_MASK, 0, &[]),
            30,
        );
        // Drain LE_Set_Scan_Parameters so in_flight clears before connect_headset
        let (_, scan_param) = watch.poll_tx().unwrap();
        let scan_op = u16::from_le_bytes([scan_param[0], scan_param[1]]);
        watch.handle_packet(H4PacketType::Event, &make_cmd_complete(scan_op, 0, &[]), 35);
        // Next is LE_Set_Scan_Enable
        let (_, scan_en) = watch.poll_tx().unwrap();
        let en_op = u16::from_le_bytes([scan_en[0], scan_en[1]]);
        watch.handle_packet(H4PacketType::Event, &make_cmd_complete(en_op, 0, &[]), 40);

        let headset = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        watch.connect_headset(headset, true, 50).unwrap();
        // Expect Inquiry_Cancel, SetEventMask(WATCH_EVENT_MASK), WriteSimplePairingMode, CreateConnection
        let mut saw_create = false;
        for step in 0..6 {
            let Some((_, cmd)) = watch.poll_tx() else { break };
            let op = u16::from_le_bytes([cmd[0], cmd[1]]);
            if op == 0x0405 {
                assert_eq!(cmd.len(), 16);
                assert_eq!(cmd[15], 0x01, "CreateConnection must allow role switch for AirPods");
                saw_create = true;
                break;
            }
            watch.handle_packet(H4PacketType::Event, &make_cmd_complete(op, 0, &[]), 60 + step * 5);
        }
        assert!(saw_create, "expected CreateConnection command to be emitted");
        assert!(watch.has_headset_session());
        assert_eq!(watch.headset_stage(), "paging");

        // Simulate Page Timeout (Connection_Complete status=0x04): session and stage must reset to idle!
        watch.handle_packet(
            H4PacketType::Event,
            &[0x0F, 4, 0x00, 1, 0x05, 0x04], // Command_Status(CreateConnection, OK)
            100,
        );
        watch.handle_packet(
            H4PacketType::Event,
            &[0x03, 11, 0x04, 0x02, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x01, 0x00],
            200,
        );
        assert!(!watch.has_headset_session(), "failed page must drop headset session");
        assert_eq!(watch.headset_stage(), "idle", "failed page must reset headset_stage to idle");
    }
}
