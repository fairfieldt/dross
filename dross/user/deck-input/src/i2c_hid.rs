//! Closed standard I2C-HID command encodings used by the captured FTS device.
//! Linux i2c-hid-core.c uses a60ms power-on delay and a1000ms reset-ACK wait.
pub const POWER_ON_MS: u64 = 60;
pub const RESET_ACK_MS: u64 = 1000;
pub fn power_on(register: u16) -> [u8; 4] {
    let r = register.to_le_bytes();
    [r[0], r[1], 0, 8]
}
pub fn power_sleep(register: u16) -> [u8; 4] {
    let r = register.to_le_bytes();
    [r[0], r[1], 1, 8]
}
pub fn reset(register: u16) -> [u8; 4] {
    let r = register.to_le_bytes();
    [r[0], r[1], 0, 1]
}
pub fn get_feature(command: u16, data: u16, id: u8) -> Option<[u8; 6]> {
    if !matches!(id, 2 | 5) {
        return None;
    }
    let c = command.to_le_bytes();
    let d = data.to_le_bytes();
    Some([c[0], c[1], 0x30 | id, 2, d[0], d[1]])
}
pub fn feature<'a>(packet: &'a [u8], id: u8, report_length: usize) -> Option<&'a [u8]> {
    let n = u16::from_le_bytes(packet.get(..2)?.try_into().ok()?) as usize;
    if n != report_length.checked_add(2)? || n > packet.len() {
        return None;
    }
    let report = &packet[2..n];
    if report.first() != Some(&id) {
        return None;
    }
    Some(report)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input<'a> {
    ZeroLength,
    Empty,
    Report(&'a [u8]),
    Invalid(u16),
}
pub fn input(packet: &[u8]) -> Input<'_> {
    let Some(first) = packet.get(..2) else {
        return Input::Invalid(0xffff);
    };
    let n = u16::from_le_bytes([first[0], first[1]]);
    match n {
        0 => Input::ZeroLength,
        2 => Input::Empty,
        3.. if n as usize <= packet.len() => Input::Report(&packet[2..n as usize]),
        _ => Input::Invalid(n),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_match_linux_standard_register_type_id_opcode_order() {
        assert_eq!(power_on(5), [5, 0, 0, 8]);
        assert_eq!(power_sleep(5), [5, 0, 1, 8]);
        assert_eq!(reset(5), [5, 0, 0, 1]);
        assert_eq!(get_feature(5, 6, 2), Some([5, 0, 0x32, 2, 6, 0]));
        assert_eq!(get_feature(5, 6, 5), Some([5, 0, 0x35, 2, 6, 0]));
        assert_eq!(get_feature(5, 6, 6), None);
    }
    #[test]
    fn feature_replies_require_exact_length_and_advertised_report_id() {
        assert_eq!(feature(&[4, 0, 2, 10], 2, 2), Some(&[2, 10][..]));
        assert_eq!(feature(&[3, 0, 2, 10], 2, 2), None);
        assert_eq!(feature(&[4, 0, 5, 10], 2, 2), None);
        assert_eq!(feature(&[255, 0, 2, 10], 2, 2), None);
    }
    #[test]
    fn reset_ack_empty_input_and_bad_lengths_remain_distinct() {
        assert_eq!(input(&[0; 66]), Input::ZeroLength);
        assert_eq!(input(&[2, 0, 0]), Input::Empty);
        assert_eq!(input(&[4, 0, 1, 2]), Input::Report(&[1, 2]));
        assert_eq!(input(&[1, 0]), Input::Invalid(1));
        assert_eq!(input(&[5, 0, 1]), Input::Invalid(5));
    }
}
