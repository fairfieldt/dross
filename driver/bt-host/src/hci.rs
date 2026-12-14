//! HCI packets: formats from Vol 4 Part E §5.4, commands and events from §7.
//!
//! Packets here carry no transport framing. On the UART transport each one is preceded by its
//! [`PacketType`] byte (Vol 4 Part A §2).

use alloc::vec::Vec;
use core::fmt;

use crate::addr::{Address, AddressKind, Peer};
use crate::{Error, le16};

/// UART transport packet type indicators (Vol 4 Part A §2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PacketType {
    Command = 0x01,
    Acl = 0x02,
    Event = 0x04,
}

/// A command packet's header: opcode (2 bytes) and parameter length, before the parameters
/// (§5.4.1).
pub const COMMAND_HEADER: usize = 4;

/// Opcode from group and command field (§5.4.1: OCF in bits 9:0, OGF in bits 15:10).
pub const fn opcode(ogf: u8, ocf: u16) -> u16 {
    ((ogf as u16) << 10) | (ocf & 0x03FF)
}

/// Command opcodes (§7.1 link control, §7.3 controller and baseband, §7.4 informational, §7.8 LE).
pub mod op {
    use super::opcode;
    pub const INQUIRY: u16 = opcode(0x01, 0x0001);
    pub const INQUIRY_CANCEL: u16 = opcode(0x01, 0x0002);
    pub const DISCONNECT: u16 = opcode(0x01, 0x0006);
    pub const CREATE_CONNECTION: u16 = opcode(0x01, 0x0005);
    pub const ACCEPT_CONNECTION_REQUEST: u16 = opcode(0x01, 0x0009);
    pub const REJECT_CONNECTION_REQUEST: u16 = opcode(0x01, 0x000A);
    pub const AUTHENTICATION_REQUESTED: u16 = opcode(0x01, 0x0011);
    pub const LINK_KEY_REQUEST_REPLY: u16 = opcode(0x01, 0x000B);
    pub const LINK_KEY_REQUEST_NEGATIVE_REPLY: u16 = opcode(0x01, 0x000C);
    pub const USER_CONFIRMATION_REQUEST_REPLY: u16 = opcode(0x01, 0x002C);
    pub const USER_CONFIRMATION_REQUEST_NEGATIVE_REPLY: u16 = opcode(0x01, 0x002D);
    pub const WRITE_SCAN_ENABLE: u16 = opcode(0x03, 0x001A);
    pub const WRITE_SIMPLE_PAIRING_MODE: u16 = opcode(0x03, 0x0056);
    pub const IO_CAPABILITY_REQUEST_REPLY: u16 = opcode(0x01, 0x002B);
    pub const IO_CAPABILITY_REQUEST_NEGATIVE_REPLY: u16 = opcode(0x01, 0x0034);
    pub const USER_PASSKEY_REQUEST_REPLY: u16 = opcode(0x01, 0x002E);
    pub const USER_PASSKEY_REQUEST_NEGATIVE_REPLY: u16 = opcode(0x01, 0x002F);
    pub const REMOTE_NAME_REQUEST: u16 = opcode(0x01, 0x0019);
    pub const REMOTE_NAME_REQUEST_CANCEL: u16 = opcode(0x01, 0x001A);
    pub const WRITE_INQUIRY_MODE: u16 = opcode(0x03, 0x0045);
    pub const SET_EVENT_MASK: u16 = opcode(0x03, 0x0001);
    pub const RESET: u16 = opcode(0x03, 0x0003);
    pub const READ_LOCAL_VERSION_INFORMATION: u16 = opcode(0x04, 0x0001);
    pub const READ_LOCAL_SUPPORTED_FEATURES: u16 = opcode(0x04, 0x0003);
    pub const READ_BUFFER_SIZE: u16 = opcode(0x04, 0x0005);
    pub const READ_BD_ADDR: u16 = opcode(0x04, 0x0009);
    pub const LE_SET_EVENT_MASK: u16 = opcode(0x08, 0x0001);
    pub const LE_READ_BUFFER_SIZE: u16 = opcode(0x08, 0x0002);
    pub const LE_SET_RANDOM_ADDRESS: u16 = opcode(0x08, 0x0005);
    pub const LE_SET_SCAN_PARAMETERS: u16 = opcode(0x08, 0x000B);
    pub const LE_SET_SCAN_ENABLE: u16 = opcode(0x08, 0x000C);
    pub const LE_CREATE_CONNECTION: u16 = opcode(0x08, 0x000D);
    pub const LE_CREATE_CONNECTION_CANCEL: u16 = opcode(0x08, 0x000E);
    pub const LE_ENABLE_ENCRYPTION: u16 = opcode(0x08, 0x0019);
    pub const LE_CLEAR_FILTER_ACCEPT_LIST: u16 = opcode(0x08, 0x0010);
    pub const LE_ADD_DEVICE_TO_FILTER_ACCEPT_LIST: u16 = opcode(0x08, 0x0011);
    pub const LE_ADD_DEVICE_TO_RESOLVING_LIST: u16 = opcode(0x08, 0x0027);
    pub const LE_CLEAR_RESOLVING_LIST: u16 = opcode(0x08, 0x0029);
    pub const LE_SET_ADDRESS_RESOLUTION_ENABLE: u16 = opcode(0x08, 0x002D);
}

/// Event codes (§7.7).
pub mod event_code {
    pub const INQUIRY_COMPLETE: u8 = 0x01;
    pub const INQUIRY_RESULT: u8 = 0x02;
    pub const CONNECTION_COMPLETE: u8 = 0x03;
    pub const CONNECTION_REQUEST: u8 = 0x04;
    pub const DISCONNECTION_COMPLETE: u8 = 0x05;
    pub const AUTHENTICATION_COMPLETE: u8 = 0x06;
    pub const REMOTE_NAME_REQUEST_COMPLETE: u8 = 0x07;
    pub const LINK_KEY_REQUEST: u8 = 0x17;
    pub const LINK_KEY_NOTIFICATION: u8 = 0x18;
    pub const IO_CAPABILITY_REQUEST: u8 = 0x31;
    pub const USER_CONFIRMATION_REQUEST: u8 = 0x33;
    pub const USER_PASSKEY_REQUEST: u8 = 0x34;
    pub const USER_PASSKEY_NOTIFICATION: u8 = 0x3B;
    pub const SIMPLE_PAIRING_COMPLETE: u8 = 0x36;
    pub const ENCRYPTION_CHANGE: u8 = 0x08;
    pub const ENCRYPTION_KEY_REFRESH_COMPLETE: u8 = 0x30;
    pub const INQUIRY_RESULT_WITH_RSSI: u8 = 0x22;
    pub const EXTENDED_INQUIRY_RESULT: u8 = 0x2F;
    pub const COMMAND_COMPLETE: u8 = 0x0E;
    pub const COMMAND_STATUS: u8 = 0x0F;
    pub const HARDWARE_ERROR: u8 = 0x10;
    pub const NUMBER_OF_COMPLETED_PACKETS: u8 = 0x13;
    pub const LE_META: u8 = 0x3E;
    /// Reserved for vendor-specific events (§5.4.4).
    pub const VENDOR: u8 = 0xFF;
}

/// LE Meta sub-event codes (§7.7.65).
pub mod le_subevent {
    pub const CONNECTION_COMPLETE: u8 = 0x01;
    pub const ADVERTISING_REPORT: u8 = 0x02;
}

/// Error codes used by this crate (Vol 1 Part F §1.3).
pub mod status {
    pub const SUCCESS: u8 = 0x00;
    pub const UNKNOWN_COMMAND: u8 = 0x01;
    pub const UNKNOWN_CONNECTION_IDENTIFIER: u8 = 0x02;
    pub const CONNECTION_TIMEOUT: u8 = 0x08;
    pub const COMMAND_DISALLOWED: u8 = 0x0C;
    pub const REMOTE_USER_TERMINATED: u8 = 0x13;
    pub const LOCAL_HOST_TERMINATED: u8 = 0x16;
    pub const CONNECTION_FAILED_TO_BE_ESTABLISHED: u8 = 0x3E;
}

/// Set_Event_Mask bits (§7.3.1): Disconnection Complete (bit 4), Hardware Error (bit 15) and LE
/// Meta (bit 61). Command Complete, Command Status and Number Of Completed Packets are not maskable.
pub const EVENT_MASK: u64 = (1 << 4) | (1 << 15) | (1 << 61);
/// [`EVENT_MASK`] plus what device discovery needs: Inquiry Complete (bit 0), Inquiry Result (bit 1),
/// Inquiry Result with RSSI (bit 33) and Extended Inquiry Result (bit 46).
pub const DISCOVERY_EVENT_MASK: u64 = EVENT_MASK | (1 << 0) | (1 << 1) | (1 << 33) | (1 << 46);
/// [`DISCOVERY_EVENT_MASK`] plus what link encryption needs: Encryption Change (bit 7) and
/// Encryption Key Refresh Complete (bit 47).
pub const SECURITY_EVENT_MASK: u64 = DISCOVERY_EVENT_MASK | (1 << 7) | (1 << 47);
/// The general inquiry access code (Assigned Numbers, baseband), least significant byte first.
pub const GIAC: [u8; 3] = [0x33, 0x8B, 0x9E];
/// LE_Set_Event_Mask bits (§7.8.1): LE Connection Complete (bit 0) and LE Advertising Report (bit 1).
pub const LE_EVENT_MASK: u64 = (1 << 0) | (1 << 1);

/// Highest connection handle (§5.4.2: range 0x0000 to 0x0EFF).
pub const MAX_HANDLE: u16 = 0x0EFF;

/// LE_Set_Scan_Parameters (§7.8.10). The scan type is always passive (0x00) and the filter policy
/// always "accept all" (0x00): this host never sends scan requests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScanParameters {
    /// LE_Scan_Interval in 0.625 ms units, 0x0004 to 0x4000.
    pub interval: u16,
    /// LE_Scan_Window in 0.625 ms units, 0x0004 to 0x4000, at most `interval`.
    pub window: u16,
    pub own_address: AddressKind,
}

/// The parameters of LE_Create_Connection other than the peer (§7.8.12).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConnectionParameters {
    /// LE_Scan_Interval and LE_Scan_Window, 0.625 ms units, 0x0004 to 0x4000.
    pub scan_interval: u16,
    pub scan_window: u16,
    /// Connection_Interval_Min and _Max, 1.25 ms units, 0x0006 to 0x0C80.
    pub interval_min: u16,
    pub interval_max: u16,
    /// Max_Latency in connection events, 0x0000 to 0x01F3.
    pub max_latency: u16,
    /// Supervision_Timeout in 10 ms units, 0x000A to 0x0C80; must exceed
    /// (1 + Max_Latency) x Connection_Interval_Max x 2.
    pub supervision_timeout: u16,
    /// Min_CE_Length and Max_CE_Length, 0.625 ms units.
    pub min_ce_length: u16,
    pub max_ce_length: u16,
}

impl Default for ConnectionParameters {
    /// Scan 60 ms of every 60 ms; 30-50 ms connection interval, no latency, 2 s supervision.
    fn default() -> Self {
        ConnectionParameters {
            scan_interval: 0x0060,
            scan_window: 0x0060,
            interval_min: 0x0018,
            interval_max: 0x0028,
            max_latency: 0,
            supervision_timeout: 0x00C8,
            min_ce_length: 0,
            max_ce_length: 0,
        }
    }
}

/// The commands this host sends. Own address type for LE_Create_Connection is always random
/// (0x01) and the initiator filter policy always "use the peer address" (0x00).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    /// §7.3.2
    Reset,
    /// §7.3.1
    SetEventMask(u64),
    /// §7.4.1
    ReadLocalVersionInformation,
    /// §7.4.5
    ReadBufferSize,
    /// §7.4.6
    ReadBdAddr,
    /// §7.4.3: the LMP feature mask, page 0.
    ReadLocalSupportedFeatures,
    /// §7.1.19: answered by Command Status, then Remote Name Request Complete. `clock_offset` is
    /// the inquiry result's (bits 14..0); it is sent marked valid.
    RemoteNameRequest { peer: Address, page_scan_repetition: u8, clock_offset: u16 },
    /// §7.1.20 (Bluetooth 1.2 and later).
    RemoteNameRequestCancel { peer: Address },
    /// §7.8.1
    LeSetEventMask(u64),
    /// §7.8.2
    LeReadBufferSize,
    /// §7.8.4
    LeSetRandomAddress(Address),
    /// §7.8.10
    LeSetScanParameters(ScanParameters),
    /// §7.8.10 with LE_Scan_Type active (0x01): scan requests are sent, so scan responses (which
    /// often carry the name) arrive. Used by device discovery only.
    LeSetActiveScanParameters(ScanParameters),
    /// §7.1.1: general inquiry for `length` x 1.28 s (1 to 0x30), any number of responses.
    Inquiry { length: u8 },
    /// §7.1.2
    InquiryCancel,
    /// §7.3.50: 0 standard, 1 with RSSI, 2 with RSSI or extended.
    WriteInquiryMode(u8),
    /// §7.8.11. Filter_Duplicates is always 0x00 (off): the scan counts every report.
    LeSetScanEnable(bool),
    /// §7.8.12: to `peer`, or with `accept_list` to whichever device on the Filter Accept List
    /// advertises first (Initiator_Filter_Policy 0x01; `peer` is then not sent). `own` is the address
    /// this host connects with.
    LeCreateConnection { peer: Peer, params: ConnectionParameters, accept_list: bool, own: AddressKind },
    /// §7.8.15
    LeClearFilterAcceptList,
    /// §7.8.16
    LeAddDeviceToFilterAcceptList(Peer),
    /// §7.8.38: the peer's identity address and its IRK; no local IRK (this host does not resolve as
    /// a peripheral).
    LeAddDeviceToResolvingList { peer: Peer, irk: [u8; 16] },
    /// §7.8.40
    LeClearResolvingList,
    /// §7.8.44
    LeSetAddressResolutionEnable(bool),
    /// §7.8.13
    LeCreateConnectionCancel,
    /// §7.1.6
    Disconnect { handle: u16, reason: u8 },
    /// §7.8.24: encrypt the link as central with this key (the short term key while pairing, a
    /// bond's long term key after).
    LeEnableEncryption { handle: u16, rand: [u8; 8], ediv: u16, ltk: [u8; 16] },
    /// §7.1.5: page a BR/EDR device.
    CreateConnection {
        peer: Address,
        /// Packet types the host allows on the link: ACL only, which is what an ACL link needs.
        packet_type: u16,
        /// Page_Scan_Repetition_Mode (0x00 R0, 0x01 R1, 0x02 R2).
        page_scan_repetition: u8,
        /// Clock_Offset as an inquiry result gave it, or 0.
        clock_offset: u16,
        /// Whether the peer may become master.
        role_switch: bool,
    },
    /// §7.1.8: accept a peer's connection request. `role` 0x00 makes this side the master.
    AcceptConnectionRequest { peer: Address, role: u8 },
    /// §7.1.9: refuse a peer's connection request with a reason from §7.1.9's list.
    RejectConnectionRequest { peer: Address, reason: u8 },
    /// §7.1.11: prove the link's link key, which ends in Authentication_Complete.
    AuthenticationRequested { handle: u16 },
    /// §7.1.12: the link key for this peer, before the controller answers a Link_Key_Request.
    LinkKeyRequestReply { peer: Address, key: [u8; 16] },
    /// §7.1.13: no link key for this peer. Pairing is not implemented here, so this ends the link.
    LinkKeyRequestNegativeReply { peer: Address },
    /// §7.1.24: the user confirmed the numeric comparison this peer is showing.
    UserConfirmationRequestReply { peer: Address },
    /// §7.1.25: the user did not confirm it.
    UserConfirmationRequestNegativeReply { peer: Address },
    /// §7.3.18: whether this side answers pages (bit 1) and inquiries (bit 0).
    WriteScanEnable { page: bool, inquiry: bool },
    /// §7.3.58: secure simple pairing on or off, for links made from now on.
    WriteSimplePairingMode(bool),
    /// §7.1.29: this side's I/O capability, out-of-band data and authentication requirement, in
    /// answer to a peer's I/O capability request.
    IoCapabilityRequestReply { peer: Address, capability: u8, oob_data: u8, authentication: u8 },
    /// §7.1.30: no I/O capability for this peer: pairing does not go ahead.
    IoCapabilityRequestNegativeReply { peer: Address, reason: u8 },
    /// §7.1.23: the passkey a peer's request asked this side to enter.
    UserPasskeyRequestReply { peer: Address, passkey: u32 },
    /// §7.1.24: no passkey: a peer that needs one is not supported here.
    UserPasskeyRequestNegativeReply { peer: Address },
}

/// I/O capabilities (Assigned Numbers, "I/O Capability"): a device with no display and no keyboard,
/// which is what a phone is for a headset's pairing.
pub const IO_CAPABILITY_NO_INPUT_NO_OUTPUT: u8 = 0x03;
/// No out-of-band data (§7.1.29 OOB_Data_Present).
pub const OOB_DATA_NONE: u8 = 0x00;
/// Authentication requirements (§7.1.29): dedicated bonding, man-in-the-middle protection not
/// required. What a headset's Just Works pairing uses.
pub const AUTHENTICATION_DEDICATED_BONDING: u8 = 0x02;
/// General bonding without MITM protection (Vol 4 Part E §7.1.29): keeps the ACL link open for
/// profile connections (SDP/RFCOMM/HFP) after SSP completes.
pub const AUTHENTICATION_GENERAL_BONDING: u8 = 0x04;

/// The ACL packet type, the only one a classic link needs.
pub const PACKET_TYPE_ACL: u16 = 0x0C1E;
/// Link key length (§7.1.12).
pub const LINK_KEY_LEN: usize = 16;

fn scan_range(v: u16) -> bool {
    (0x0004..=0x4000).contains(&v)
}

impl Command {
    pub fn opcode(&self) -> u16 {
        match self {
            Command::Reset => op::RESET,
            Command::SetEventMask(_) => op::SET_EVENT_MASK,
            Command::ReadLocalVersionInformation => op::READ_LOCAL_VERSION_INFORMATION,
            Command::ReadBufferSize => op::READ_BUFFER_SIZE,
            Command::ReadBdAddr => op::READ_BD_ADDR,
            Command::ReadLocalSupportedFeatures => op::READ_LOCAL_SUPPORTED_FEATURES,
            Command::RemoteNameRequest { .. } => op::REMOTE_NAME_REQUEST,
            Command::RemoteNameRequestCancel { .. } => op::REMOTE_NAME_REQUEST_CANCEL,
            Command::LeSetEventMask(_) => op::LE_SET_EVENT_MASK,
            Command::LeReadBufferSize => op::LE_READ_BUFFER_SIZE,
            Command::LeSetRandomAddress(_) => op::LE_SET_RANDOM_ADDRESS,
            Command::LeSetScanParameters(_) | Command::LeSetActiveScanParameters(_) => op::LE_SET_SCAN_PARAMETERS,
            Command::Inquiry { .. } => op::INQUIRY,
            Command::InquiryCancel => op::INQUIRY_CANCEL,
            Command::WriteInquiryMode(_) => op::WRITE_INQUIRY_MODE,
            Command::LeSetScanEnable(_) => op::LE_SET_SCAN_ENABLE,
            Command::LeCreateConnection { .. } => op::LE_CREATE_CONNECTION,
            Command::LeCreateConnectionCancel => op::LE_CREATE_CONNECTION_CANCEL,
            Command::LeClearFilterAcceptList => op::LE_CLEAR_FILTER_ACCEPT_LIST,
            Command::LeAddDeviceToFilterAcceptList(_) => op::LE_ADD_DEVICE_TO_FILTER_ACCEPT_LIST,
            Command::LeAddDeviceToResolvingList { .. } => op::LE_ADD_DEVICE_TO_RESOLVING_LIST,
            Command::LeClearResolvingList => op::LE_CLEAR_RESOLVING_LIST,
            Command::LeSetAddressResolutionEnable(_) => op::LE_SET_ADDRESS_RESOLUTION_ENABLE,
            Command::Disconnect { .. } => op::DISCONNECT,
            Command::LeEnableEncryption { .. } => op::LE_ENABLE_ENCRYPTION,
            Command::CreateConnection { .. } => op::CREATE_CONNECTION,
            Command::AcceptConnectionRequest { .. } => op::ACCEPT_CONNECTION_REQUEST,
            Command::RejectConnectionRequest { .. } => op::REJECT_CONNECTION_REQUEST,
            Command::AuthenticationRequested { .. } => op::AUTHENTICATION_REQUESTED,
            Command::LinkKeyRequestReply { .. } => op::LINK_KEY_REQUEST_REPLY,
            Command::LinkKeyRequestNegativeReply { .. } => op::LINK_KEY_REQUEST_NEGATIVE_REPLY,
            Command::UserConfirmationRequestReply { .. } => op::USER_CONFIRMATION_REQUEST_REPLY,
            Command::UserConfirmationRequestNegativeReply { .. } => op::USER_CONFIRMATION_REQUEST_NEGATIVE_REPLY,
            Command::WriteScanEnable { .. } => op::WRITE_SCAN_ENABLE,
            Command::WriteSimplePairingMode(_) => op::WRITE_SIMPLE_PAIRING_MODE,
            Command::IoCapabilityRequestReply { .. } => op::IO_CAPABILITY_REQUEST_REPLY,
            Command::IoCapabilityRequestNegativeReply { .. } => op::IO_CAPABILITY_REQUEST_NEGATIVE_REPLY,
            Command::UserPasskeyRequestReply { .. } => op::USER_PASSKEY_REQUEST_REPLY,
            Command::UserPasskeyRequestNegativeReply { .. } => op::USER_PASSKEY_REQUEST_NEGATIVE_REPLY,
        }
    }

    /// Commands answered by Command_Status rather than Command_Complete.
    pub fn answered_by_status(&self) -> bool {
        matches!(
            self,
            Command::LeCreateConnection { .. }
                | Command::Disconnect { .. }
                | Command::Inquiry { .. }
                | Command::LeEnableEncryption { .. }
                | Command::CreateConnection { .. }
                | Command::AuthenticationRequested { .. }
                | Command::RemoteNameRequest { .. }
        )
    }

    /// Checks parameter ranges against the command's section.
    pub fn validate(&self) -> Result<(), Error> {
        let ok = match *self {
            Command::LeSetScanParameters(p) | Command::LeSetActiveScanParameters(p) => {
                scan_range(p.interval) && scan_range(p.window) && p.window <= p.interval
            }
            Command::Inquiry { length } => (0x01..=0x30).contains(&length),
            Command::LeEnableEncryption { handle, .. } => handle <= MAX_HANDLE,
            Command::WriteInquiryMode(mode) => mode <= 2,
            Command::LeCreateConnection { params: p, .. } => {
                let interval = 0x0006..=0x0C80;
                scan_range(p.scan_interval)
                    && scan_range(p.scan_window)
                    && p.scan_window <= p.scan_interval
                    && interval.contains(&p.interval_min)
                    && interval.contains(&p.interval_max)
                    && p.interval_min <= p.interval_max
                    && p.max_latency <= 0x01F3
                    && (0x000A..=0x0C80).contains(&p.supervision_timeout)
                    // timeout x 10 ms > (1 + latency) x interval_max x 1.25 ms x 2
                    && (p.supervision_timeout as u32) * 4 > (1 + p.max_latency as u32) * p.interval_max as u32
                    && p.min_ce_length <= p.max_ce_length
            }
            // §7.1.6: Reason is one of the listed termination codes.
            Command::Disconnect { handle, reason } => {
                handle <= MAX_HANDLE && matches!(reason, 0x05 | 0x13 | 0x14 | 0x15 | 0x1A | 0x29 | 0x3B)
            }
            Command::CreateConnection { packet_type, page_scan_repetition, .. } => {
                packet_type & PACKET_TYPE_ACL != 0 && page_scan_repetition <= 2
            }
            Command::AcceptConnectionRequest { role, .. } => role <= 0x01,
            // §7.1.9: the reasons a host may give for refusing a connection.
            Command::RejectConnectionRequest { reason, .. } => {
                matches!(reason, 0x04 | 0x0D | 0x0E | 0x0F | 0x0B)
            }
            Command::AuthenticationRequested { handle } => handle <= MAX_HANDLE,
            Command::RemoteNameRequest { page_scan_repetition, .. } => page_scan_repetition <= 2,
            Command::LinkKeyRequestReply { .. } => true,
            Command::IoCapabilityRequestReply { capability, oob_data, authentication, .. } => {
                capability <= 0x03 && oob_data <= 0x01 && authentication <= 0x05
            }
            // §7.1.30: 0x05, pairing not allowed.
            Command::IoCapabilityRequestNegativeReply { reason, .. } => reason == 0x05,
            Command::UserPasskeyRequestReply { passkey, .. } => passkey <= 999_999,
            _ => true,
        };
        if ok { Ok(()) } else { Err(Error::InvalidParameter) }
    }

    /// The command packet (§5.4.1): opcode (little-endian), parameter length, parameters.
    pub fn encode(&self) -> Vec<u8> {
        let mut p: Vec<u8> = Vec::with_capacity(28);
        match *self {
            Command::Reset
            | Command::ReadLocalVersionInformation
            | Command::ReadBufferSize
            | Command::ReadBdAddr
            | Command::ReadLocalSupportedFeatures
            | Command::LeReadBufferSize
            | Command::InquiryCancel
            | Command::LeCreateConnectionCancel
            | Command::LeClearFilterAcceptList
            | Command::LeClearResolvingList => {}
            Command::LeAddDeviceToFilterAcceptList(peer) => {
                p.push(peer.kind as u8);
                p.extend_from_slice(&peer.address.0);
            }
            Command::LeAddDeviceToResolvingList { peer, irk } => {
                p.push(peer.kind as u8);
                p.extend_from_slice(&peer.address.0);
                p.extend_from_slice(&irk);
                p.extend_from_slice(&[0; 16]);
            }
            Command::LeSetAddressResolutionEnable(on) => p.push(on as u8),
            Command::Inquiry { length } => {
                p.extend_from_slice(&GIAC);
                p.push(length);
                p.push(0x00); // Num_Responses: unlimited
            }
            Command::WriteInquiryMode(mode) => p.push(mode),
            Command::LeSetActiveScanParameters(s) => {
                p.push(0x01); // LE_Scan_Type: active
                p.extend_from_slice(&s.interval.to_le_bytes());
                p.extend_from_slice(&s.window.to_le_bytes());
                p.push(s.own_address as u8);
                p.push(0x00); // Scanning_Filter_Policy: accept all
            }
            Command::SetEventMask(mask) | Command::LeSetEventMask(mask) => p.extend_from_slice(&mask.to_le_bytes()),
            Command::LeSetRandomAddress(a) => p.extend_from_slice(&a.0),
            Command::LeSetScanParameters(s) => {
                p.push(0x00); // LE_Scan_Type: passive
                p.extend_from_slice(&s.interval.to_le_bytes());
                p.extend_from_slice(&s.window.to_le_bytes());
                p.push(s.own_address as u8);
                p.push(0x00); // Scanning_Filter_Policy: accept all
            }
            Command::LeSetScanEnable(enable) => {
                p.push(enable as u8);
                p.push(0x00); // Filter_Duplicates: off
            }
            Command::LeCreateConnection { peer, params: c, accept_list, own } => {
                p.extend_from_slice(&c.scan_interval.to_le_bytes());
                p.extend_from_slice(&c.scan_window.to_le_bytes());
                // Initiator_Filter_Policy: the peer address, or the Filter Accept List.
                p.push(accept_list as u8);
                let peer = if accept_list { Peer { kind: AddressKind::Public, address: Address([0; 6]) } } else { peer };
                p.push(peer.kind as u8);
                p.extend_from_slice(&peer.address.0);
                p.push(own as u8); // Own_Address_Type
                for v in [
                    c.interval_min,
                    c.interval_max,
                    c.max_latency,
                    c.supervision_timeout,
                    c.min_ce_length,
                    c.max_ce_length,
                ] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
            }
            Command::Disconnect { handle, reason } => {
                p.extend_from_slice(&handle.to_le_bytes());
                p.push(reason);
            }
            Command::LeEnableEncryption { handle, rand, ediv, ltk } => {
                p.extend_from_slice(&handle.to_le_bytes());
                p.extend_from_slice(&rand);
                p.extend_from_slice(&ediv.to_le_bytes());
                p.extend_from_slice(&ltk);
            }
            Command::CreateConnection { peer, packet_type, page_scan_repetition, clock_offset, role_switch } => {
                p.extend_from_slice(&peer.0);
                p.extend_from_slice(&packet_type.to_le_bytes());
                p.push(page_scan_repetition);
                p.push(0x00); // Page_Scan_Mode: mandatory scan mode
                p.extend_from_slice(&clock_offset.to_le_bytes());
                p.push(role_switch as u8);
            }
            Command::AcceptConnectionRequest { peer, role } => {
                p.extend_from_slice(&peer.0);
                p.push(role);
            }
            Command::RejectConnectionRequest { peer, reason } => {
                p.extend_from_slice(&peer.0);
                p.push(reason);
            }
            Command::AuthenticationRequested { handle } => p.extend_from_slice(&handle.to_le_bytes()),
            Command::LinkKeyRequestReply { peer, key } => {
                p.extend_from_slice(&peer.0);
                p.extend_from_slice(&key);
            }
            Command::LinkKeyRequestNegativeReply { peer }
            | Command::UserConfirmationRequestReply { peer }
            | Command::UserConfirmationRequestNegativeReply { peer } => p.extend_from_slice(&peer.0),
            Command::WriteScanEnable { page, inquiry } => p.push(inquiry as u8 | ((page as u8) << 1)),
            Command::WriteSimplePairingMode(on) => p.push(on as u8),
            Command::IoCapabilityRequestReply { peer, capability, oob_data, authentication } => {
                p.extend_from_slice(&peer.0);
                p.push(capability);
                p.push(oob_data);
                p.push(authentication);
            }
            Command::IoCapabilityRequestNegativeReply { peer, reason } => {
                p.extend_from_slice(&peer.0);
                p.push(reason);
            }
            Command::UserPasskeyRequestReply { peer, passkey } => {
                p.extend_from_slice(&peer.0);
                p.extend_from_slice(&passkey.to_le_bytes());
            }
            Command::UserPasskeyRequestNegativeReply { peer } => p.extend_from_slice(&peer.0),
            Command::RemoteNameRequest { peer, page_scan_repetition, clock_offset } => {
                p.extend_from_slice(&peer.0);
                p.push(page_scan_repetition);
                p.push(0x00); // Reserved (Page_Scan_Mode before 1.2)
                p.extend_from_slice(&(clock_offset | 0x8000).to_le_bytes());
            }
            Command::RemoteNameRequestCancel { peer } => p.extend_from_slice(&peer.0),
        }
        let mut out = Vec::with_capacity(3 + p.len());
        out.extend_from_slice(&self.opcode().to_le_bytes());
        out.push(p.len() as u8);
        out.extend_from_slice(&p);
        out
    }
}

/// Read_Local_Version_Information return parameters after Status (§7.4.1).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LocalVersion {
    pub hci_version: u8,
    pub hci_subversion: u16,
    pub lmp_version: u8,
    pub company_id: u16,
    pub lmp_subversion: u16,
}

impl LocalVersion {
    pub fn parse(p: &[u8]) -> Result<Self, Error> {
        if p.len() != 8 {
            return Err(Error::Malformed);
        }
        Ok(LocalVersion {
            hci_version: p[0],
            hci_subversion: le16(p, 1),
            lmp_version: p[3],
            company_id: le16(p, 4),
            lmp_subversion: le16(p, 6),
        })
    }
}

/// Read_Buffer_Size return parameters after Status (§7.4.5).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BufferSize {
    pub acl_length: u16,
    pub sco_length: u8,
    pub acl_packets: u16,
    pub sco_packets: u16,
}

impl BufferSize {
    pub fn parse(p: &[u8]) -> Result<Self, Error> {
        if p.len() != 7 {
            return Err(Error::Malformed);
        }
        Ok(BufferSize { acl_length: le16(p, 0), sco_length: p[2], acl_packets: le16(p, 3), sco_packets: le16(p, 5) })
    }
}

/// LE_Read_Buffer_Size return parameters after Status (§7.8.2). A length of 0 means the
/// controller shares the Read_Buffer_Size buffers between BR/EDR and LE.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LeBufferSize {
    pub acl_length: u16,
    pub acl_packets: u8,
}

impl LeBufferSize {
    pub fn parse(p: &[u8]) -> Result<Self, Error> {
        if p.len() != 3 {
            return Err(Error::Malformed);
        }
        Ok(LeBufferSize { acl_length: le16(p, 0), acl_packets: p[2] })
    }
}

/// Read_Local_Supported_Features return parameters after Status (§7.4.3): LMP_Features page 0.
pub fn parse_features(p: &[u8]) -> Result<[u8; 8], Error> {
    p.try_into().map_err(|_| Error::Malformed)
}

/// HCI_Version values (Assigned Numbers §2.1) the host's start-up and discovery depend on.
pub mod version {
    pub const V1_1: u8 = 1;
    /// Set_Event_Mask's later meaning, Write_Inquiry_Mode, Remote_Name_Request_Cancel.
    pub const V1_2: u8 = 2;
    /// Secure Simple Pairing, extended inquiry response.
    pub const V2_1: u8 = 4;
    /// Low Energy.
    pub const V4_0: u8 = 6;
}

/// LMP feature bits (Vol 2 Part C §3.3), as `(byte, bit)` of the page 0 mask.
pub mod feature {
    pub const ENCRYPTION: (usize, u8) = (0, 2);
    pub const RSSI_WITH_INQUIRY_RESULTS: (usize, u8) = (3, 6);
    pub const BR_EDR_NOT_SUPPORTED: (usize, u8) = (4, 5);
    pub const LE_SUPPORTED: (usize, u8) = (4, 6);
    pub const EXTENDED_INQUIRY_RESPONSE: (usize, u8) = (6, 0);
    pub const SECURE_SIMPLE_PAIRING: (usize, u8) = (6, 3);

    pub fn has(mask: &[u8; 8], (byte, bit): (usize, u8)) -> bool {
        mask[byte] & (1 << bit) != 0
    }
}

/// Remote Name Request Complete (§7.7.7): status, the peer, and its name (UTF-8, up to 248 bytes,
/// zero-terminated if shorter). `None` if the layout is wrong.
pub fn parse_remote_name(p: &[u8]) -> Option<(u8, Address, &[u8])> {
    if p.len() != 1 + 6 + 248 {
        return None;
    }
    let name = &p[7..];
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    Some((p[0], Address([p[1], p[2], p[3], p[4], p[5], p[6]]), &name[..end]))
}

/// Read_BD_ADDR return parameters after Status (§7.4.6).
pub fn parse_bd_addr(p: &[u8]) -> Result<Address, Error> {
    let a: [u8; 6] = p.try_into().map_err(|_| Error::Malformed)?;
    Ok(Address(a))
}

/// LE Connection Complete (§7.7.65.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LeConnectionComplete {
    pub status: u8,
    pub handle: u16,
    /// 0x00 central, 0x01 peripheral.
    pub role: u8,
    pub peer_address_type: u8,
    pub peer_address: Address,
    /// 1.25 ms units.
    pub interval: u16,
    pub latency: u16,
    /// 10 ms units.
    pub supervision_timeout: u16,
    pub clock_accuracy: u8,
}

/// The reports of one LE Advertising Report event (§7.7.65.2), checked on parse. Outside this
/// crate only the count is visible: the reports hold other people's addresses and data.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct AdvertisingReports<'a> {
    count: u8,
    body: &'a [u8],
}

impl fmt::Debug for AdvertisingReports<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdvertisingReports").field("count", &self.count).finish_non_exhaustive()
    }
}

/// One advertising report. Crate-private: never returned through the public API.
pub(crate) struct AdvertisingReport<'a> {
    /// 0 ADV_IND, 1 ADV_DIRECT_IND, 2 ADV_SCAN_IND, 3 ADV_NONCONN_IND, 4 SCAN_RSP.
    pub(crate) event_type: u8,
    pub(crate) data: &'a [u8],
    pub(crate) address_type: u8,
    pub(crate) address: [u8; 6],
    pub(crate) rssi: i8,
}

/// Longest legacy advertising data (§7.7.65.2: Data_Length 0 to 31).
const MAX_ADV_DATA: usize = 31;
/// Fixed bytes per report: Event_Type, Address_Type, Address, Data_Length, RSSI.
const REPORT_FIXED: usize = 10;

impl<'a> AdvertisingReports<'a> {
    /// `p` starts after the sub-event code: Num_Reports, then each report's Event_Type,
    /// Address_Type, Address, Data_Length, Data and RSSI in turn (the array layout of §5.2 with
    /// one report's parameters together, as controllers send it). The reports must fill the event
    /// exactly; a short or long event is rejected whole.
    fn parse(p: &'a [u8]) -> Result<Self, Error> {
        let (&count, body) = p.split_first().ok_or(Error::Malformed)?;
        if !(1..=0x19).contains(&count) {
            return Err(Error::Malformed);
        }
        let mut at = 0;
        for _ in 0..count {
            let len = *body.get(at + 8).ok_or(Error::Malformed)? as usize;
            if len > MAX_ADV_DATA {
                return Err(Error::Malformed);
            }
            at += REPORT_FIXED + len;
            if at > body.len() {
                return Err(Error::Malformed);
            }
        }
        if at != body.len() {
            return Err(Error::Malformed);
        }
        Ok(AdvertisingReports { count, body })
    }

    pub fn count(&self) -> usize {
        self.count as usize
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = AdvertisingReport<'a>> + 'a {
        let body = self.body;
        let mut at = 0;
        (0..self.count).map(move |_| {
            let len = body[at + 8] as usize;
            let r = AdvertisingReport {
                event_type: body[at],
                data: &body[at + 9..at + 9 + len],
                address_type: body[at + 1],
                address: body[at + 2..at + 8].try_into().unwrap_or([0; 6]),
                rssi: body[at + 9 + len] as i8,
            };
            at += REPORT_FIXED + len;
            r
        })
    }
}

/// The handle and packet count pairs of Number_Of_Completed_Packets (§7.7.19).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompletedPackets<'a> {
    body: &'a [u8],
}

impl<'a> CompletedPackets<'a> {
    /// `p` is Num_Handles then, per handle, Connection_Handle and Num_Completed_Packets (§5.2
    /// array layout, one handle's parameters together).
    fn parse(p: &'a [u8]) -> Result<Self, Error> {
        let (&n, body) = p.split_first().ok_or(Error::Malformed)?;
        if body.len() != 4 * n as usize {
            return Err(Error::Malformed);
        }
        Ok(CompletedPackets { body })
    }

    /// `(handle, completed packets)` pairs; the handle's flag bits are masked off.
    pub fn iter(&self) -> impl Iterator<Item = (u16, u16)> + 'a {
        self.body.as_chunks::<4>().0.iter().map(|c| (le16(c, 0) & 0x0FFF, le16(c, 2)))
    }
}

/// The events this host understands (§7.7). Others parse as [`Event::Other`] or [`Event::LeMeta`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event<'a> {
    /// §7.7.14. `params` are the return parameters, Status first for every command used here.
    CommandComplete {
        num_packets: u8,
        opcode: u16,
        params: &'a [u8],
    },
    /// §7.7.15
    CommandStatus {
        status: u8,
        num_packets: u8,
        opcode: u16,
    },
    /// §7.7.3: a BR/EDR connection was made (Link_Type 0x01) or failed.
    ConnectionComplete {
        status: u8,
        handle: u16,
        peer: Address,
        link_type: u8,
    },
    /// §7.7.4: a peer asks to connect; the address is not ours to print.
    ConnectionRequest {
        peer: Address,
        link_type: u8,
    },
    /// §7.7.5
    DisconnectionComplete {
        status: u8,
        handle: u16,
        reason: u8,
    },
    /// §7.7.6: the link's key was proved, or not.
    AuthenticationComplete {
        status: u8,
        handle: u16,
    },
    /// §7.7.23: the controller asks for this peer's link key.
    LinkKeyRequest {
        peer: Address,
    },
    /// §7.7.24: a new link key was made (pairing) with its type.
    LinkKeyNotification {
        peer: Address,
        key: [u8; 16],
        key_type: u8,
    },
    /// §7.7.46: the peer asks this side's I/O capability.
    IoCapabilityRequest {
        peer: Address,
    },
    /// §7.7.49: the peer asks for a passkey this side would have to type.
    UserPasskeyRequest {
        peer: Address,
    },
    /// §7.7.48: a numeric comparison to show the user.
    UserConfirmationRequest {
        peer: Address,
        passkey: u32,
    },
    /// §7.7.51.
    SimplePairingComplete {
        status: u8,
        peer: Address,
    },
    /// §7.7.16
    HardwareError {
        code: u8,
    },
    /// §7.7.19
    NumberOfCompletedPackets(CompletedPackets<'a>),
    /// §7.7.65.1
    LeConnectionComplete(LeConnectionComplete),
    /// §7.7.65.2
    LeAdvertisingReport(AdvertisingReports<'a>),
    /// Another LE Meta sub-event.
    LeMeta {
        subevent: u8,
        params: &'a [u8],
    },
    /// Vendor-specific event 0xFF, parameters passed through.
    Vendor(&'a [u8]),
    Other {
        code: u8,
        params: &'a [u8],
    },
}

impl<'a> Event<'a> {
    /// Parses an event packet (§5.4.4): Event_Code, Parameter_Total_Length, parameters. The length
    /// must match the packet exactly, and each known event its section's layout.
    pub fn parse(packet: &'a [u8]) -> Result<Self, Error> {
        if packet.len() < 2 || packet[1] as usize != packet.len() - 2 {
            return Err(Error::Malformed);
        }
        let code = packet[0];
        let p = &packet[2..];
        let need = |n: usize| if p.len() == n { Ok(()) } else { Err(Error::Malformed) };
        Ok(match code {
            event_code::COMMAND_COMPLETE => {
                if p.len() < 3 {
                    return Err(Error::Malformed);
                }
                Event::CommandComplete { num_packets: p[0], opcode: le16(p, 1), params: &p[3..] }
            }
            event_code::COMMAND_STATUS => {
                need(4)?;
                Event::CommandStatus { status: p[0], num_packets: p[1], opcode: le16(p, 2) }
            }
            event_code::CONNECTION_COMPLETE => {
                need(11)?;
                Event::ConnectionComplete {
                    status: p[0],
                    handle: le16(p, 1) & 0x0FFF,
                    peer: Address([p[3], p[4], p[5], p[6], p[7], p[8]]),
                    link_type: p[9],
                }
            }
            event_code::CONNECTION_REQUEST => {
                need(10)?;
                Event::ConnectionRequest { peer: Address([p[0], p[1], p[2], p[3], p[4], p[5]]), link_type: p[9] }
            }
            event_code::DISCONNECTION_COMPLETE => {
                need(4)?;
                Event::DisconnectionComplete { status: p[0], handle: le16(p, 1) & 0x0FFF, reason: p[3] }
            }
            event_code::AUTHENTICATION_COMPLETE => {
                need(3)?;
                Event::AuthenticationComplete { status: p[0], handle: le16(p, 1) & 0x0FFF }
            }
            event_code::LINK_KEY_REQUEST => {
                need(6)?;
                Event::LinkKeyRequest { peer: Address([p[0], p[1], p[2], p[3], p[4], p[5]]) }
            }
            event_code::LINK_KEY_NOTIFICATION => {
                need(23)?;
                Event::LinkKeyNotification {
                    peer: Address([p[0], p[1], p[2], p[3], p[4], p[5]]),
                    key: p[6..22].try_into().map_err(|_| Error::Malformed)?,
                    key_type: p[22],
                }
            }
            event_code::IO_CAPABILITY_REQUEST => {
                need(6)?;
                Event::IoCapabilityRequest { peer: Address([p[0], p[1], p[2], p[3], p[4], p[5]]) }
            }
            event_code::USER_PASSKEY_REQUEST => {
                need(6)?;
                Event::UserPasskeyRequest { peer: Address([p[0], p[1], p[2], p[3], p[4], p[5]]) }
            }
            event_code::USER_CONFIRMATION_REQUEST => {
                need(10)?;
                Event::UserConfirmationRequest {
                    peer: Address([p[0], p[1], p[2], p[3], p[4], p[5]]),
                    passkey: u32::from_le_bytes([p[6], p[7], p[8], p[9]]),
                }
            }
            event_code::SIMPLE_PAIRING_COMPLETE => {
                need(7)?;
                Event::SimplePairingComplete { status: p[0], peer: Address([p[1], p[2], p[3], p[4], p[5], p[6]]) }
            }
            event_code::HARDWARE_ERROR => {
                need(1)?;
                Event::HardwareError { code: p[0] }
            }
            event_code::NUMBER_OF_COMPLETED_PACKETS => Event::NumberOfCompletedPackets(CompletedPackets::parse(p)?),
            event_code::LE_META => {
                let (&sub, q) = p.split_first().ok_or(Error::Malformed)?;
                match sub {
                    le_subevent::CONNECTION_COMPLETE => {
                        if q.len() != 18 {
                            return Err(Error::Malformed);
                        }
                        Event::LeConnectionComplete(LeConnectionComplete {
                            status: q[0],
                            handle: le16(q, 1) & 0x0FFF,
                            role: q[3],
                            peer_address_type: q[4],
                            peer_address: Address([q[5], q[6], q[7], q[8], q[9], q[10]]),
                            interval: le16(q, 11),
                            latency: le16(q, 13),
                            supervision_timeout: le16(q, 15),
                            clock_accuracy: q[17],
                        })
                    }
                    le_subevent::ADVERTISING_REPORT => Event::LeAdvertisingReport(AdvertisingReports::parse(q)?),
                    _ => Event::LeMeta { subevent: sub, params: q },
                }
            }
            event_code::VENDOR => Event::Vendor(p),
            _ => Event::Other { code, params: p },
        })
    }
}

/// Packet_Boundary_Flag (§5.4.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Boundary {
    /// 0b00: first fragment of a non-automatically-flushable PDU; what a host sends on LE.
    FirstNonFlushable = 0b00,
    /// 0b01: continuing fragment.
    Continuing = 0b01,
    /// 0b10: first fragment of an automatically flushable PDU; what an LE controller sends.
    FirstFlushable = 0b10,
}

/// ACL data packet header (§5.4.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AclHeader {
    pub handle: u16,
    pub boundary: Boundary,
    pub length: u16,
}

/// Splits an ACL data packet into header and data. Broadcast_Flag must be 0b00 (point to point);
/// boundary 0b11 (complete flushable PDU, not used on LE) and length mismatches are rejected.
pub fn parse_acl(packet: &[u8]) -> Result<(AclHeader, &[u8]), Error> {
    if packet.len() < 4 {
        return Err(Error::Malformed);
    }
    let word = le16(packet, 0);
    let length = le16(packet, 2);
    let data = &packet[4..];
    if data.len() != length as usize || word >> 14 != 0 {
        return Err(Error::Malformed);
    }
    let boundary = match (word >> 12) & 0b11 {
        0b00 => Boundary::FirstNonFlushable,
        0b01 => Boundary::Continuing,
        0b10 => Boundary::FirstFlushable,
        _ => return Err(Error::Malformed),
    };
    Ok((AclHeader { handle: word & 0x0FFF, boundary, length }, data))
}

/// One ACL data packet (§5.4.2) with Broadcast_Flag 0b00.
pub fn encode_acl(handle: u16, boundary: Boundary, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + data.len());
    out.extend_from_slice(&((handle & 0x0FFF) | ((boundary as u16) << 12)).to_le_bytes());
    out.extend_from_slice(&(data.len() as u16).to_le_bytes());
    out.extend_from_slice(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn adv(n: u8, reports: &[(&[u8; 6], &[u8], i8)]) -> Vec<u8> {
        let mut p = vec![0x02, n];
        for (a, d, rssi) in reports {
            p.extend_from_slice(&[0x00, 0x01]);
            p.extend_from_slice(*a);
            p.push(d.len() as u8);
            p.extend_from_slice(d);
            p.push(*rssi as u8);
        }
        let mut e = vec![0x3E, p.len() as u8];
        e.extend_from_slice(&p);
        e
    }

    // §7.7.65.2: two reports, the second without data, fill the event exactly.
    #[test]
    fn advertising_reports_walk() {
        let e = adv(2, &[(&[1, 2, 3, 4, 5, 6], &[0x02, 0x01, 0x06], -40), (&[7; 6], &[], -90)]);
        let Ok(Event::LeAdvertisingReport(r)) = Event::parse(&e) else { panic!() };
        assert_eq!(r.count(), 2);
        let v: Vec<_> = r.iter().map(|x| (x.address_type, x.address, x.rssi)).collect();
        assert_eq!(v, vec![(1, [1, 2, 3, 4, 5, 6], -40), (1, [7; 6], -90)]);
    }

    // §7.7.65.2: Num_Reports 0x01-0x19, Data_Length 0-31, and no bytes left over or missing.
    #[test]
    fn advertising_reports_rejected() {
        let mut short = adv(2, &[(&[1; 6], &[1, 2], -40), (&[2; 6], &[], -50)]);
        short.pop();
        short[1] -= 1;
        assert_eq!(Event::parse(&short), Err(Error::Malformed));
        let mut long = adv(1, &[(&[1; 6], &[1, 2], -40)]);
        long.push(0);
        long[1] += 1;
        assert_eq!(Event::parse(&long), Err(Error::Malformed));
        assert_eq!(Event::parse(&adv(0, &[])), Err(Error::Malformed));
        assert_eq!(Event::parse(&adv(1, &[(&[1; 6], &[0; 32], -40)])), Err(Error::Malformed));
        assert_eq!(Event::parse(&[0x3E, 3, 0x02, 0x1A, 0x00]), Err(Error::Malformed));
    }

    // §5.4.4: Parameter_Total_Length must match the bytes present.
    #[test]
    fn event_length_checked() {
        assert_eq!(Event::parse(&[0x10, 0x01]), Err(Error::Malformed));
        assert_eq!(Event::parse(&[0x10, 0x01, 0x05, 0x00]), Err(Error::Malformed));
        assert_eq!(Event::parse(&[0x10, 0x01, 0x05]), Ok(Event::HardwareError { code: 5 }));
        assert_eq!(Event::parse(&[0x0F, 0x03, 0x00, 0x01, 0x0D]), Err(Error::Malformed));
    }

    // Report contents never appear in Debug output.
    #[test]
    fn advertising_debug_shows_count_only() {
        let e = adv(1, &[(&[0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6], b"name", -40)]);
        let s = alloc::format!("{:?}", Event::parse(&e).unwrap());
        assert!(s.contains("count: 1"), "{s}");
        assert!(!s.contains("161") && !s.contains("110, 97"), "{s}");
    }
}
