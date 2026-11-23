//! The AT line layer: bounded splitting, command parsing and the gateway's reply bytes.

use hfp::at::{self, Kind, Lines, MAX_LINE, Replies};

#[test]
fn lines_are_split_at_cr_and_an_unfinished_tail_waits() {
    let mut lines = Lines::new();
    assert!(lines.push(b"AT+BRSF=703\r").expect("one line").len() == 1);
    let split = lines.push(b"AT+BA").expect("a tail");
    assert!(split.is_empty());
    let rest = lines.push(b"C=1,2\rAT+CIND?\r").expect("the tail and another");
    assert_eq!(rest, vec![b"AT+BAC=1,2".to_vec(), b"AT+CIND?".to_vec()]);
    // Empty lines are HFP peers' bare CRs, not commands.
    assert!(lines.push(b"\r\r").expect("empty lines").is_empty());
}

#[test]
fn a_line_longer_than_the_bound_is_refused_not_cut() {
    let mut lines = Lines::new();
    let long = [b'A'; MAX_LINE + 1];
    assert_eq!(lines.push(&long), Err(hfp::Error::Malformed));
    // The refused tail is gone, so the next line is not glued onto it.
    assert!(lines.push(b"\r").expect("a fresh line").is_empty());
    let mut lines = Lines::new();
    let ok = [b'A'; MAX_LINE];
    assert!(lines.push(&ok).is_ok());
    assert!(lines.push(b"\r").expect("exactly the bound is allowed").len() == 1);
}

#[test]
fn a_command_is_a_name_a_kind_and_its_arguments() {
    let set = at::parse(b"AT+BRSF=703").expect("a set command");
    assert_eq!((set.name, set.kind, set.args), ("+BRSF", Kind::Set, "703"));
    let test = at::parse(b"AT+CIND=?").expect("a test command");
    assert_eq!((test.name, test.kind, test.args), ("+CIND", Kind::Test, ""));
    let read = at::parse(b"AT+CIND?").expect("a read command");
    assert_eq!((read.name, read.kind, read.args), ("+CIND", Kind::Read, ""));
    let basic = at::parse(b"AT+CHUP").expect("a basic command");
    assert_eq!((basic.name, basic.kind), ("+CHUP", Kind::Basic));
    // The AT prefix is case-insensitive; a command name is not.
    assert_eq!(at::parse(b"at+BRSF=1").expect("the prefix").name, "+BRSF");
    assert_eq!(at::parse(b"AT+brsf=1").expect("a lower-case name").name, "+brsf");
    // A bare AT is the attention command: a name of "".
    assert_eq!(at::parse(b"AT").expect("attention").kind, Kind::Basic);
}

#[test]
fn anything_that_is_not_an_at_line_is_malformed() {
    for line in [&b""[..], b"BRSF=1", b"AT+BR SF=1", b"AT+\xff=1", b"AT=1", b"AT+=\xff"] {
        assert_eq!(at::parse(line), Err(hfp::Error::Malformed), "{:?}", core::str::from_utf8(line));
    }
    // Commands with parameters carry them after the '=', including none at all.
    let empty = at::parse(b"AT+BAC=").expect("an empty argument list");
    assert_eq!((empty.kind, empty.args), (Kind::Set, ""));
}

#[test]
fn numbers_are_decimal_and_bounded() {
    assert_eq!(at::number("703", 0xFFFF), Ok(703));
    assert_eq!(at::number("0", 0xFFFF), Ok(0));
    for bad in ["", "65536", "-1", "+1", "1 2", "1,2", "abc", "0000001"] {
        assert!(at::number(bad, 0xFFFF).is_err(), "{bad}");
    }
    let mut args = [0u32; 3];
    assert_eq!(at::numbers("3,0,0", 0xFF, &mut args), Ok(3));
    assert_eq!(args[..3], [3, 0, 0]);
    // More fields than room, or an empty field, is malformed rather than partial.
    assert!(at::numbers("1,2,3,4", 0xFF, &mut args).is_err());
    assert!(at::numbers("1,,3", 0xFF, &mut args).is_err());
}

#[test]
fn replies_are_cr_terminated_lines_with_a_final_result_code() {
    let mut r = Replies::new();
    r.info("+BRSF: 772");
    r.ok();
    assert_eq!(r.take(), b"\r\n+BRSF: 772\r\n\r\nOK\r\n".to_vec());
    assert!(r.is_empty());
    let mut r = Replies::new();
    r.error();
    assert_eq!(r.take(), b"\r\nERROR\r\n".to_vec());
    let mut r = Replies::new();
    r.cme(3);
    assert_eq!(r.take(), b"\r\n+CME ERROR: 3\r\n".to_vec());
}
