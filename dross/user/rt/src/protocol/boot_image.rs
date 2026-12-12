//! Files in the booted image, paged on demand: the one backing store for read-only files that come with the image
//! but needn't be in memory from the start (boot-image, user/boot-slots/src/bin/boot-image.rs).
//!
//! An image can carry files its loader never loads. The Sony VAIO's boot.bin is a tar archive. GRUB loads two of its
//! members, `kernel` and `bundle`. Members named `paged/NAME` follow them, and GRUB never reads those
//! (i586/build-graph.py). boot-image finds those members in the slot that was booted. It serves each one as a memory
//! object of its own (MEM_CREATE_PAGED). A page of that memory is read from the disk the first time anything touches
//! it. Until then the file costs no memory, and afterwards only the 1 MiB clusters that were touched.
//!
//! # Wire
//!
//! A request is `BIQ1`, the operation (u32: GET 1, LIST 2), an id (u64) and a name (for LIST, a prefix). Names are
//! what follows `paged/`, such as `fonts/NotoSerif-Regular.ttf`. The reply is `BIP1`, the id, a status (i32: 0, or a
//! native Error such as NotFound), the length (u64: the file's bytes for GET, the names' bytes for LIST), then for
//! LIST the names, one to a line. A GET's reply carries one handle: the file's memory, whole pages (the file's bytes,
//! then zeros), with READ | MAP | DUPLICATE | TRANSFER and never WRITE. Every GET of one name gets that same memory.
//! INFO (3, no name) answers with the length set to where the image it serves starts on its volume, in bytes (its
//! file's first cluster), or 0 if it serves none: boot-update asks before an install removes a slot's file.
//!
//! # The pager's contract
//!
//! The vaio-reclaim lane depends on this part:
//! - The bytes of a file never change while the system runs. The booted image's clusters are not written until the
//!   next start: boot-update refuses an install that would remove them (a second install before a restart).
//! - The kernel may drop any clean page of these objects at any time. boot-image answers every fault (`u64 id,
//!   u64 cluster` on its pager channel) by reading the whole cluster from the disk again and supplying it in one
//!   MEM_SUPPLY. It keeps no record of what it has supplied, so a cluster asked for twice is read twice.
//! - A disk error answers the cluster with MEM_SUPPLY failed. The faulting thread fails, and the next fault asks
//!   again.
//! - If boot-image ends, its pager channel closes and every fault on its memory fails (pager_gone). init restarts it,
//!   and clients must GET their files again. Its memory is not handed to the next run.
//!
//! Where an image has no paged members (an image built before them, or a platform whose loader can't skip
//! members), boot-image lists nothing and every GET is NotFound. Clients keep a resident fallback for what they must
//! have, as oscar-resourced keeps NotoSans Regular and Bold and NotoSansMono in the bundle.
use alloc::{string::String, vec::Vec};

use crate::deadline::Deadline;
use crate::Handle;
use crate::owned::{self, Message, OwnedHandle, Untyped};
use dross_abi::Error;

/// What boot-image's clients name it in their graphs.
pub const SERVICE: &str = "boot-image";
pub const REQUEST: &[u8; 4] = b"BIQ1";
pub const REPLY: &[u8; 4] = b"BIP1";
pub const GET: u32 = 1;
pub const LIST: u32 = 2;
pub const INFO: u32 = 3;
/// Where a paged member's name starts in the image: `paged/NAME`.
pub const MEMBER_PREFIX: &str = "paged/";
/// The longest name. Names are printable ASCII without spaces.
pub const MAX_NAME: usize = 255;
/// Room for a reply's names.
pub const MAX_LIST: usize = 32 * 1024;
/// The rights a file's memory goes out with.
pub const FILE_RIGHTS: u32 =
    dross_abi::rights::READ | dross_abi::rights::MAP | dross_abi::rights::DUPLICATE | dross_abi::rights::TRANSFER;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: u32,
    pub id: u64,
    pub name: String,
}
impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&REQUEST[..]);
        out.extend_from_slice(&self.op.to_le_bytes());
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != REQUEST || bytes.len() < 16 || bytes.len() - 16 > MAX_NAME {
            return None;
        }
        let op = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        let name = &bytes[16..];
        if !matches!(op, GET | LIST | INFO) || !name.iter().all(|b| (0x21..0x7f).contains(b)) || (op == GET && name.is_empty()) {
            return None;
        }
        let id = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
        Some(Self { op, id, name: String::from_utf8_lossy(name).into_owned() })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: u64,
    pub status: i32,
    pub length: u64,
    /// For LIST: the names, one to a line.
    pub names: Vec<u8>,
}
impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::from(&REPLY[..]);
        out.extend_from_slice(&self.id.to_le_bytes());
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(&self.length.to_le_bytes());
        out.extend_from_slice(&self.names);
        out
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.get(..4)? != REPLY || bytes.len() < 24 || bytes.len() - 24 > MAX_LIST {
            return None;
        }
        Some(Self {
            id: u64::from_le_bytes(bytes[4..12].try_into().ok()?),
            status: i32::from_le_bytes(bytes[12..16].try_into().ok()?),
            length: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            names: bytes[24..].to_vec(),
        })
    }
}

/// A client: one request at a time on a channel to boot-image.
pub struct Client {
    channel: OwnedHandle<Untyped>,
    next: u64,
}
impl Client {
    pub fn new(channel: OwnedHandle<Untyped>) -> Self {
        Self { channel, next: 1 }
    }

    fn ask(&mut self, op: u32, name: &str, deadline: Deadline) -> Result<(Reply, Message), Error> {
        let id = self.next;
        self.next += 1;
        let request = Message::try_from_bytes(&Request { op, id, name: String::from(name) }.encode())?;
        owned::try_send(self.channel.as_handle(), request).map_err(|e| e.error)?;
        loop {
            let message = owned::receive(self.channel.as_handle(), deadline)?;
            let reply = Reply::decode(message.bytes()).ok_or(Error::InvalidArgs)?;
            // An answer to a request given up on before: skip it.
            if reply.id != id {
                continue;
            }
            if reply.status != 0 {
                return Err(Error::from_status(i64::from(reply.status)).unwrap_or(Error::Io));
            }
            return Ok((reply, message));
        }
    }

    /// The file `name`: its memory and its length in bytes.
    pub fn get(&mut self, name: &str, deadline: Deadline) -> Result<(OwnedHandle<Untyped>, u64), Error> {
        let (reply, mut message) = self.ask(GET, name, deadline)?;
        let memory = message.take_handle(0).ok_or(Error::InvalidArgs)?;
        Ok((memory, reply.length))
    }

    /// Where the image served starts on its volume, in bytes; 0 if none is.
    pub fn info(&mut self, deadline: Deadline) -> Result<u64, Error> {
        self.ask(INFO, "", deadline).map(|(reply, _)| reply.length)
    }

    /// The names that start with `prefix`.
    pub fn list(&mut self, prefix: &str, deadline: Deadline) -> Result<Vec<String>, Error> {
        let (reply, _) = self.ask(LIST, prefix, deadline)?;
        names(&reply)
    }

    /// The channel, for a client that waits for `list_ask`'s answer with others (sys::channel_bind).
    pub fn handle(&self) -> Handle {
        self.channel.as_handle().as_raw()
    }

    /// LIST without waiting for the answer, which `list_answer` takes once it has come: for a client that must serve
    /// its own clients meanwhile, since boot-image answers once it has read the image's index, after the disk's
    /// driver and filedisk are up. Returns the request's id.
    pub fn list_ask(&mut self, prefix: &str) -> Result<u64, Error> {
        let id = self.next;
        self.next += 1;
        let request = Message::try_from_bytes(&Request { op: LIST, id, name: String::from(prefix) }.encode())?;
        owned::try_send(self.channel.as_handle(), request).map_err(|e| e.error)?;
        Ok(id)
    }

    /// The names `list_ask`'s request `id` asked for, if the answer has come; None until it has.
    pub fn list_answer(&mut self, id: u64) -> Option<Result<Vec<String>, Error>> {
        loop {
            let message = match owned::receive(self.channel.as_handle(), Deadline::IMMEDIATE) {
                Ok(message) => message,
                Err(Error::ShouldWait | Error::TimedOut) => return None,
                Err(error) => return Some(Err(error)),
            };
            let Some(reply) = Reply::decode(message.bytes()) else { return Some(Err(Error::InvalidArgs)) };
            if reply.id != id {
                continue;
            }
            if reply.status != 0 {
                return Some(Err(Error::from_status(i64::from(reply.status)).unwrap_or(Error::Io)));
            }
            return Some(names(&reply));
        }
    }
}

/// A LIST answer's names.
fn names(reply: &Reply) -> Result<Vec<String>, Error> {
    let names = core::str::from_utf8(&reply.names).map_err(|_| Error::InvalidArgs)?;
    Ok(names.lines().filter(|name| !name.is_empty()).map(String::from).collect())
}
