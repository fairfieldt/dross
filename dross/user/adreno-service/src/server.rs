//! What each renderer connection may do, independent of the hardware: adrenod runs this over the real owner, the
//! tests over a fake one. Every request is answered from here; the backend only does what has been checked.
use crate::wire::{Bo, EBUSY, EINVAL, ENODEV, ENOENT, EOVERFLOW, Ib, Info, Reply, Request};
use alloc::collections::BTreeMap;

/// Most connections at once: the window server, the launcher's GPU apps, a check.
pub const MAX_CONNECTIONS: usize = 16;

/// The GPU, as the server drives it. `submit` returns only after the GPU's fence for that work, or fails; a
/// failure that leaves the GPU's state unknown must return `ENODEV`, and the server then quarantines it.
pub trait Backend {
    /// What a client maps to reach a buffer (adrenod: a Memory handle).
    type Memory;
    fn info(&self) -> Info;
    fn allocate(&mut self, bytes: u64, readonly: bool) -> Result<(Bo, Self::Memory), i32>;
    /// The buffer is no longer named by any submission; its storage may be reused.
    fn retire(&mut self, id: u32) -> Result<(), i32>;
    fn submit(&mut self, ibs: &[Ib]) -> Result<(), i32>;
    fn timestamp(&mut self) -> Result<u64, i32>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ConnectionId(pub u32);

#[derive(Default)]
struct Connection {
    /// Live buffers this connection allocated, and their sizes.
    buffers: BTreeMap<u32, u64>,
}

pub struct Server<B: Backend> {
    pub backend: B,
    connections: BTreeMap<ConnectionId, Connection>,
    next: u32,
    receipt: u32,
    /// Set when the GPU's state became unknown: every request fails with `ENODEV` until `recovered`.
    lost: bool,
}

impl<B: Backend> Server<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, connections: BTreeMap::new(), next: 1, receipt: 0, lost: false }
    }

    pub fn lost(&self) -> bool {
        self.lost
    }

    pub fn connections(&self) -> usize {
        self.connections.len()
    }

    /// A new connection, unless the GPU is lost or the limit is reached.
    pub fn open(&mut self) -> Result<ConnectionId, i32> {
        if self.lost {
            return Err(ENODEV);
        }
        if self.connections.len() >= MAX_CONNECTIONS {
            return Err(EBUSY);
        }
        let id = ConnectionId(self.next);
        self.next = self.next.checked_add(1).ok_or(EOVERFLOW)?;
        self.connections.insert(id, Connection::default());
        Ok(id)
    }

    /// The connection closed: nothing of it is in flight (submissions are synchronous), so its buffers retire now.
    pub fn close(&mut self, id: ConnectionId) {
        if let Some(connection) = self.connections.remove(&id) {
            for buffer in connection.buffers.keys() {
                // A lost GPU keeps everything until it is reset; the owner reclaims it then.
                if !self.lost {
                    let _ = self.backend.retire(*buffer);
                }
            }
        }
    }

    /// The owner reset the GPU after a loss: old connections are gone (their programs saw `ENODEV`), new ones may
    /// open. Call only once no connection from before remains.
    pub fn recovered(&mut self) {
        debug_assert!(self.connections.is_empty());
        self.lost = false;
    }

    /// Answers one request from `id`; a `Bo` reply comes with the buffer's Memory.
    pub fn handle(&mut self, id: ConnectionId, request: &Request) -> (Reply, Option<B::Memory>) {
        if self.lost {
            return (Reply::Error(ENODEV), None);
        }
        let Some(connection) = self.connections.get_mut(&id) else {
            return (Reply::Error(ENODEV), None);
        };
        let info = self.backend.info();
        match request {
            Request::Status => (Reply::Done, None),
            Request::Query => (Reply::Info(info), None),
            Request::BoAlloc { bytes, readonly } => {
                if *bytes == 0 || *bytes > info.heap_bytes {
                    return (Reply::Error(EINVAL), None);
                }
                match self.backend.allocate(*bytes, *readonly) {
                    Ok((bo, memory)) => {
                        connection.buffers.insert(bo.id, bo.bytes);
                        (Reply::Bo(bo), Some(memory))
                    }
                    Err(errno) => self.fail(errno),
                }
            }
            Request::BoRetire { id } => {
                if connection.buffers.remove(id).is_none() {
                    return (Reply::Error(ENOENT), None);
                }
                match self.backend.retire(*id) {
                    Ok(()) => (Reply::Done, None),
                    Err(errno) => self.fail(errno),
                }
            }
            Request::Submit { ibs } => {
                // Each indirect buffer lies inside a live buffer of this connection: no other's, none retired.
                let inside = ibs.iter().all(|ib| {
                    connection.buffers.get(&ib.bo).is_some_and(|&bytes| {
                        ib.words != 0
                            && ib.offset % 4 == 0
                            && u64::from(ib.offset) + u64::from(ib.words) * 4 <= bytes
                    })
                });
                if ibs.is_empty() || !inside {
                    return (Reply::Error(EINVAL), None);
                }
                let Some(next) = self.receipt.checked_add(1) else {
                    return (Reply::Error(EOVERFLOW), None);
                };
                match self.backend.submit(ibs) {
                    Ok(()) => {
                        self.receipt = next;
                        (Reply::Receipt(next), None)
                    }
                    Err(errno) => self.fail(errno),
                }
            }
            Request::Timestamp => match self.backend.timestamp() {
                Ok(t) => (Reply::Timestamp(t), None),
                Err(errno) => self.fail(errno),
            },
        }
    }

    fn fail(&mut self, errno: i32) -> (Reply, Option<B::Memory>) {
        if errno == ENODEV {
            self.lost = true;
        }
        (Reply::Error(errno), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{ENOMEM, ETIMEDOUT};
    use alloc::{collections::BTreeSet, vec, vec::Vec};

    /// A GPU that keeps a list of what it was asked to do.
    #[derive(Default)]
    struct Fake {
        next_id: u32,
        next_iova: u64,
        live: BTreeSet<u32>,
        retired: Vec<u32>,
        submitted: Vec<Vec<Ib>>,
        fail_next_submit: Option<i32>,
    }

    impl Backend for Fake {
        type Memory = u32;
        fn info(&self) -> Info {
            Info { heap_bytes: 1 << 20, va_start: 0x200_0000, va_bytes: 1 << 20, gpu_id: 630, ..Info::default() }
        }
        fn allocate(&mut self, bytes: u64, _: bool) -> Result<(Bo, u32), i32> {
            let bytes = (bytes + 4095) & !4095;
            if self.next_iova + bytes > 1 << 20 {
                return Err(ENOMEM);
            }
            self.next_id += 1;
            let bo = Bo { id: self.next_id, bytes, iova: 0x200_0000 + self.next_iova };
            self.next_iova += bytes;
            self.live.insert(bo.id);
            Ok((bo, 1000 + bo.id))
        }
        fn retire(&mut self, id: u32) -> Result<(), i32> {
            assert!(self.live.remove(&id), "retire of a buffer that isn't live");
            self.retired.push(id);
            Ok(())
        }
        fn submit(&mut self, ibs: &[Ib]) -> Result<(), i32> {
            if let Some(errno) = self.fail_next_submit.take() {
                return Err(errno);
            }
            for ib in ibs {
                assert!(self.live.contains(&ib.bo), "submission names a dead buffer");
            }
            self.submitted.push(ibs.to_vec());
            Ok(())
        }
        fn timestamp(&mut self) -> Result<u64, i32> {
            Ok(42)
        }
    }

    fn alloc(server: &mut Server<Fake>, c: ConnectionId, bytes: u64) -> Bo {
        match server.handle(c, &Request::BoAlloc { bytes, readonly: false }) {
            (Reply::Bo(bo), Some(memory)) => {
                assert_eq!(memory, 1000 + bo.id);
                bo
            }
            other => panic!("{other:?}"),
        }
    }

    fn submit(bo: u32, offset: u32, words: u32) -> Request {
        Request::Submit { ibs: vec![Ib { bo, offset, words }] }
    }

    #[test]
    fn a_connection_submits_only_inside_its_own_live_buffers() {
        let mut s = Server::new(Fake::default());
        let (a, b) = (s.open().unwrap(), s.open().unwrap());
        let mine = alloc(&mut s, a, 5000);
        let theirs = alloc(&mut s, b, 4096);
        assert_eq!(mine.bytes, 8192);
        assert_eq!(s.handle(a, &submit(mine.id, 0, 2048)).0, Reply::Receipt(1));
        assert_eq!(s.handle(b, &submit(theirs.id, 4092, 1)).0, Reply::Receipt(2));
        for bad in [
            submit(theirs.id, 0, 4),     // another connection's buffer
            submit(mine.id, 0, 2049),    // past the end
            submit(mine.id, 8188, 2),    // past the end from inside
            submit(mine.id, 2, 1),       // not dword-aligned
            submit(mine.id, 0, 0),       // no words
            submit(77, 0, 1),            // no such buffer
        ] {
            assert_eq!(s.handle(a, &bad).0, Reply::Error(EINVAL), "{bad:?}");
        }
        assert_eq!(s.backend.submitted.len(), 2, "nothing refused reached the GPU");
        assert_eq!(s.handle(a, &Request::BoRetire { id: theirs.id }).0, Reply::Error(ENOENT));
        assert_eq!(s.handle(a, &Request::BoRetire { id: mine.id }).0, Reply::Done);
        assert_eq!(s.handle(a, &submit(mine.id, 0, 1)).0, Reply::Error(EINVAL), "retired");
        assert_eq!(s.handle(a, &Request::BoRetire { id: mine.id }).0, Reply::Error(ENOENT), "twice");
    }

    #[test]
    fn closing_retires_everything_the_connection_had() {
        let mut s = Server::new(Fake::default());
        let (a, b) = (s.open().unwrap(), s.open().unwrap());
        let one = alloc(&mut s, a, 4096);
        let two = alloc(&mut s, a, 4096);
        let kept = alloc(&mut s, b, 4096);
        s.handle(a, &Request::BoRetire { id: one.id });
        s.close(a);
        assert_eq!(s.backend.retired, vec![one.id, two.id]);
        assert!(s.backend.live.contains(&kept.id));
        assert_eq!(s.handle(a, &Request::Status).0, Reply::Error(ENODEV), "a closed connection");
        assert_eq!(s.connections(), 1);
    }

    #[test]
    fn a_gpu_loss_fails_every_connection_until_recovered() {
        let mut s = Server::new(Fake::default());
        let (a, b) = (s.open().unwrap(), s.open().unwrap());
        let bo = alloc(&mut s, a, 4096);
        s.backend.fail_next_submit = Some(ENODEV);
        assert_eq!(s.handle(a, &submit(bo.id, 0, 1)).0, Reply::Error(ENODEV));
        assert!(s.lost());
        assert_eq!(s.handle(b, &Request::Query).0, Reply::Error(ENODEV));
        assert_eq!(s.open(), Err(ENODEV));
        s.close(a);
        s.close(b);
        assert!(s.backend.retired.is_empty(), "nothing retires on a lost GPU");
        s.recovered();
        let c = s.open().unwrap();
        assert_eq!(s.handle(c, &Request::Timestamp).0, Reply::Timestamp(42));
    }

    #[test]
    fn other_failures_are_returned_without_losing_the_gpu() {
        let mut s = Server::new(Fake::default());
        let a = s.open().unwrap();
        let bo = alloc(&mut s, a, 4096);
        s.backend.fail_next_submit = Some(ETIMEDOUT);
        assert_eq!(s.handle(a, &submit(bo.id, 0, 1)).0, Reply::Error(ETIMEDOUT));
        assert!(!s.lost());
        assert_eq!(s.handle(a, &Request::BoAlloc { bytes: 2 << 20, readonly: false }).0, Reply::Error(EINVAL));
        assert_eq!(s.handle(a, &Request::BoAlloc { bytes: 1 << 20, readonly: false }).0, Reply::Error(ENOMEM));
        assert_eq!(s.handle(a, &submit(bo.id, 0, 1)).0, Reply::Receipt(1), "receipts count finished work only");
    }

    #[test]
    fn connections_are_bounded() {
        let mut s = Server::new(Fake::default());
        let open: Vec<_> = (0..MAX_CONNECTIONS).map(|_| s.open().unwrap()).collect();
        assert_eq!(s.open(), Err(EBUSY));
        s.close(open[3]);
        assert!(s.open().is_ok());
    }
}
