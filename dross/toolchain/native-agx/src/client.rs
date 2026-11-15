use crate::{Error, Result, descriptors::Buffers};
use apple_agx_service::wire::{self, Encoded, Hello, Reply, Request, RequestPacket};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(crate) struct Received<M> {
    pub bytes: Vec<u8>,
    pub memory: Option<M>,
}

/// Each exchange must own a fresh reply endpoint. Sharing the main send
/// capability does not serialize completion waits with signal requests.
pub(crate) trait Transport: Send + Sync {
    type Memory: Send + Sync;
    fn exchange(&self, packet: &Encoded, deadline_ns: u64) -> Result<Received<Self::Memory>>;
    /// As `exchange`, transferring a duplicate of the raw Memory handle `import`
    /// after the reply channel (a BoImport).
    fn exchange_import(
        &self,
        _packet: &Encoded,
        _import: u32,
        _deadline_ns: u64,
    ) -> Result<Received<Self::Memory>> {
        Err(Error::UNSUPPORTED)
    }
    fn memory_size(&self, memory: &Self::Memory) -> Result<u64>;
    fn clock(&self) -> u64;
    /// Whether the owner's end of the connection is closed: the owner closed it once the realm had retired, or the
    /// owner's process has gone. A timeout or a malformed reply is not this. Never waits.
    fn peer_closed(&self) -> bool {
        false
    }
}

const RPC_MARGIN_NS: u64 = 1_000_000_000;

pub(crate) struct Connection<T: Transport> {
    transport: T,
    next_request: AtomicU64,
    lost: AtomicBool,
    pub identity: Hello,
    pub buffers: Mutex<Buffers<T::Memory>>,
}

fn codec(_: wire::Error) -> Error {
    Error::PROTOCOL
}

fn exchange<T: Transport>(
    transport: &T,
    next: &AtomicU64,
    request: Request,
    deadline_limit: Option<u64>,
    import: Option<u32>,
) -> Result<(Reply, Option<T::Memory>)> {
    let request_id = next
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Error::OVERFLOW)?;
    let op = request.op();
    let deadline = match &request {
        Request::SyncWait {
            absolute_timeout_ns,
            ..
        } if *absolute_timeout_ns > 0 => (*absolute_timeout_ns as u64)
            .saturating_add(RPC_MARGIN_NS)
            .max(transport.clock().saturating_add(RPC_MARGIN_NS)),
        _ => transport.clock().saturating_add(RPC_MARGIN_NS),
    };
    // A caller's own deadline (a final close's) stands for the request, rather than one RPC margin from now.
    let deadline = deadline_limit.unwrap_or(deadline);
    if deadline <= transport.clock() {
        return Err(Error::NO_DEVICE);
    }
    let packet = wire::encode_request(&RequestPacket {
        request_id,
        request,
    })
    .map_err(crate::input_error)?;
    let received = match import {
        Some(memory) => transport.exchange_import(&packet, memory, deadline)?,
        None => transport.exchange(&packet, deadline)?,
    };
    let header = wire::Header::decode(&received.bytes).map_err(codec)?;
    if header.attachment_count() != usize::from(received.memory.is_some()) {
        return Err(Error::PROTOCOL);
    }
    let reply = wire::decode_reply(&received.bytes).map_err(codec)?;
    if reply.request_id != request_id || reply.op != op {
        return Err(Error::PROTOCOL);
    }
    let result = reply.result.map_err(|errno| {
        if (-4095..=-1).contains(&errno) {
            Error(-errno)
        } else {
            Error::PROTOCOL
        }
    })?;
    Ok((result, received.memory))
}

impl<T: Transport> Connection<T> {
    pub fn admit(transport: T) -> Result<Self> {
        let next_request = AtomicU64::new(1);
        let (reply, memory) = exchange(&transport, &next_request, Request::Hello, None, None)?;
        let Reply::Hello(identity) = reply else {
            return Err(Error::PROTOCOL);
        };
        if memory.is_some() {
            return Err(Error::PROTOCOL);
        }
        identity.require_mesa_contract().map_err(codec)?;
        if identity.compatible.is_empty()
            || identity.major > i32::MAX as u32
            || identity.minor > i32::MAX as u32
            || identity.patch > i32::MAX as u32
            || [
                &identity.name,
                &identity.date,
                &identity.description,
                &identity.compatible,
            ]
            .iter()
            .any(|text| text.as_bytes().contains(&0))
        {
            return Err(Error::PROTOCOL);
        }
        Ok(Self {
            transport,
            next_request,
            identity,
            lost: AtomicBool::new(false),
            buffers: Mutex::new(Buffers::default()),
        })
    }

    pub fn request(&self, request: Request) -> Result<Reply> {
        self.observe(self.request_inner(request, None))
    }

    pub fn request_before(&self, request: Request, deadline: u64) -> Result<Reply> {
        self.observe(self.request_inner(request, Some(deadline)))
    }

    pub fn clock(&self) -> u64 {
        self.transport.clock()
    }

    pub fn live(&self) -> Result<()> {
        if self.lost.load(Ordering::Acquire) {
            Err(Error::NO_DEVICE)
        } else {
            Ok(())
        }
    }

    pub fn poison(&self) {
        self.lost.store(true, Ordering::Release);
    }

    /// The owner's end is closed (`Transport::peer_closed`).
    pub fn owner_gone(&self) -> bool {
        self.transport.peer_closed()
    }

    fn request_inner(&self, request: Request, deadline: Option<u64>) -> Result<Reply> {
        if matches!(request, Request::Hello | Request::BoMap { .. }) {
            return Err(Error::INVALID);
        }
        let expected_bo = match &request {
            Request::BoCreate { size, .. } => Some(*size),
            _ => None,
        };
        let closing_bo = match &request {
            Request::BoClose { bo } => Some(*bo),
            _ => None,
        };
        let params_size = match &request {
            Request::GetParams { size } => Some(*size),
            _ => None,
        };
        let query_count = match &request {
            Request::SyncQuery { handles, .. } => Some(handles.len()),
            _ => None,
        };
        let wait_count = match &request {
            Request::SyncWait { points, .. } => Some(points.len()),
            _ => None,
        };
        let required_sync_cap = matches!(
            &request,
            Request::GetCap {
                capability: 0x13 | 0x14
            }
        );
        let (reply, memory) = self.exchange_before(request, deadline)?;
        if memory.is_some() {
            return Err(Error::PROTOCOL);
        }
        if required_sync_cap && reply != Reply::Cap(1) {
            return Err(Error::PROTOCOL);
        }
        if matches!(
            reply,
            Reply::VmCreated(0)
                | Reply::ObjectBound(0)
                | Reply::QueueCreated(0)
                | Reply::SyncCreated(0)
        ) {
            return Err(Error::PROTOCOL);
        }
        if let Some(requested) = expected_bo {
            let Reply::BoCreated { bo, size } = reply else {
                return Err(Error::PROTOCOL);
            };
            let rounded = requested
                .checked_add(16383)
                .map(|size| size & !16383)
                .ok_or(Error::OVERFLOW)?;
            if size != rounded {
                return Err(Error::PROTOCOL);
            }
            self.buffers.lock().unwrap().publish(bo, size)?;
            return Ok(Reply::BoCreated { bo, size });
        }
        if let Some(bo) = closing_bo {
            if reply != Reply::Empty {
                return Err(Error::PROTOCOL);
            }
            self.buffers.lock().unwrap().close(bo)?;
        }
        if let Some(size) = params_size {
            let Reply::Params {
                reported_size,
                bytes,
            } = &reply
            else {
                return Err(Error::PROTOCOL);
            };
            if bytes.len() != size.min(*reported_size) as usize {
                return Err(Error::PROTOCOL);
            }
        }
        if let Some(count) = query_count {
            let Reply::Query(values) = &reply else {
                return Err(Error::PROTOCOL);
            };
            if values.len() != count {
                return Err(Error::PROTOCOL);
            }
        }
        if let Some(count) = wait_count {
            let Reply::Wait { first_signaled } = &reply else {
                return Err(Error::PROTOCOL);
            };
            if *first_signaled as usize >= count {
                return Err(Error::PROTOCOL);
            }
        }
        Ok(reply)
    }

    pub fn map_cookie(&self, bo: u32) -> Result<u64> {
        self.observe(self.map_cookie_inner(bo))
    }

    fn map_cookie_inner(&self, bo: u32) -> Result<u64> {
        if self.lost.load(Ordering::Acquire) {
            return Err(Error::NO_DEVICE);
        }
        if let Some((cookie, _)) = self.buffers.lock().unwrap().memory(bo)? {
            return Ok(cookie);
        }
        let expected = self.buffers.lock().unwrap().size(bo)?;
        let (reply, memory) = self.exchange(Request::BoMap { bo })?;
        let Reply::BoMap { size } = reply else {
            return Err(Error::PROTOCOL);
        };
        let memory = memory.ok_or(Error::PROTOCOL)?;
        if size != expected || self.transport.memory_size(&memory)? != expected {
            return Err(Error::PROTOCOL);
        }
        self.buffers
            .lock()
            .unwrap()
            .authorize(bo, size, Arc::new(memory))
    }

    fn exchange(&self, request: Request) -> Result<(Reply, Option<T::Memory>)> {
        self.exchange_before(request, None)
    }

    fn exchange_before(
        &self,
        request: Request,
        deadline: Option<u64>,
    ) -> Result<(Reply, Option<T::Memory>)> {
        if self.lost.load(Ordering::Acquire) {
            return Err(Error::NO_DEVICE);
        }
        self.observe(exchange(
            &self.transport,
            &self.next_request,
            request,
            deadline,
            None,
        ))
    }

    /// A BO over `size` bytes of the caller's Memory `memory` from `offset`,
    /// which the owner pins. The caller keeps its own handle and mapping.
    pub fn import(&self, memory: u32, offset: u64, size: u64, flags: u32, vm: u32) -> Result<u32> {
        if self.lost.load(Ordering::Acquire) {
            return Err(Error::NO_DEVICE);
        }
        let (reply, attachment) = self.observe(exchange(
            &self.transport,
            &self.next_request,
            Request::BoImport {
                offset,
                size,
                flags,
                vm,
            },
            None,
            Some(memory),
        ))?;
        let Reply::BoCreated { bo, size: created } = reply else {
            return Err(Error::PROTOCOL);
        };
        if attachment.is_some() || created != size {
            return Err(Error::PROTOCOL);
        }
        self.buffers.lock().unwrap().publish(bo, size)?;
        Ok(bo)
    }

    fn observe<U>(&self, result: Result<U>) -> Result<U> {
        if matches!(result, Err(Error::PROTOCOL | Error::NO_DEVICE)) {
            self.lost.store(true, Ordering::Release);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Owner {
        calls: AtomicUsize,
        corrupt_id: bool,
        grant_size: u64,
    }
    impl Transport for Owner {
        type Memory = u64;
        fn clock(&self) -> u64 {
            0
        }
        fn memory_size(&self, memory: &u64) -> Result<u64> {
            Ok(*memory)
        }
        fn exchange(&self, packet: &Encoded, _: u64) -> Result<Received<u64>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let channel = packet.channel_bytes().unwrap();
            let request = wire::decode_request(
                &channel,
                packet.header.body_memory.then_some(packet.body.as_slice()),
            )
            .unwrap();
            let (reply, memory) = match request.request {
                Request::Hello => (
                    Reply::Hello(Hello {
                        uapi_sha256: wire::MESA_UAPI_SHA256,
                        features: wire::REQUIRED_MESA_FEATURES,
                        major: 1,
                        minor: 0,
                        patch: 0,
                        name: "asahi".into(),
                        date: "test".into(),
                        description: "CPU fixture".into(),
                        compatible: "test,agx".into(),
                    }),
                    None,
                ),
                Request::BoCreate { .. } => (Reply::BoCreated { bo: 7, size: 16384 }, None),
                Request::BoMap { .. } => (Reply::BoMap { size: 16384 }, Some(self.grant_size)),
                _ => return Err(Error::UNSUPPORTED),
            };
            let reply = wire::encode_reply(&wire::ReplyPacket {
                request_id: request.request_id + u64::from(self.corrupt_id),
                op: packet.header.op,
                result: Ok(reply),
            })
            .unwrap();
            Ok(Received {
                bytes: reply.channel_bytes().unwrap(),
                memory,
            })
        }
    }

    #[test]
    fn admission_uses_owner_reply_and_correlates_request_ids() {
        assert!(
            Connection::admit(Owner {
                calls: AtomicUsize::new(0),
                corrupt_id: true,
                grant_size: 16384
            })
            .is_err()
        );
        let connection = Connection::admit(Owner {
            calls: AtomicUsize::new(0),
            corrupt_id: false,
            grant_size: 16384,
        })
        .unwrap();
        assert_eq!(connection.identity.description, "CPU fixture");
        connection
            .request(Request::BoCreate {
                size: 16384,
                flags: 0,
                vm: 0,
            })
            .unwrap();
        let first = connection.map_cookie(7).unwrap();
        assert_eq!(connection.map_cookie(7).unwrap(), first);
        assert_eq!(connection.transport.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn only_exact_authorized_bo_memory_becomes_mappable() {
        let connection = Connection::admit(Owner {
            calls: AtomicUsize::new(0),
            corrupt_id: false,
            grant_size: 32768,
        })
        .unwrap();
        connection
            .request(Request::BoCreate {
                size: 16384,
                flags: 0,
                vm: 0,
            })
            .unwrap();
        assert_eq!(connection.map_cookie(7), Err(Error::PROTOCOL));
        assert!(
            connection
                .buffers
                .lock()
                .unwrap()
                .memory(7)
                .unwrap()
                .is_none()
        );
        assert_eq!(connection.map_cookie(7), Err(Error::NO_DEVICE));
    }

    fn identity() -> Hello {
        Hello {
            uapi_sha256: wire::MESA_UAPI_SHA256,
            features: wire::REQUIRED_MESA_FEATURES,
            major: 1,
            minor: 0,
            patch: 0,
            name: "asahi".into(),
            date: "test".into(),
            description: "CPU fixture".into(),
            compatible: "test,agx".into(),
        }
    }

    struct FailureOwner {
        mode: AtomicUsize,
        calls: AtomicUsize,
    }
    impl Transport for FailureOwner {
        type Memory = u64;
        fn clock(&self) -> u64 {
            0
        }
        fn memory_size(&self, memory: &u64) -> Result<u64> {
            Ok(*memory)
        }
        fn exchange(&self, packet: &Encoded, _: u64) -> Result<Received<u64>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let request = wire::decode_request(
                &packet.channel_bytes().unwrap(),
                packet.header.body_memory.then_some(packet.body.as_slice()),
            )
            .unwrap();
            let result = match request.request {
                Request::Hello => Ok(Reply::Hello(identity())),
                _ if self.mode.load(Ordering::SeqCst) == 2 => return Err(Error::NO_DEVICE),
                Request::SyncWait { .. } => Err(-62),
                Request::GetParams { .. } => Ok(Reply::Params {
                    reported_size: 16,
                    bytes: vec![0],
                }),
                Request::BoCreate { .. } => Err(-12),
                Request::GetTime => Ok(Reply::Time(77)),
                Request::GetCap { .. } => Ok(Reply::Cap(0)),
                _ => return Err(Error::UNSUPPORTED),
            };
            let reply = wire::encode_reply(&wire::ReplyPacket {
                request_id: request.request_id,
                op: packet.header.op,
                result,
            })
            .unwrap();
            Ok(Received {
                bytes: reply.channel_bytes().unwrap(),
                memory: None,
            })
        }
    }

    #[test]
    fn completed_deadline_keeps_connection_and_transport_loss_never_proves_completion() {
        let connection = Connection::admit(FailureOwner {
            mode: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        })
        .unwrap();
        assert_eq!(
            connection.request(Request::SyncWait {
                timeline: true,
                flags: 2,
                points: vec![wire::Point {
                    handle: 3,
                    value: 8
                }],
                absolute_timeout_ns: 100
            }),
            Err(Error(62))
        );
        assert_eq!(connection.request(Request::GetTime), Ok(Reply::Time(77)));
        connection
            .buffers
            .lock()
            .unwrap()
            .publish(9, 16384)
            .unwrap();
        let cookie = connection
            .buffers
            .lock()
            .unwrap()
            .authorize(9, 16384, Arc::new(16384))
            .unwrap();
        connection.transport.mode.store(2, Ordering::SeqCst);
        assert_eq!(connection.request(Request::GetTime), Err(Error::NO_DEVICE));
        let calls = connection.transport.calls.load(Ordering::SeqCst);
        assert_eq!(connection.request(Request::GetTime), Err(Error::NO_DEVICE));
        assert_eq!(connection.transport.calls.load(Ordering::SeqCst), calls);
        // Loss rejects new work; it is neither cancel nor a reason to discard
        // storage that an unknown owner job could still reference.
        assert_eq!(
            *connection
                .buffers
                .lock()
                .unwrap()
                .lookup(cookie, 16384)
                .unwrap()
                .1,
            16384
        );
    }

    #[test]
    fn allocation_failure_creates_no_bo_and_malformed_params_poison_connection() {
        let connection = Connection::admit(FailureOwner {
            mode: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        })
        .unwrap();
        assert_eq!(
            connection.request(Request::BoCreate {
                size: 256 << 20,
                flags: 0,
                vm: 0
            }),
            Err(Error::NO_MEMORY)
        );
        assert!(connection.buffers.lock().unwrap().size(7).is_err());
        assert_eq!(
            connection.request(Request::GetParams { size: 16 }),
            Err(Error::PROTOCOL)
        );
        assert_eq!(connection.request(Request::GetTime), Err(Error::NO_DEVICE));
    }

    #[test]
    fn unsupported_input_never_sends_and_does_not_lose_the_connection() {
        let connection = Connection::admit(FailureOwner {
            mode: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        })
        .unwrap();
        assert_eq!(
            connection.request(Request::QueueCreate {
                vm: 1,
                priority: 2,
                usc_base: 0
            }),
            Err(Error::UNSUPPORTED)
        );
        assert_eq!(connection.transport.calls.load(Ordering::SeqCst), 1);
        assert_eq!(connection.request(Request::GetTime), Ok(Reply::Time(77)));
    }

    #[test]
    fn actual_sync_capability_reply_must_agree_with_admission() {
        let connection = Connection::admit(FailureOwner {
            mode: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        })
        .unwrap();
        assert_eq!(
            connection.request(Request::GetCap { capability: 0x14 }),
            Err(Error::PROTOCOL)
        );
        assert_eq!(connection.request(Request::GetTime), Err(Error::NO_DEVICE));
    }

    struct ConcurrentOwner {
        state: Mutex<(bool, bool)>,
        ready: std::sync::Condvar,
        seen: Mutex<std::collections::BTreeSet<u64>>,
    }
    impl Transport for ConcurrentOwner {
        type Memory = u64;
        fn clock(&self) -> u64 {
            0
        }
        fn memory_size(&self, memory: &u64) -> Result<u64> {
            Ok(*memory)
        }
        fn exchange(&self, packet: &Encoded, _: u64) -> Result<Received<u64>> {
            assert!(self.seen.lock().unwrap().insert(packet.header.request_id));
            let request = wire::decode_request(
                &packet.channel_bytes().unwrap(),
                packet.header.body_memory.then_some(packet.body.as_slice()),
            )
            .unwrap();
            let reply = match request.request {
                Request::Hello => Reply::Hello(identity()),
                Request::SyncWait { .. } => {
                    let mut state = self.state.lock().unwrap();
                    state.0 = true;
                    self.ready.notify_all();
                    let (state, _) = self
                        .ready
                        .wait_timeout_while(state, std::time::Duration::from_secs(1), |state| {
                            !state.1
                        })
                        .unwrap();
                    if !state.1 {
                        return Err(Error::NO_DEVICE);
                    }
                    Reply::Wait { first_signaled: 0 }
                }
                Request::SyncSignal { .. } => {
                    self.state.lock().unwrap().1 = true;
                    self.ready.notify_all();
                    Reply::Empty
                }
                _ => return Err(Error::UNSUPPORTED),
            };
            let reply = wire::encode_reply(&wire::ReplyPacket {
                request_id: request.request_id,
                op: packet.header.op,
                result: Ok(reply),
            })
            .unwrap();
            Ok(Received {
                bytes: reply.channel_bytes().unwrap(),
                memory: None,
            })
        }
    }

    #[test]
    fn blocked_wait_leaves_same_connection_available_to_concurrent_signal() {
        let connection = Arc::new(
            Connection::admit(ConcurrentOwner {
                state: Mutex::new((false, false)),
                ready: std::sync::Condvar::new(),
                seen: Mutex::new(std::collections::BTreeSet::new()),
            })
            .unwrap(),
        );
        let waiting = connection.clone();
        let waiter = std::thread::spawn(move || {
            waiting.request(Request::SyncWait {
                timeline: true,
                flags: 2,
                points: vec![wire::Point {
                    handle: 3,
                    value: 8,
                }],
                absolute_timeout_ns: i64::MAX,
            })
        });
        let (state, timeout) = connection
            .transport
            .ready
            .wait_timeout_while(
                connection.transport.state.lock().unwrap(),
                std::time::Duration::from_secs(1),
                |state| !state.0,
            )
            .unwrap();
        assert!(!timeout.timed_out());
        drop(state);
        assert_eq!(
            connection.request(Request::SyncSignal {
                timeline: true,
                points: vec![wire::Point {
                    handle: 3,
                    value: 8
                }]
            }),
            Ok(Reply::Empty)
        );
        assert_eq!(
            waiter.join().unwrap(),
            Ok(Reply::Wait { first_signaled: 0 })
        );
        assert_eq!(connection.transport.seen.lock().unwrap().len(), 3);
    }
}
