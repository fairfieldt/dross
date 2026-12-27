//! The fixed-size protocol of init's control channel (`initctl`, DRIVER-RESTART.md "Init control").
//!
//! unixd holds the other end of init's `initctl` channel and serves it as /dev/initctl (root only, 0600). Each
//! open sends init CONNECT and the opener's pid (u32), with one channel end attached: the connection. On it the
//! opener writes one request, and init answers with records until the last.
//!
//! Request, 64 bytes: `ICQ1`, op (u32: 1 list, 2 stop, 3 restart, 4 start, 5 reset, 6 kill, 7 threads, 8 memory),
//! flags (u32: bit 0 power off, for reset only), 4 zero bytes, a name of up to 48 bytes padded with zeros (empty for
//! list, reset, threads and memory). A name is a
//! program as `list` shows it, or its number there.
//!
//! Record, 96 bytes: `ICP1`, status (i32: 0 or a STATUS_*), record (u8: 1 a program, 2 the last), kind (u8:
//! 1 service, 2 native, 3 start), state (u8: STATE_*), flags (u8: bit 0 the run is a shipped build), number (u32),
//! process id (u64), starts (u64), last exit code (i64, i64::MIN for none), name (48 bytes), 8 zero bytes.
//! unix/probe/initctl.c is the other side.
use alloc::string::String;

pub const CONNECT: &[u8; 4] = b"ICTL";
pub const REQUEST: &[u8; 4] = b"ICQ1";
pub const REPLY: &[u8; 4] = b"ICP1";
pub const REQUEST_BYTES: usize = 64;
pub const REPLY_BYTES: usize = 96;
pub const NAME_BYTES: usize = 48;

pub const STATUS_INVALID: i32 = -1;
pub const STATUS_NOT_FOUND: i32 = -2;
pub const STATUS_AMBIGUOUS: i32 = -3;
pub const STATUS_NOT_SERVICE: i32 = -4;
pub const STATUS_TIMED_OUT: i32 = -5;
pub const STATUS_HALTED: i32 = -6;
pub const STATUS_FAILED: i32 = -7;

pub const STATE_RUNNING: u8 = 1;
pub const STATE_STOPPED: u8 = 2;
pub const STATE_EXITED: u8 = 3;
pub const STATE_WAITING: u8 = 4;
pub const STATE_STOPPING: u8 = 5;
pub const STATE_HALTED: u8 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Service = 1,
    Native = 2,
    Start = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    List = 1,
    Stop = 2,
    Restart = 3,
    Start = 4,
    Reset = 5,
    /// A service's run ends at once, with no stop request, as if it had crashed; init starts it again as after a
    /// crash. Any other program ends as with Stop. For testing that a crash restart is safe (DRIVER-RESTART.md).
    Kill = 6,
    /// The kernel logs every thread that isn't running and what it waits on (SYSTEM_THREADS).
    Threads = 7,
    /// The kernel logs its memory census: each process's frames and what it holds for each (SYSTEM_THREADS).
    Memory = 8,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub power_off: bool,
    pub name: String,
}

impl Request {
    /// Encodes one request. A name of stop/restart/start/kill must be nonempty ASCII graphic
    /// and fit NAME_BYTES; list, reset, threads and memory carry none.
    pub fn encode(&self) -> Option<[u8; REQUEST_BYTES]> {
        let mut out = [0u8; REQUEST_BYTES];
        if self.power_off && self.op != Op::Reset {
            return None;
        }
        let name = self.name.as_bytes();
        let named = matches!(self.op, Op::Stop | Op::Restart | Op::Start | Op::Kill);
        if name.len() > NAME_BYTES || named != !name.is_empty() || !name.iter().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        out[..4].copy_from_slice(REQUEST);
        out[4..8].copy_from_slice(&(self.op as u32).to_le_bytes());
        out[8..12].copy_from_slice(&(u32::from(self.power_off)).to_le_bytes());
        out[16..16 + name.len()].copy_from_slice(name);
        Some(out)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REQUEST_BYTES || bytes[..4] != *REQUEST || bytes[12..16] != [0; 4] {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let op = match word(4) {
            1 => Op::List,
            2 => Op::Stop,
            3 => Op::Restart,
            4 => Op::Start,
            5 => Op::Reset,
            6 => Op::Kill,
            7 => Op::Threads,
            8 => Op::Memory,
            _ => return None,
        };
        let flags = word(8);
        if flags & !1 != 0 || (flags != 0 && op != Op::Reset) {
            return None;
        }
        let field = &bytes[16..16 + NAME_BYTES];
        let length = field.iter().position(|&b| b == 0).unwrap_or(NAME_BYTES);
        if field[length..].iter().any(|&b| b != 0) || !field[..length].iter().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let named = matches!(op, Op::Stop | Op::Restart | Op::Start | Op::Kill);
        if named != (length != 0) {
            return None;
        }
        Some(Self { op, power_off: flags & 1 != 0, name: String::from(core::str::from_utf8(&field[..length]).ok()?) })
    }
}

/// One record of a reply.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub status: i32,
    pub last: bool,
    pub kind: u8,
    pub state: u8,
    pub shipped: bool,
    pub number: u32,
    pub pid: u64,
    pub starts: u64,
    pub code: Option<i64>,
    pub name: String,
}

impl Record {
    pub fn done(status: i32) -> Self {
        Self { status, last: true, ..Default::default() }
    }
    pub fn encode(&self) -> [u8; REPLY_BYTES] {
        let mut b = [0u8; REPLY_BYTES];
        b[..4].copy_from_slice(REPLY);
        b[4..8].copy_from_slice(&self.status.to_le_bytes());
        b[8] = if self.last { 2 } else { 1 };
        b[9] = self.kind;
        b[10] = self.state;
        b[11] = self.shipped as u8;
        b[12..16].copy_from_slice(&self.number.to_le_bytes());
        b[16..24].copy_from_slice(&self.pid.to_le_bytes());
        b[24..32].copy_from_slice(&self.starts.to_le_bytes());
        b[32..40].copy_from_slice(&self.code.unwrap_or(i64::MIN).to_le_bytes());
        let name = &self.name.as_bytes()[..self.name.len().min(NAME_BYTES)];
        b[40..40 + name.len()].copy_from_slice(name);
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(op: u32, flags: u32, name: &[u8]) -> [u8; REQUEST_BYTES] {
        let mut b = [0u8; REQUEST_BYTES];
        b[..4].copy_from_slice(REQUEST);
        b[4..8].copy_from_slice(&op.to_le_bytes());
        b[8..12].copy_from_slice(&flags.to_le_bytes());
        b[16..16 + name.len()].copy_from_slice(name);
        b
    }

    #[test]
    fn requests_decode_and_nothing_else_does() {
        assert_eq!(Request::decode(&request(1, 0, b"")).map(|r| r.op), Some(Op::List));
        let stop = Request::decode(&request(2, 0, b"apple-smc")).unwrap();
        assert_eq!((stop.op, stop.name.as_str(), stop.power_off), (Op::Stop, "apple-smc", false));
        assert!(Request::decode(&request(5, 1, b"")).unwrap().power_off);
        // A name is required for stop, restart, start and kill, and refused for list and reset.
        assert_eq!(Request::decode(&request(3, 0, b"")), None);
        assert_eq!(Request::decode(&request(1, 0, b"x")), None);
        // Flags only on reset, and only bit 0.
        assert_eq!(Request::decode(&request(2, 1, b"x")), None);
        assert_eq!(Request::decode(&request(5, 2, b"")), None);
        // Unknown op, wrong size, wrong magic, bytes after the name, a name with a space.
        assert_eq!(Request::decode(&request(6, 0, b"")), None);
        assert_eq!(Request::decode(&request(6, 0, b"dwc3d")).map(|r| r.op), Some(Op::Kill));
        assert_eq!(Request::decode(&request(7, 0, b"dwc3d")), None);
        assert_eq!(Request::decode(&request(8, 0, b"")).map(|r| r.op), Some(Op::Memory));
        assert_eq!(Request::decode(&request(8, 0, b"fsd")), None);
        assert_eq!(Request::decode(&request(9, 0, b"")), None);
        assert_eq!(Request::decode(&request(1, 0, b"")[..63]), None);
        let mut magic = request(1, 0, b"");
        magic[0] = b'X';
        assert_eq!(Request::decode(&magic), None);
        let mut trailing = request(2, 0, b"a");
        trailing[20] = b'b';
        assert_eq!(Request::decode(&trailing), None);
        assert_eq!(Request::decode(&request(2, 0, b"a b")), None);
        let mut reserved = request(1, 0, b"");
        reserved[12] = 1;
        assert_eq!(Request::decode(&reserved), None);
        // A full 48-byte name has no terminator.
        assert_eq!(Request::decode(&request(2, 0, &[b'n'; NAME_BYTES])).map(|r| r.name.len()), Some(NAME_BYTES));
    }

    #[test]
    fn records_encode_at_fixed_places() {
        let record = Record { status: 0, last: false, kind: 1, state: STATE_STOPPED, shipped: true, number: 7, pid: 42,
            starts: 3, code: Some(-9), name: String::from("service-check") };
        let b = record.encode();
        assert_eq!(&b[..4], REPLY);
        assert_eq!((b[8], b[9], b[10], b[11]), (1, 1, STATE_STOPPED, 1));
        assert_eq!(u32::from_le_bytes(b[12..16].try_into().unwrap()), 7);
        assert_eq!(u64::from_le_bytes(b[16..24].try_into().unwrap()), 42);
        assert_eq!(u64::from_le_bytes(b[24..32].try_into().unwrap()), 3);
        assert_eq!(i64::from_le_bytes(b[32..40].try_into().unwrap()), -9);
        assert_eq!(&b[40..53], b"service-check");
        assert!(b[53..].iter().all(|&x| x == 0));
        let done = Record::done(STATUS_AMBIGUOUS).encode();
        assert_eq!((i32::from_le_bytes(done[4..8].try_into().unwrap()), done[8]), (STATUS_AMBIGUOUS, 2));
        assert_eq!(i64::from_le_bytes(done[32..40].try_into().unwrap()), i64::MIN);
    }
}
