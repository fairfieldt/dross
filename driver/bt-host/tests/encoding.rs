//! Byte-level checks of every command, event and PDU layout against the Bluetooth Core
//! Specification 5.x. "E" is Vol 4 Part E (HCI), "A" Vol 3 Part A (L2CAP), "F" Vol 3 Part F (ATT).

use bt_host::Error;
use bt_host::addr::{Address, AddressKind, Peer};
use bt_host::att::{self, AttributeData, ErrorResponse, Uuid};
use bt_host::hci::{
    self, AclHeader, Boundary, BufferSize, Command, ConnectionParameters, Event, LeBufferSize, LeConnectionComplete,
    LocalVersion, ScanParameters, op,
};

// E §5.4.1: opcode is OGF in bits 15:10 and OCF in bits 9:0.
#[test]
fn opcodes_from_ogf_and_ocf() {
    assert_eq!(op::DISCONNECT, 0x0406);
    assert_eq!(op::SET_EVENT_MASK, 0x0C01);
    assert_eq!(op::RESET, 0x0C03);
    assert_eq!(op::READ_LOCAL_VERSION_INFORMATION, 0x1001);
    assert_eq!(op::READ_BUFFER_SIZE, 0x1005);
    assert_eq!(op::READ_BD_ADDR, 0x1009);
    assert_eq!(op::LE_SET_EVENT_MASK, 0x2001);
    assert_eq!(op::LE_READ_BUFFER_SIZE, 0x2002);
    assert_eq!(op::LE_SET_RANDOM_ADDRESS, 0x2005);
    assert_eq!(op::LE_SET_SCAN_PARAMETERS, 0x200B);
    assert_eq!(op::LE_SET_SCAN_ENABLE, 0x200C);
    assert_eq!(op::LE_CREATE_CONNECTION, 0x200D);
    assert_eq!(op::LE_CREATE_CONNECTION_CANCEL, 0x200E);
}

// E §7.3.2 HCI_Reset: no parameters. §5.4.1: opcode little-endian, then parameter length.
#[test]
fn reset() {
    assert_eq!(Command::Reset.encode(), [0x03, 0x0C, 0x00]);
}

// E §7.3.1 HCI_Set_Event_Mask: Event_Mask, 8 octets. Bits 4 (Disconnection Complete), 15
// (Hardware Error), 61 (LE Meta).
#[test]
fn set_event_mask() {
    assert_eq!(
        Command::SetEventMask(hci::EVENT_MASK).encode(),
        [0x01, 0x0C, 0x08, 0x10, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20]
    );
}

// E §7.4.1, §7.4.5, §7.4.6: informational commands without parameters.
#[test]
fn informational_commands() {
    assert_eq!(Command::ReadLocalVersionInformation.encode(), [0x01, 0x10, 0x00]);
    assert_eq!(Command::ReadBufferSize.encode(), [0x05, 0x10, 0x00]);
    assert_eq!(Command::ReadBdAddr.encode(), [0x09, 0x10, 0x00]);
}

// E §7.8.1 HCI_LE_Set_Event_Mask: LE_Event_Mask, 8 octets. Bit 0 Connection Complete, bit 1
// Advertising Report.
#[test]
fn le_set_event_mask() {
    assert_eq!(
        Command::LeSetEventMask(hci::LE_EVENT_MASK).encode(),
        [0x01, 0x20, 0x08, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
}

// E §7.8.2 HCI_LE_Read_Buffer_Size [v1]: no parameters.
#[test]
fn le_read_buffer_size() {
    assert_eq!(Command::LeReadBufferSize.encode(), [0x02, 0x20, 0x00]);
}

// E §7.8.4 HCI_LE_Set_Random_Address: Random_Address, 6 octets, least significant first.
#[test]
fn le_set_random_address() {
    let a = Address::from_be_bytes([0xC1, 0x22, 0x33, 0x44, 0x55, 0x66]);
    assert_eq!(Command::LeSetRandomAddress(a).encode(), [0x05, 0x20, 0x06, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1]);
}

// E §7.8.10 HCI_LE_Set_Scan_Parameters: LE_Scan_Type (0x00 passive), LE_Scan_Interval,
// LE_Scan_Window, Own_Address_Type, Scanning_Filter_Policy (0x00 accept all).
#[test]
fn le_set_scan_parameters() {
    let p = ScanParameters { interval: 0x0060, window: 0x0030, own_address: AddressKind::Public };
    assert_eq!(Command::LeSetScanParameters(p).encode(), [0x0B, 0x20, 0x07, 0x00, 0x60, 0x00, 0x30, 0x00, 0x00, 0x00]);
    let r = ScanParameters { interval: 0x4000, window: 0x0004, own_address: AddressKind::Random };
    assert_eq!(Command::LeSetScanParameters(r).encode(), [0x0B, 0x20, 0x07, 0x00, 0x00, 0x40, 0x04, 0x00, 0x01, 0x00]);
}

// E §7.8.10: interval and window 0x0004-0x4000, window not above interval.
#[test]
fn le_set_scan_parameters_ranges() {
    let bad = |interval, window| {
        Command::LeSetScanParameters(ScanParameters { interval, window, own_address: AddressKind::Public }).validate()
    };
    assert_eq!(bad(0x0010, 0x0010), Ok(()));
    assert_eq!(bad(0x0003, 0x0003), Err(Error::InvalidParameter));
    assert_eq!(bad(0x4001, 0x0010), Err(Error::InvalidParameter));
    assert_eq!(bad(0x0010, 0x0011), Err(Error::InvalidParameter));
}

// E §7.8.11 HCI_LE_Set_Scan_Enable: LE_Scan_Enable, Filter_Duplicates (always 0x00).
#[test]
fn le_set_scan_enable() {
    assert_eq!(Command::LeSetScanEnable(true).encode(), [0x0C, 0x20, 0x02, 0x01, 0x00]);
    assert_eq!(Command::LeSetScanEnable(false).encode(), [0x0C, 0x20, 0x02, 0x00, 0x00]);
}

fn peer() -> Peer {
    Peer { kind: AddressKind::Random, address: Address::from_be_bytes([0xC1, 0x22, 0x33, 0x44, 0x55, 0x66]) }
}

// E §7.8.12 HCI_LE_Create_Connection, 25 octets: LE_Scan_Interval, LE_Scan_Window,
// Initiator_Filter_Policy (0x00), Peer_Address_Type, Peer_Address, Own_Address_Type (0x01
// random), Connection_Interval_Min, _Max, Max_Latency, Supervision_Timeout, Min_CE_Length,
// Max_CE_Length.
#[test]
fn le_create_connection() {
    let params = ConnectionParameters {
        scan_interval: 0x0060,
        scan_window: 0x0030,
        interval_min: 0x0018,
        interval_max: 0x0028,
        max_latency: 0x0001,
        supervision_timeout: 0x00C8,
        min_ce_length: 0x0002,
        max_ce_length: 0x0004,
    };
    let c = Command::LeCreateConnection { peer: peer(), params, accept_list: false, own: AddressKind::Random };
    assert_eq!(c.validate(), Ok(()));
    assert_eq!(
        c.encode(),
        [
            0x0D, 0x20, 0x19, 0x60, 0x00, 0x30, 0x00, 0x00, 0x01, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1, 0x01, 0x18, 0x00,
            0x28, 0x00, 0x01, 0x00, 0xC8, 0x00, 0x02, 0x00, 0x04, 0x00,
        ]
    );
    let public = Peer { kind: AddressKind::Public, ..peer() };
    assert_eq!(Command::LeCreateConnection { peer: public, params, accept_list: false, own: AddressKind::Random }.encode()[8], 0x00);
}

// E §7.8.12 ranges: interval 0x0006-0x0C80, latency up to 0x01F3, timeout 0x000A-0x0C80 and
// above (1 + latency) x interval_max x 2, CE lengths ordered.
#[test]
fn le_create_connection_ranges() {
    let check = |f: fn(&mut ConnectionParameters)| {
        let mut p = ConnectionParameters::default();
        f(&mut p);
        Command::LeCreateConnection { peer: peer(), params: p, accept_list: false, own: AddressKind::Random }.validate()
    };
    assert_eq!(check(|_| {}), Ok(()));
    assert_eq!(check(|p| p.interval_min = 0x0005), Err(Error::InvalidParameter));
    assert_eq!(check(|p| p.interval_max = 0x0C81), Err(Error::InvalidParameter));
    assert_eq!(check(|p| p.interval_min = 0x0030), Err(Error::InvalidParameter));
    assert_eq!(check(|p| p.max_latency = 0x01F4), Err(Error::InvalidParameter));
    assert_eq!(check(|p| p.supervision_timeout = 0x0009), Err(Error::InvalidParameter));
    // 0x28 x 1.25 ms x 2 = 100 ms; a 100 ms timeout is not above it, 110 ms is.
    assert_eq!(check(|p| p.supervision_timeout = 10), Err(Error::InvalidParameter));
    assert_eq!(check(|p| p.supervision_timeout = 11), Ok(()));
    assert_eq!(check(|p| p.scan_window = 0x0061), Err(Error::InvalidParameter));
    assert_eq!(check(|p| p.min_ce_length = 1), Err(Error::InvalidParameter));
}

// E §7.8.13 HCI_LE_Create_Connection_Cancel: no parameters.
#[test]
fn le_create_connection_cancel() {
    assert_eq!(Command::LeCreateConnectionCancel.encode(), [0x0E, 0x20, 0x00]);
}

// E §7.1.6 HCI_Disconnect: Connection_Handle (2), Reason (1) from a fixed list.
#[test]
fn disconnect() {
    let c = Command::Disconnect { handle: 0x0040, reason: 0x13 };
    assert_eq!(c.encode(), [0x06, 0x04, 0x03, 0x40, 0x00, 0x13]);
    assert_eq!(c.validate(), Ok(()));
    assert_eq!(Command::Disconnect { handle: 0x0040, reason: 0x16 }.validate(), Err(Error::InvalidParameter));
    assert_eq!(Command::Disconnect { handle: 0x0F00, reason: 0x13 }.validate(), Err(Error::InvalidParameter));
}

// E §7.8.12 and §7.1.6 are answered by Command Status; the rest by Command Complete.
#[test]
fn answered_by_status() {
    assert!(Command::Disconnect { handle: 1, reason: 0x13 }.answered_by_status());
    assert!(Command::LeCreateConnection { peer: peer(), params: Default::default(), accept_list: false, own: AddressKind::Random }.answered_by_status());
    assert!(!Command::Reset.answered_by_status());
    assert!(!Command::LeCreateConnectionCancel.answered_by_status());
}

// E §7.4.1 return: HCI_Version, HCI_Subversion, LMP_Version, Company_Identifier, LMP_Subversion.
#[test]
fn local_version_return() {
    let v = LocalVersion::parse(&[0x0A, 0x34, 0x12, 0x0A, 0x1D, 0x00, 0x78, 0x56]).unwrap();
    assert_eq!(
        v,
        LocalVersion {
            hci_version: 0x0A,
            hci_subversion: 0x1234,
            lmp_version: 0x0A,
            company_id: 0x001D,
            lmp_subversion: 0x5678
        }
    );
    assert_eq!(LocalVersion::parse(&[0; 7]), Err(Error::Malformed));
}

// E §7.4.5 return: ACL_Data_Packet_Length (2), Synchronous_Data_Packet_Length (1),
// Total_Num_ACL_Data_Packets (2), Total_Num_Synchronous_Data_Packets (2).
// E §7.8.2 return: LE_ACL_Data_Packet_Length (2), Total_Num_LE_ACL_Data_Packets (1).
// E §7.4.6 return: BD_ADDR (6).
#[test]
fn buffer_and_address_returns() {
    assert_eq!(
        BufferSize::parse(&[0xFD, 0x03, 0x40, 0x08, 0x00, 0x01, 0x00]),
        Ok(BufferSize { acl_length: 1021, sco_length: 0x40, acl_packets: 8, sco_packets: 1 })
    );
    assert_eq!(LeBufferSize::parse(&[0xFB, 0x00, 0x04]), Ok(LeBufferSize { acl_length: 251, acl_packets: 4 }));
    assert_eq!(LeBufferSize::parse(&[0xFB, 0x00]), Err(Error::Malformed));
    assert_eq!(hci::parse_bd_addr(&[1, 2, 3, 4, 5, 6]), Ok(Address([1, 2, 3, 4, 5, 6])));
    assert_eq!(hci::parse_bd_addr(&[1, 2, 3, 4, 5]), Err(Error::Malformed));
}

// E §7.7.14 Command Complete: Num_HCI_Command_Packets, Command_Opcode, Return_Parameters.
// E §7.7.15 Command Status: Status, Num_HCI_Command_Packets, Command_Opcode.
#[test]
fn command_complete_and_status() {
    assert_eq!(
        Event::parse(&[0x0E, 0x04, 0x01, 0x03, 0x0C, 0x00]),
        Ok(Event::CommandComplete { num_packets: 1, opcode: 0x0C03, params: &[0x00] })
    );
    assert_eq!(
        Event::parse(&[0x0F, 0x04, 0x00, 0x02, 0x0D, 0x20]),
        Ok(Event::CommandStatus { status: 0, num_packets: 2, opcode: 0x200D })
    );
    assert_eq!(Event::parse(&[0x0E, 0x02, 0x01, 0x03]), Err(Error::Malformed));
}

// E §7.7.5 Disconnection Complete: Status, Connection_Handle, Reason.
// E §7.7.16 Hardware Error: Hardware_Code.
// E §5.4.4: event code 0xFF is vendor-specific.
#[test]
fn disconnection_hardware_vendor() {
    assert_eq!(
        Event::parse(&[0x05, 0x04, 0x00, 0x40, 0x00, 0x13]),
        Ok(Event::DisconnectionComplete { status: 0, handle: 0x40, reason: 0x13 })
    );
    assert_eq!(Event::parse(&[0x10, 0x01, 0x42]), Ok(Event::HardwareError { code: 0x42 }));
    assert_eq!(Event::parse(&[0xFF, 0x03, 0x00, 0x02, 0x99]), Ok(Event::Vendor(&[0x00, 0x02, 0x99])));
}

// E §7.7.19 Number Of Completed Packets: Num_Handles, then Connection_Handle and
// Num_Completed_Packets per handle.
#[test]
fn number_of_completed_packets() {
    let e = [0x13, 0x09, 0x02, 0x40, 0x00, 0x03, 0x00, 0x41, 0x00, 0x01, 0x00];
    let Ok(Event::NumberOfCompletedPackets(list)) = Event::parse(&e) else { panic!() };
    assert_eq!(list.iter().collect::<Vec<_>>(), [(0x40, 3), (0x41, 1)]);
    assert_eq!(Event::parse(&[0x13, 0x04, 0x02, 0x40, 0x00, 0x03]), Err(Error::Malformed));
}

// E §7.7.65.1 LE Connection Complete: Subevent_Code 0x01, Status, Connection_Handle, Role,
// Peer_Address_Type, Peer_Address, Connection_Interval, Peripheral_Latency, Supervision_Timeout,
// Central_Clock_Accuracy.
#[test]
fn le_connection_complete() {
    let e = [
        0x3E, 0x13, 0x01, 0x00, 0x40, 0x00, 0x00, 0x01, 0x66, 0x55, 0x44, 0x33, 0x22, 0xC1, 0x18, 0x00, 0x00, 0x00,
        0xC8, 0x00, 0x05,
    ];
    assert_eq!(
        Event::parse(&e),
        Ok(Event::LeConnectionComplete(LeConnectionComplete {
            status: 0,
            handle: 0x40,
            role: 0,
            peer_address_type: 1,
            peer_address: Address([0x66, 0x55, 0x44, 0x33, 0x22, 0xC1]),
            interval: 0x18,
            latency: 0,
            supervision_timeout: 0xC8,
            clock_accuracy: 5,
        }))
    );
    assert_eq!(Event::parse(&e[..e.len() - 1]), Err(Error::Malformed));
}

// E §5.4.2 ACL header: Handle (12 bits), Packet_Boundary_Flag (2), Broadcast_Flag (2),
// Data_Total_Length (2).
#[test]
fn acl_header() {
    assert_eq!(hci::encode_acl(0x0040, Boundary::FirstNonFlushable, &[0xAA]), [0x40, 0x00, 0x01, 0x00, 0xAA]);
    assert_eq!(hci::encode_acl(0x0EFF, Boundary::Continuing, &[]), [0xFF, 0x1E, 0x00, 0x00]);
    assert_eq!(
        hci::parse_acl(&[0x40, 0x20, 0x01, 0x00, 0xAA]),
        Ok((AclHeader { handle: 0x40, boundary: Boundary::FirstFlushable, length: 1 }, &[0xAA][..]))
    );
    // Broadcast flag set, boundary 0b11, and a length mismatch.
    assert_eq!(hci::parse_acl(&[0x40, 0x40, 0x00, 0x00]), Err(Error::Malformed));
    assert_eq!(hci::parse_acl(&[0x40, 0x30, 0x00, 0x00]), Err(Error::Malformed));
    assert_eq!(hci::parse_acl(&[0x40, 0x00, 0x02, 0x00, 0xAA]), Err(Error::Malformed));
}

// A §3.1 basic frame: Length, Channel ID, payload; ATT on CID 0x0004 (A §2.1).
#[test]
fn l2cap_basic_frame() {
    assert_eq!(bt_host::l2cap::basic_frame(0x0004, &[0x02, 0x17, 0x00]), [0x03, 0x00, 0x04, 0x00, 0x02, 0x17, 0x00]);
}

// F §3.4.2.1 Exchange MTU Request: opcode 0x02, Client Rx MTU (2).
// F §3.4.2.2 Exchange MTU Response: opcode 0x03, Server Rx MTU (2).
#[test]
fn att_exchange_mtu() {
    assert_eq!(att::exchange_mtu(0x02, 247), [0x02, 0xF7, 0x00]);
    assert_eq!(att::exchange_mtu(0x03, 517), [0x03, 0x05, 0x02]);
    assert_eq!(att::parse_mtu(&[0x03, 0x64, 0x00]), Ok(100));
    assert_eq!(att::parse_mtu(&[0x03, 0x64]), Err(Error::Malformed));
}

// F §3.4.4.1 Read By Type Request: opcode 0x08, Starting Handle, Ending Handle, Attribute Type
// (2 or 16 octets, little-endian).
#[test]
fn att_read_by_type_request() {
    assert_eq!(
        att::read_by_type_request(0x0001, 0xFFFF, Uuid::Uuid16(0x2A19)),
        [0x08, 0x01, 0x00, 0xFF, 0xFF, 0x19, 0x2A]
    );
    let u = 0x0000_2A19_0000_1000_8000_0080_5F9B_34FB_u128;
    let r = att::read_by_type_request(0x0010, 0x0020, Uuid::Uuid128(u));
    assert_eq!(r.len(), 21);
    assert_eq!(&r[..5], [0x08, 0x10, 0x00, 0x20, 0x00]);
    assert_eq!(
        &r[5..],
        [0xFB, 0x34, 0x9B, 0x5F, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0x19, 0x2A, 0x00, 0x00]
    );
}

// F §3.4.4.2 Read By Type Response: opcode 0x09, Length, Attribute Data List.
#[test]
fn att_read_by_type_response() {
    assert_eq!(
        att::parse_read_by_type_response(&[0x09, 0x03, 0x03, 0x00, 0x55, 0x07, 0x00, 0x66]),
        Ok(vec![AttributeData { handle: 3, value: vec![0x55] }, AttributeData { handle: 7, value: vec![0x66] }])
    );
    assert_eq!(att::parse_read_by_type_response(&[0x09, 0x03, 0x03, 0x00]), Err(Error::Malformed));
    assert_eq!(att::parse_read_by_type_response(&[0x09, 0x01, 0x03]), Err(Error::Malformed));
    assert_eq!(att::parse_read_by_type_response(&[0x09, 0x02]), Err(Error::Malformed));
}

// F §3.4.4.3 Read Request: opcode 0x0A, Attribute Handle.
// F §3.4.1.1 Error Response: opcode 0x01, Request Opcode In Error, Attribute Handle In Error,
// Error Code.
#[test]
fn att_read_and_error() {
    assert_eq!(att::read_request(0x002A), [0x0A, 0x2A, 0x00]);
    assert_eq!(att::error_response(0x04, 0, 0x06), [0x01, 0x04, 0x00, 0x00, 0x06]);
    assert_eq!(
        ErrorResponse::parse(&[0x01, 0x0A, 0x2A, 0x00, 0x02]),
        Ok(ErrorResponse { request: 0x0A, handle: 0x2A, code: 0x02 })
    );
    assert_eq!(ErrorResponse::parse(&[0x01, 0x0A, 0x2A, 0x00]), Err(Error::Malformed));
}

// Vol 6 Part B §1.3.2.1 static device address: two most significant bits 0b11; the 46 random
// bits neither all 0 nor all 1.
#[test]
fn random_static_address() {
    let a = Address::random_static([0x11, 0x22, 0x33, 0x44, 0x55, 0x16]).unwrap();
    assert_eq!(a, Address([0x11, 0x22, 0x33, 0x44, 0x55, 0xD6]));
    assert!(a.is_random_static());
    assert_eq!(Address::random_static([0; 6]), None);
    assert_eq!(Address::random_static([0, 0, 0, 0, 0, 0xC0]), None);
    assert_eq!(Address::random_static([0xFF; 6]), None);
    assert_eq!(Address::random_static([0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x3F]), None);
    assert!(Address::random_static([0x01, 0, 0, 0, 0, 0]).is_some());
    assert!(Address::random_static([0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0x3F]).is_some());
    assert!(!Address([1, 2, 3, 4, 5, 0x46]).is_random_static());
}
