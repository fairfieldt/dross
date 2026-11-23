//! Serial request/reply transport for deadline-framed native service channels.
//!
//! One client owns the endpoint and accepts only the matching reply. After a
//! failed receive or a malformed reply, the endpoint is retired. A submitted
//! request may already have taken effect, so the transport never resends it.

use super::{
    ProtocolError,
    frame::{Frame, Header, get32},
    schema::{KIND_REPLY, KIND_REQUEST},
};
use crate::{
    Error,
    deadline::Deadline,
    events::Events,
    owned::{self, BorrowedHandle, EventQueue, Message, OwnedHandle, Untyped},
};
use core::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpcError {
    /// The request did not enter the service channel.
    NotSent(Error),
    /// The request entered the channel, but its reply could not be read.
    OutcomeUnknown(Error),
    /// The reply cannot be used. The request may already have taken effect.
    InvalidReply(ProtocolError),
    /// The request could not be constructed.
    Protocol(ProtocolError),
    /// A well-formed failure status. Its meaning belongs to the service.
    Status(i32),
    Retired,
}

impl From<ProtocolError> for RpcError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

fn append(message: &mut Message, bytes: &[u8]) -> Result<(), ProtocolError> {
    message.try_extend_bytes(bytes).map_err(|e| {
        if e == Error::NoMemory {
            ProtocolError::Allocation
        } else {
            ProtocolError::Limit
        }
    })
}
fn frame_message(
    protocol: u32,
    kind: u16,
    ordinal: u32,
    id: u64,
    parts: &[&[u8]],
    handles: usize,
) -> Result<Message, ProtocolError> {
    let size = parts
        .iter()
        .try_fold(0usize, |n, b| n.checked_add(b.len()))
        .ok_or(ProtocolError::Limit)?;
    let header = Header::new(protocol, 1, kind, ordinal, id, size, handles)?;
    let mut bytes = [0; 32];
    header.encode(&mut bytes)?;
    let mut message = Message::try_from_bytes(&bytes).map_err(|_| ProtocolError::Allocation)?;
    for part in parts {
        append(&mut message, part)?;
    }
    Ok(message)
}
/// Build a status reply. Error replies have no trailing bytes or attachments.
pub fn reply_message(
    protocol: u32,
    ordinal: u32,
    id: u64,
    status: i32,
    payload: &[u8],
    handles: usize,
) -> Result<Message, ProtocolError> {
    if status > 0 || (status != 0 && (!payload.is_empty() || handles != 0)) {
        return Err(ProtocolError::Malformed);
    }
    frame_message(
        protocol,
        KIND_REPLY,
        ordinal,
        id,
        &[&status.to_le_bytes(), payload],
        handles,
    )
}
pub(crate) fn request_message(
    protocol: u32,
    ordinal: u32,
    id: u64,
    deadline: Deadline,
    parts: &[&[u8]],
    handles: usize,
) -> Result<Message, ProtocolError> {
    let size = parts
        .iter()
        .try_fold(8usize, |n, b| n.checked_add(b.len()))
        .ok_or(ProtocolError::Limit)?;
    let header = Header::new(protocol, 1, KIND_REQUEST, ordinal, id, size, handles)?;
    let mut bytes = [0; 32];
    header.encode(&mut bytes)?;
    let mut message = Message::try_from_bytes(&bytes).map_err(|_| ProtocolError::Allocation)?;
    append(&mut message, &deadline.as_monotonic_ns().to_le_bytes())?;
    for part in parts {
        append(&mut message, part)?;
    }
    Ok(message)
}

static NEXT_COOKIE: AtomicU64 = AtomicU64::new(1);
#[derive(Debug)]
pub(crate) struct Rpc {
    endpoint: Option<OwnedHandle>,
    protocol: u32,
    next: u64,
    cookie: u64,
    /// A request sent and not yet answered, from `begin`: its ordinal and id.
    outstanding: Option<(u32, u64)>,
}
// SAFETY: an Rpc is the only owner of its endpoint, and the kernel serializes channel operations. Its `&mut self`
// calls keep one reader; moving it to another thread doesn't add one.
unsafe impl Send for Rpc {}
impl Rpc {
    pub(crate) fn as_handle(&self) -> Option<BorrowedHandle<'_, Untyped>> {
        self.endpoint
            .as_ref()
            .map(|endpoint| endpoint.as_handle().as_untyped())
    }
    pub(crate) fn new(endpoint: OwnedHandle, protocol: u32) -> Result<Self, RpcError> {
        let cookie = NEXT_COOKIE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| RpcError::Protocol(ProtocolError::Limit))?;
        Ok(Self {
            endpoint: Some(endpoint),
            protocol,
            next: 1,
            cookie,
            outstanding: None,
        })
    }
    pub(crate) fn protocol(&self) -> u32 {
        self.protocol
    }
    pub(crate) fn cookie(&self) -> u64 {
        self.cookie
    }
    pub(crate) fn retired(&self) -> bool {
        self.endpoint.is_none()
    }
    pub(crate) fn retire(&mut self) {
        self.endpoint.take();
    }
    pub(crate) fn invalid<T>(&mut self, error: ProtocolError) -> Result<T, RpcError> {
        self.retire();
        Err(RpcError::InvalidReply(error))
    }
    /// The next request's message and its id.
    fn request(
        &mut self,
        ordinal: u32,
        parts: &[&[u8]],
        attachment: Option<OwnedHandle>,
        deadline: Deadline,
    ) -> Result<(Message, u64), RpcError> {
        if self.endpoint.is_none() {
            return Err(RpcError::Retired);
        }
        // Its reply is next on the channel.
        if self.outstanding.is_some() {
            return Err(RpcError::NotSent(Error::Busy));
        }
        if self.next == u64::MAX {
            self.retire();
            return Err(RpcError::Retired);
        }
        let id = self.next;
        self.next += 1;
        if deadline.has_elapsed() {
            return Err(RpcError::NotSent(Error::TimedOut));
        }
        let mut message = request_message(
            self.protocol,
            ordinal,
            id,
            deadline,
            parts,
            usize::from(attachment.is_some()),
        )?;
        if let Some(cap) = attachment {
            message
                .try_push_handle(cap)
                .map_err(|_| RpcError::Protocol(ProtocolError::Allocation))?;
        }
        Ok((message, id))
    }
    /// Sends a request whose reply `events` reports as `key`, for `finish` to take.
    pub(crate) fn begin(
        &mut self,
        events: &mut Events,
        ordinal: u32,
        parts: &[&[u8]],
        deadline: Deadline,
        key: u64,
    ) -> Result<(), RpcError> {
        let (message, id) = self.request(ordinal, parts, None, deadline)?;
        let endpoint = self.endpoint.as_ref().unwrap().as_handle();
        events
            .call_async(endpoint, message, key)
            .map_err(|failure| RpcError::NotSent(failure.error))?;
        self.outstanding = Some((ordinal, id));
        Ok(())
    }
    pub(crate) fn finish(&mut self, deadline: Deadline) -> Result<Message, RpcError> {
        let Some((ordinal, id)) = self.outstanding.take() else {
            return Err(RpcError::NotSent(Error::InvalidArgs));
        };
        if self.endpoint.is_none() {
            return Err(RpcError::Retired);
        }
        self.reply(ordinal, id, deadline)
    }
    pub(crate) fn call(
        &mut self,
        ordinal: u32,
        parts: &[&[u8]],
        attachment: Option<OwnedHandle>,
        deadline: Deadline,
    ) -> Result<Message, RpcError> {
        let (mut message, id) = self.request(ordinal, parts, attachment, deadline)?;
        let endpoint = self.endpoint.as_ref().unwrap();
        let mut queue = None;
        loop {
            if deadline.has_elapsed() {
                return Err(RpcError::NotSent(Error::TimedOut));
            }
            match owned::try_send(endpoint.as_handle(), message) {
                Ok(()) => break,
                Err(failure) => {
                    message = failure.message;
                    if failure.error != Error::ShouldWait {
                        return Err(RpcError::NotSent(failure.error));
                    }
                    if queue.is_none() {
                        queue = Some(EventQueue::create(1).map_err(RpcError::NotSent)?);
                    }
                    let registration = queue
                        .as_ref()
                        .unwrap()
                        .subscribe(
                            endpoint.as_handle(),
                            dross_abi::event::WRITABLE | dross_abi::event::PEER_CLOSED,
                            0,
                        )
                        .map_err(RpcError::NotSent)?;
                    queue
                        .as_ref()
                        .unwrap()
                        .wait_until(deadline)
                        .map_err(RpcError::NotSent)?;
                    drop(registration);
                }
            }
        }
        self.reply(ordinal, id, deadline)
    }
    fn reply(&mut self, ordinal: u32, id: u64, deadline: Deadline) -> Result<Message, RpcError> {
        let endpoint = self.endpoint.as_ref().unwrap();
        let reply = match owned::receive(endpoint.as_handle(), deadline) {
            Ok(m) => m,
            Err(error) => {
                self.retire();
                return Err(RpcError::OutcomeUnknown(error));
            }
        };
        let frame = match Frame::parse(reply.bytes(), reply.handle_count()) {
            Ok(f) => f,
            Err(e) => return self.invalid(e.into()),
        };
        if !frame.header.supported(self.protocol, 1)
            || frame.header.kind != KIND_REPLY
            || frame.header.ordinal != ordinal
            || frame.header.request_id != id
            || frame.body.len() < 4
        {
            return self.invalid(ProtocolError::Malformed);
        }
        let status = get32(frame.body, 0) as i32;
        if status > 0 {
            return self.invalid(ProtocolError::Malformed);
        }
        if status != 0 {
            if frame.body.len() != 4 || reply.handle_count() != 0 {
                return self.invalid(ProtocolError::Malformed);
            }
            return Err(RpcError::Status(status));
        }
        Ok(reply)
    }
}
