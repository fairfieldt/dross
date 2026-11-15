//! HID over GATT in boot protocol against a keyboard-and-mouse's GATT table.
use bt_host::{
    att::{AttributeData, ErrorResponse, Uuid, error_code, opcode},
    hid::{self, Hid, Inputs, Outcome, Request},
};

fn declaration(handle: u16, properties: u8, value: u16, uuid: u16) -> AttributeData {
    let mut v = vec![properties];
    v.extend_from_slice(&value.to_le_bytes());
    v.extend_from_slice(&uuid.to_le_bytes());
    AttributeData { handle, value: v }
}
fn not_found(request: u8, handle: u16) -> ErrorResponse {
    ErrorResponse { request, handle, code: error_code::ATTRIBUTE_NOT_FOUND }
}
fn expect(h: &mut Hid, outcome: Outcome, request: Request) {
    assert_eq!(outcome, Outcome::Send);
    assert_eq!(h.request(), Some(request));
}

#[test]
fn a_keyboard_and_mouse_gets_both_boot_reports_and_boot_protocol() {
    let mut h = Hid::new();
    assert_eq!(h.request(), Some(Request::ReadByType { start: 1, end: 0xFFFF }));
    // Two pages of declarations, then the end of the list.
    let first = [declaration(0x10, 0x02, 0x11, 0x2A4A), declaration(0x12, 0x06, 0x13, hid::PROTOCOL_MODE),
                 declaration(0x14, 0x12, 0x15, hid::BOOT_KEYBOARD_INPUT)];
    let o = h.read_by_type(&first);
    expect(&mut h, o, Request::ReadByType { start: 0x15, end: 0xFFFF });
    let second = [declaration(0x17, 0x12, 0x18, hid::BOOT_MOUSE_INPUT), declaration(0x1B, 0x02, 0x1C, 0x2A4B)];
    let o = h.read_by_type(&second);
    expect(&mut h, o, Request::ReadByType { start: 0x1C, end: 0xFFFF });
    let o = h.att_error(&not_found(opcode::READ_BY_TYPE_REQ, 0x1C));
    // The keyboard report's descriptors: 0x16 only.
    expect(&mut h, o, Request::FindInformation { start: 0x16, end: 0x16 });
    let o = h.information(&[(0x16, Uuid::Uuid16(hid::CLIENT_CONFIGURATION))]);
    expect(&mut h, o, Request::Write { handle: 0x16, value: vec![1, 0] });
    // The mouse's run 0x19..=0x1A; the first page has only its Report Reference.
    let o = h.written(true);
    expect(&mut h, o, Request::FindInformation { start: 0x19, end: 0x1A });
    let o = h.information(&[(0x19, Uuid::Uuid16(0x2908))]);
    expect(&mut h, o, Request::FindInformation { start: 0x1A, end: 0x1A });
    let o = h.information(&[(0x1A, Uuid::Uuid16(hid::CLIENT_CONFIGURATION))]);
    expect(&mut h, o, Request::Write { handle: 0x1A, value: vec![1, 0] });
    let o = h.written(true);
    // Boot protocol by Write Command, then ready.
    expect(&mut h, o, Request::WriteCommand { handle: 0x13, value: vec![0] });
    assert_eq!(h.sent(), Outcome::Ready(Inputs { keyboard: Some(0x15), mouse: Some(0x18) }));
}

#[test]
fn a_mouse_without_protocol_mode_or_whose_keyboard_write_is_refused() {
    let mut h = Hid::new();
    h.request();
    let o = h.read_by_type(&[declaration(0x20, 0x12, 0x21, hid::BOOT_MOUSE_INPUT), declaration(0x23, 0x12, 0x24, hid::BOOT_KEYBOARD_INPUT)]);
    expect(&mut h, o, Request::ReadByType { start: 0x24, end: 0xFFFF });
    let o = h.att_error(&not_found(opcode::READ_BY_TYPE_REQ, 0x24));
    expect(&mut h, o, Request::FindInformation { start: 0x22, end: 0x22 });
    let o = h.information(&[(0x22, Uuid::Uuid16(hid::CLIENT_CONFIGURATION))]);
    expect(&mut h, o, Request::Write { handle: 0x22, value: vec![1, 0] });
    let o = h.written(true);
    expect(&mut h, o, Request::FindInformation { start: 0x25, end: 0xFFFF });
    let o = h.information(&[(0x25, Uuid::Uuid16(hid::CLIENT_CONFIGURATION))]);
    expect(&mut h, o, Request::Write { handle: 0x25, value: vec![1, 0] });
    // The keyboard's configuration is refused: the mouse alone, and no Protocol Mode to write.
    let o = h.att_error(&ErrorResponse { request: opcode::WRITE_REQ, handle: 0x25, code: error_code::INSUFFICIENT_AUTHENTICATION });
    assert_eq!(o, Outcome::Ready(Inputs { keyboard: None, mouse: Some(0x21) }));
}

#[test]
fn a_report_protocol_only_device_is_unsupported_and_bad_answers_are_refused() {
    let mut h = Hid::new();
    h.request();
    // Report (0x2A4D) and Report Map only.
    let o = h.read_by_type(&[declaration(0x30, 0x12, 0x31, 0x2A4D), declaration(0x33, 0x02, 0x34, 0x2A4B)]);
    expect(&mut h, o, Request::ReadByType { start: 0x34, end: 0xFFFF });
    assert_eq!(h.att_error(&not_found(opcode::READ_BY_TYPE_REQ, 0x34)), Outcome::Unsupported);

    // A boot report that can't notify is no use either.
    let mut h = Hid::new();
    h.request();
    let o = h.read_by_type(&[declaration(0x30, 0x02, 0x31, hid::BOOT_MOUSE_INPUT), declaration(0x40, 0x02, 0x41, 0x2A4B)]);
    assert_eq!(o, Outcome::Send);
    h.request();
    assert_eq!(h.att_error(&not_found(opcode::READ_BY_TYPE_REQ, 0x41)), Outcome::Unsupported);

    // Declarations out of order, a value handle before its declaration, a descriptor outside the range.
    let mut h = Hid::new();
    h.read_by_type(&[declaration(0x30, 0x12, 0x31, 0x2A4D)]);
    assert_eq!(h.read_by_type(&[declaration(0x20, 0x12, 0x21, 0x2A4D)]), Outcome::Malformed);
    assert_eq!(Hid::new().read_by_type(&[declaration(0x30, 0x12, 0x30, 0x2A4D)]), Outcome::Malformed);
    let mut h = Hid::new();
    h.read_by_type(&[declaration(0x14, 0x12, 0x15, hid::BOOT_KEYBOARD_INPUT), declaration(0x18, 0x02, 0x19, 0x2A4B)]);
    h.request();
    h.att_error(&not_found(opcode::READ_BY_TYPE_REQ, 0x19));
    assert_eq!(h.request(), Some(Request::FindInformation { start: 0x16, end: 0x17 }));
    assert_eq!(h.information(&[(0x18, Uuid::Uuid16(hid::CLIENT_CONFIGURATION))]), Outcome::Malformed);
    // An answer to nothing asked.
    assert_eq!(Hid::new().written(true), Outcome::Malformed);
}

#[test]
fn boot_reports() {
    assert_eq!(hid::mouse(&[0x01, 0xFE, 0x03]), Some((1, -2, 3, 0)));
    assert_eq!(hid::mouse(&[0xF9, 5, 0x80, 0xFF, 0x42]), Some((1, 5, -128, -1)));
    assert_eq!(hid::mouse(&[1, 2]), None);
    assert_eq!(hid::keyboard(&[2, 0, 4, 0, 0, 0, 0, 0]), Some([2, 0, 4, 0, 0, 0, 0, 0]));
    assert_eq!(hid::keyboard(&[2, 0, 4]), None);
}
