//! AT commands as a hands-free channel carries them: lines split out of an RFCOMM byte stream, each
//! parsed into a name, a kind and its arguments, and the replies the audio gateway writes back.
//!
//! The syntax is 3GPP TS 27.007 §4-§5 and HFP 1.8 §4.33 (the profile's AT command set): a command
//! starts `AT`, then the name (`+BRSF`, `+CIND`, or a basic command such as `A`), then either
//! `=<args>` (Set), `=?` (Test) or `?` (Read). Nothing here knows what any command does.
//!
//! Everything is bounded: a line longer than [`MAX_LINE`] is an error and the caller must fail the
//! link, not cut the line and act on the remainder.

use alloc::string::ToString;
use alloc::vec::Vec;

use crate::{Error, Result};

/// The longest complete command line accepted, without its terminator. HFP's longest command
/// (`AT+CMER` with four arguments, or an `AT+BAC` list of every codec) is far shorter; 128 leaves
/// room for a headset that pads its arguments.
pub const MAX_LINE: usize = 128;

/// A byte stream split into lines at CR. LF is not a terminator: HFP carries commands
/// CR-terminated, and a bare LF inside a line is a malformed command, not a boundary.
#[derive(Default)]
pub struct Lines {
    partial: Vec<u8>,
}

impl Lines {
    pub const fn new() -> Self {
        Lines { partial: Vec::new() }
    }

    /// Takes the bytes that arrived and returns every line they completed, without the CR. The
    /// unfinished tail stays for the next call. Empty lines are dropped: HFP peers send a bare CR
    /// between some replies and after some commands.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
        let mut lines = Vec::new();
        for &b in bytes {
            if b == b'\r' {
                if self.partial.len() > MAX_LINE {
                    self.partial.clear();
                    return Err(Error::Malformed);
                }
                if !self.partial.is_empty() {
                    lines.push(core::mem::take(&mut self.partial));
                }
                continue;
            }
            if self.partial.len() == MAX_LINE {
                self.partial.clear();
                return Err(Error::Malformed);
            }
            self.partial.push(b);
        }
        Ok(lines)
    }
}

/// What kind of command a line holds (TS 27.007 §4.1: a command with parameters, a test command, a
/// read command, or a basic command with none of these).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// `AT+NAME=<args>`
    Set,
    /// `AT+NAME?`
    Read,
    /// `AT+NAME=?`
    Test,
    /// `AT+NAME` or a basic command such as `ATA`.
    Basic,
}

/// One command line, borrowing the caller's buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Command<'a> {
    /// The name without `AT`, so `+BRSF`, `+CIND`, or `A` for the basic answer command.
    pub name: &'a str,
    pub kind: Kind,
    /// The text after `=`, empty for every other kind.
    pub args: &'a str,
}

/// Parses one line. The `AT` prefix is taken either way (V.250 §5.2.1); a name is not: TS 27.007
/// and HFP write command names in capitals, and a name in another case is a different name, which
/// the gateway answers with ERROR rather than guessing at.
pub fn parse(line: &[u8]) -> Result<Command<'_>> {
    if line.len() < 2 || !line[0].eq_ignore_ascii_case(&b'A') || !line[1].eq_ignore_ascii_case(&b'T') {
        return Err(Error::Malformed);
    }
    let rest = &line[2..];
    // The profile's commands and arguments are printable ASCII; anything else is not one.
    if !rest.iter().all(|b| b.is_ascii_graphic()) {
        return Err(Error::Malformed);
    }
    let text = core::str::from_utf8(rest).map_err(|_| Error::Malformed)?;
    let (name, kind, args) = if let Some(name) = text.strip_suffix("=?") {
        (name, Kind::Test, "")
    } else if let Some(name) = text.strip_suffix('?') {
        (name, Kind::Read, "")
    } else if let Some((name, args)) = text.split_once('=') {
        (name, Kind::Set, args)
    } else {
        (text, Kind::Basic, "")
    };
    // The bare attention command, `AT`, has no name; every other command needs one.
    if name.is_empty() && !(kind == Kind::Basic && args.is_empty()) {
        return Err(Error::Malformed);
    }
    Ok(Command { name, kind, args })
}

/// Reads a Set command's argument as one decimal number in `0..=max`, refusing signs, spaces and
/// anything else HFP does not send.
pub fn number(args: &str, max: u32) -> Result<u32> {
    if args.is_empty() || args.len() > 5 || !args.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::Malformed);
    }
    let n: u32 = args.parse().map_err(|_| Error::Malformed)?;
    if n > max { Err(Error::Malformed) } else { Ok(n) }
}

/// Reads a Set command's argument as a comma-separated list of decimal numbers, each in `0..=max`.
/// `out` receives them; more than its room is an error.
pub fn numbers(args: &str, max: u32, out: &mut [u32]) -> Result<usize> {
    let mut n = 0;
    for field in args.split(',') {
        if n == out.len() {
            return Err(Error::Malformed);
        }
        out[n] = number(field, max)?;
        n += 1;
    }
    Ok(n)
}

/// The audio gateway's replies. Each line ends CR; HFP's convention for a final result code is
/// CR LF CR LF OK CR LF, as every AG in the field sends it.
#[derive(Default)]
pub struct Replies {
    out: Vec<u8>,
}

impl Replies {
    pub const fn new() -> Self {
        Replies { out: Vec::new() }
    }

    /// An informational response, `\r\n<text>\r\n`.
    pub fn info(&mut self, text: &str) {
        self.out.extend_from_slice(b"\r\n");
        self.out.extend_from_slice(text.as_bytes());
        self.out.extend_from_slice(b"\r\n");
    }

    /// The final `OK`.
    pub fn ok(&mut self) {
        self.out.extend_from_slice(b"\r\nOK\r\n");
    }

    /// The final `ERROR`: the command is not one this gateway serves, or its arguments are not.
    pub fn error(&mut self) {
        self.out.extend_from_slice(b"\r\nERROR\r\n");
    }

    /// `+CME ERROR: <code>`, the extended form this gateway advertises (HFP 1.8 §4.36.1, AG feature
    /// bit 9). Only codes with a defined meaning are used: 3 "operation not allowed".
    pub fn cme(&mut self, code: u16) {
        self.out.extend_from_slice(b"\r\n+CME ERROR: ");
        self.out.extend_from_slice(code.to_string().as_bytes());
        self.out.extend_from_slice(b"\r\n");
    }

    /// The bytes to send, emptying the writer.
    pub fn take(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.out)
    }

    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.out
    }
}
