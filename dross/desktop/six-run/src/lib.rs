//! Messages between Six, a native program, and `six-run`, the Linux program that starts `cargo`, `git` and the like for it. Native
//! programs have no fork, pipes or PTYs, so what needs them is here, on the Linux side of a channel. Each message is one channel
//! message: a tag byte, a process number, then what the tag says. Everything is checked when it's read, in either direction.
#![no_std]

extern crate alloc;

use alloc::{string::String, vec::Vec};

/// The most output in one message. It's well inside a channel message, with room for what goes before it.
pub const MAX_OUTPUT: usize = 32 << 10;

const START: u8 = 1;
const INPUT: u8 = 2;
const RESIZE: u8 = 3;
const SIGNAL: u8 = 4;
const CLOSE_INPUT: u8 = 5;
const OUTPUT: u8 = 16;
const EXIT: u8 = 17;
const FAILED: u8 = 18;

/// What Six asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Starts a program, on a terminal of this size if there's to be one, or else on pipes.
    Start { process: u32, terminal: Option<(u16, u16)>, directory: String, argv: Vec<String> },
    Input { process: u32, bytes: Vec<u8> },
    Resize { process: u32, cols: u16, rows: u16 },
    Signal { process: u32, signal: u32 },
    /// No more input is coming.
    CloseInput { process: u32 },
}

/// What's come of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tell {
    /// `error` says it was what the program wrote to standard error rather than standard output, on pipes.
    Output { process: u32, error: bool, bytes: Vec<u8> },
    /// The exit code, or 128 and the signal that ended it.
    Exit { process: u32, code: i32 },
    /// It couldn't start, with the error number.
    Failed { process: u32, errno: i32 },
}

fn put_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

struct Reader<'a> {
    bytes: &'a [u8],
}
impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let piece = self.bytes.get(..count)?;
        self.bytes = &self.bytes[count..];
        Some(piece)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn string(&mut self) -> Option<String> {
        let length = self.u32()? as usize;
        Some(String::from(core::str::from_utf8(self.take(length)?).ok()?))
    }
}

impl Ask {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Ask::Start { process, terminal, directory, argv } => {
                out.push(START);
                out.extend_from_slice(&process.to_le_bytes());
                let (cols, rows) = terminal.unwrap_or((0, 0));
                out.extend_from_slice(&cols.to_le_bytes());
                out.extend_from_slice(&rows.to_le_bytes());
                put_string(&mut out, directory);
                out.extend_from_slice(&(argv.len() as u32).to_le_bytes());
                for word in argv {
                    put_string(&mut out, word);
                }
            }
            Ask::Input { process, bytes } => {
                out.push(INPUT);
                out.extend_from_slice(&process.to_le_bytes());
                out.extend_from_slice(bytes);
            }
            Ask::Resize { process, cols, rows } => {
                out.push(RESIZE);
                out.extend_from_slice(&process.to_le_bytes());
                out.extend_from_slice(&cols.to_le_bytes());
                out.extend_from_slice(&rows.to_le_bytes());
            }
            Ask::Signal { process, signal } => {
                out.push(SIGNAL);
                out.extend_from_slice(&process.to_le_bytes());
                out.extend_from_slice(&signal.to_le_bytes());
            }
            Ask::CloseInput { process } => {
                out.push(CLOSE_INPUT);
                out.extend_from_slice(&process.to_le_bytes());
            }
        }
        out
    }

    /// This as channel messages, each small enough to be one: input of any length comes in pieces.
    pub fn pieces(self) -> Vec<Vec<u8>> {
        match self {
            Ask::Input { process, bytes } => bytes.chunks(MAX_OUTPUT).map(|piece| Ask::Input { process, bytes: piece.to_vec() }.encode()).collect(),
            other => alloc::vec![other.encode()],
        }
    }

    /// `None` for what isn't a message.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut read = Reader { bytes };
        let tag = read.u8()?;
        let process = read.u32()?;
        Some(match tag {
            START => {
                let (cols, rows) = (read.u16()?, read.u16()?);
                let terminal = (cols != 0 && rows != 0).then_some((cols, rows));
                let directory = read.string()?;
                let count = read.u32()? as usize;
                // Each word takes at least its length.
                if count == 0 || count > read.bytes.len() / 4 {
                    return None;
                }
                let mut argv = Vec::with_capacity(count);
                for _ in 0..count {
                    argv.push(read.string()?);
                }
                if !read.bytes.is_empty() || argv.iter().chain(core::iter::once(&directory)).any(|word| word.contains('\0')) {
                    return None;
                }
                Ask::Start { process, terminal, directory, argv }
            }
            INPUT => Ask::Input { process, bytes: read.bytes.to_vec() },
            RESIZE => Ask::Resize { process, cols: read.u16()?, rows: read.u16()? },
            SIGNAL => Ask::Signal { process, signal: read.u32()? },
            CLOSE_INPUT => Ask::CloseInput { process },
            _ => return None,
        })
    }
}

impl Tell {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Tell::Output { process, error, bytes } => {
                out.push(OUTPUT);
                out.extend_from_slice(&process.to_le_bytes());
                out.push(u8::from(*error));
                out.extend_from_slice(bytes);
            }
            Tell::Exit { process, code } => {
                out.push(EXIT);
                out.extend_from_slice(&process.to_le_bytes());
                out.extend_from_slice(&code.to_le_bytes());
            }
            Tell::Failed { process, errno } => {
                out.push(FAILED);
                out.extend_from_slice(&process.to_le_bytes());
                out.extend_from_slice(&errno.to_le_bytes());
            }
        }
        out
    }

    /// `None` for what isn't a message.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut read = Reader { bytes };
        let tag = read.u8()?;
        let process = read.u32()?;
        Some(match tag {
            OUTPUT => {
                let error = read.u8()? != 0;
                Tell::Output { process, error, bytes: read.bytes.to_vec() }
            }
            EXIT => Tell::Exit { process, code: read.u32()? as i32 },
            FAILED => Tell::Failed { process, errno: read.u32()? as i32 },
            _ => return None,
        })
    }
}
