// SPDX-License-Identifier: GPL-2.0-or-later
//! Native envelope/capability boundary only. No dispatcher, device admission,
//! parameter answers, GPU submit or hardware-completion implementation.
//!
//! A request owns its private decoded snapshot and one reply endpoint. Request
//! IDs correlate replies, not resources/jobs; no arrival-order or replay table
//! is maintained here. The dispatcher bounds active calls in its client realm.
//! Losing any endpoint never proves that earlier GPU work was unpublished.
use alloc::vec::Vec;
use apple_agx_service::wire::{self, Op, Reply, ReplyPacket, Request, RequestPacket};
use dross_abi::{Error as NativeError, event, rights, sys as number};
use dross_rt::{
    Handle,
    deadline::Deadline,
    events::Events,
    owned::{self, BorrowedHandle, Channel, Memory, Message, Untyped},
    sys,
};

const IO_NS: u64 = 1_000_000_000;
const MEMORY_KIND: u64 = 1;
const CHANNEL_KIND: u64 = 2;
const RAM: u64 = 4;
const PAGER: u64 = 2;
const WRITABLE: u64 = 1;
const BO_RIGHTS: u32 =
    rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Native(NativeError),
    Wire(wire::Error),
    Protocol,
    Capability,
}
impl From<NativeError> for Error {
    fn from(error: NativeError) -> Self {
        Self::Native(error)
    }
}
impl From<wire::Error> for Error {
    fn from(error: wire::Error) -> Self {
        Self::Wire(error)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiveFailure {
    /// No message was obtained. This is an idle receive timeout, not cancellation.
    TimedOut,
    /// Fail this connection closed while retaining its independent job custody.
    Lost(Error),
}
#[derive(Clone, Copy, Debug)]
struct Info {
    kind: u64,
    rights: u32,
    bytes: u64,
    flags: u64,
}
fn info(handle: Handle) -> Result<Info, Error> {
    let mut words = [0u64; 6];
    sys::raw(
        number::OBJECT_INFO,
        [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(Info {
        kind: words[0],
        rights: u32::try_from(words[1]).map_err(|_| Error::Protocol)?,
        bytes: words[2],
        flags: words[3],
    })
}
fn bounded_at(deadline: Deadline, now: u64) -> Result<Deadline, Error> {
    if deadline.is_forever() {
        return Err(Error::Native(NativeError::InvalidArgs));
    }
    Ok(Deadline::at_monotonic_ns(
        deadline
            .as_monotonic_ns()
            .min(now.saturating_add(IO_NS).min(u64::MAX - 1)),
    ))
}
fn body_extent(bytes: u32) -> Result<u64, Error> {
    if bytes as usize > wire::MAX_BODY_BYTES {
        return Err(Error::Protocol);
    }
    (bytes as u64)
        .checked_add(4095)
        .map(|size| size & !4095)
        .ok_or(Error::Protocol)
}
fn request_shape(header: wire::Header, bytes: usize, handles: usize) -> Result<(), Error> {
    if header.reply
        || handles != header.attachment_count()
        || header.body_memory
            != (header.body_bytes as usize + wire::HEADER_BYTES > wire::NATIVE_MESSAGE_BYTES)
        || bytes
            != wire::HEADER_BYTES
                + if header.body_memory {
                    0
                } else {
                    header.body_bytes as usize
                }
    {
        return Err(Error::Protocol);
    }
    Ok(())
}
fn check_reply(info: Info) -> Result<(), Error> {
    if info.kind != CHANNEL_KIND
        || info.rights & (rights::WRITE | rights::WAIT) != rights::WRITE | rights::WAIT
    {
        return Err(Error::Capability);
    }
    Ok(())
}
/// An imported BO's Memory: ordinary RAM the GPU may read and write, which
/// the owner may duplicate for its own BO handle.
fn check_import(info: Info) -> Result<(), Error> {
    let needed = rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE;
    if info.kind != MEMORY_KIND
        || info.rights & needed != needed
        || info.flags & RAM == 0
        || info.flags & PAGER != 0
        || info.bytes == 0
    {
        return Err(Error::Capability);
    }
    Ok(())
}
fn check_body(info: Info, bytes: u32) -> Result<(), Error> {
    if info.kind != MEMORY_KIND
        || info.rights & (rights::READ | rights::MAP) != rights::READ | rights::MAP
        || info.rights & rights::WRITE != 0
        || info.flags & RAM == 0
        || info.flags & PAGER != 0
        || info.bytes != body_extent(bytes)?
    {
        return Err(Error::Capability);
    }
    Ok(())
}
fn copy_body(memory: &Memory, bytes: u32) -> Result<Vec<u8>, Error> {
    let mut copy = Vec::new();
    copy.try_reserve_exact(bytes as usize)
        .map_err(|_| Error::Native(NativeError::NoMemory))?;
    copy.resize(bytes as usize, 0);
    let end = sys::clock().saturating_add(IO_NS).min(u64::MAX - 1);
    // MEM_READ reports invalid ranges/allocation failures as errors rather than
    // faulting this trusted owner through an untrusted mapping. Pager-backed
    // inputs were rejected above. Read each source byte once, then never consult
    // the sender's backing during decode or execution; it can have writable aliases.
    let mut offset = 0;
    while offset < copy.len() {
        if sys::clock() >= end {
            return Err(Error::Native(NativeError::TimedOut));
        }
        let length = (copy.len() - offset).min(dross_abi::personality::MAX_COPY);
        let read = sys::raw(
            number::MEM_READ,
            [
                memory.as_handle().as_raw().0 as u64,
                offset as u64,
                copy.as_mut_ptr().wrapping_add(offset) as u64,
                length as u64,
                0,
                0,
            ],
        )?;
        if read != length as u64 {
            return Err(Error::Protocol);
        }
        offset += length;
    }
    Ok(copy)
}

/// Immutable private decoded data, independent of all sender Memory aliases.
/// Retain this or the lifetime core's owned job snapshot through execution.
pub(crate) struct OwnedRequest {
    packet: RequestPacket,
    /// A BoImport's checked RAM Memory; closed when the request is dropped.
    import: Option<Memory>,
}
impl OwnedRequest {
    pub fn id(&self) -> u64 {
        self.packet.request_id
    }
    pub fn op(&self) -> Op {
        self.packet.request.op()
    }
    pub fn request(&self) -> &Request {
        &self.packet.request
    }
    pub fn import_memory(&self) -> Option<Handle> {
        self.import
            .as_ref()
            .map(|memory| memory.as_handle().as_raw())
    }
}
pub(crate) struct Received {
    request: OwnedRequest,
    reply: ReplyEndpoint,
}
impl Received {
    pub fn into_parts(self) -> (OwnedRequest, ReplyEndpoint) {
        (self.request, self.reply)
    }
}
/// One owned endpoint per call; it can move to a pending-wait worker without
/// holding a connection lock. The client contract requires a fresh endpoint;
/// kernel type/rights checks cannot prove the sender retained no aliases.
#[derive(Debug)]
pub(crate) struct ReplyEndpoint {
    request_id: u64,
    op: Op,
    bo: Option<u32>,
    channel: Channel,
}

pub(crate) fn receive(
    channel: BorrowedHandle<'_, Untyped>,
    deadline: Deadline,
) -> Result<Received, ReceiveFailure> {
    let deadline = bounded_at(deadline, sys::clock()).map_err(ReceiveFailure::Lost)?;
    let message = owned::receive(channel, deadline).map_err(|error| {
        if error == NativeError::TimedOut {
            ReceiveFailure::TimedOut
        } else {
            ReceiveFailure::Lost(Error::Native(error))
        }
    })?;
    decode_message(message).map_err(ReceiveFailure::Lost)
}

/// Decode one already-owned message with the same capability checks and private
/// snapshot used by receive. The broker first recognizes the separate, exact
/// launcher CONNECT message; renderer envelopes always enter through here.
pub(crate) fn decode_message(mut message: Message) -> Result<Received, Error> {
    let header = wire::Header::decode(message.bytes())?;
    request_shape(header, message.bytes().len(), message.handle_count())?;
    let reply = message.take_handle(0).ok_or(Error::Protocol)?;
    check_reply(info(reply.as_handle().as_raw())?)?;
    // SAFETY: successful OBJECT_INFO verified actual Channel type and the
    // received slot has unique ownership. No protocol label supplied that proof.
    let channel = unsafe { Channel::from_raw(reply.into_raw()) };
    let body = if header.body_memory {
        let body = message.take_handle(1).ok_or(Error::Protocol)?;
        check_body(info(body.as_handle().as_raw())?, header.body_bytes)?;
        let memory = body
            .try_into_memory()
            .map_err(|failure| Error::Native(failure.error))?;
        Some(copy_body(&memory, header.body_bytes)?)
    } else {
        None
    };
    let import = if header.import_memory {
        let index = 1 + usize::from(header.body_memory);
        let memory = message.take_handle(index).ok_or(Error::Protocol)?;
        check_import(info(memory.as_handle().as_raw())?)?;
        Some(
            memory
                .try_into_memory()
                .map_err(|failure| Error::Native(failure.error))?,
        )
    } else {
        None
    };
    let packet = wire::decode_request(message.bytes(), body.as_deref())?;
    let bo = match packet.request {
        Request::BoMap { bo } => Some(bo),
        _ => None,
    };
    Ok(Received {
        request: OwnedRequest { packet, import },
        reply: ReplyEndpoint {
            request_id: header.request_id,
            op: header.op,
            bo,
            channel,
        },
    })
}

/// An ordinary Memory duplicate authorized by the trusted owner's BO lookup.
/// No client request can construct this token or select a raw handle/size for it.
#[derive(Debug)]
pub(crate) struct AuthorizedBo {
    bo: u32,
    bytes: u64,
    memory: Memory,
}
impl AuthorizedBo {
    /// `bo`, `bytes` and `memory` must come from the same successful lookup in
    /// this connection's owned BO table, not caller-supplied authority/size.
    /// The original owner handle/pins remain independent of this reply duplicate.
    pub fn from_lookup(bo: u32, bytes: u64, memory: Handle) -> Result<Self, Error> {
        let metadata = info(memory)?;
        if bo == 0
            || bytes == 0
            || bytes % wire::GRANULE != 0
            || metadata.kind != MEMORY_KIND
            || metadata.bytes != bytes
            || metadata.flags & RAM == 0
            || metadata.flags & PAGER != 0
            || metadata.flags & WRITABLE == 0
            || metadata.rights & BO_RIGHTS != BO_RIGHTS
        {
            return Err(Error::Capability);
        }
        let duplicate = sys::dup(memory, BO_RIGHTS)?;
        // SAFETY: HANDLE_DUP returned a fresh uniquely owned slot for the
        // Memory object whose actual type/extent/rights were checked above.
        let memory = unsafe { Memory::from_raw(duplicate) };
        Ok(Self { bo, bytes, memory })
    }
}
#[derive(Debug)]
pub(crate) struct PrepareFailure {
    pub error: Error,
    pub endpoint: ReplyEndpoint,
    pub grant: Option<AuthorizedBo>,
}
#[derive(Debug)]
pub(crate) struct PendingReply {
    endpoint: ReplyEndpoint,
    message: Message,
}
#[derive(Debug)]
pub(crate) struct SendFailure {
    pub error: Error,
    pub pending: PendingReply,
}
impl ReplyEndpoint {
    /// Encodes only the real dispatcher's supplied outcome. It provides no
    /// backend success handler. Allocation/validation failure retains the endpoint
    /// and any unsent ordinary BO duplicate; hardware custody is separate.
    pub fn prepare(
        self,
        result: Result<Reply, i32>,
        grant: Option<AuthorizedBo>,
    ) -> Result<PendingReply, PrepareFailure> {
        let prepared = (|| {
            match (&result, &grant) {
                (Ok(Reply::BoMap { size }), Some(grant))
                    if self.op == Op::BoMap
                        && self.bo == Some(grant.bo)
                        && *size == grant.bytes => {}
                (Ok(Reply::BoMap { .. }), _) => return Err(Error::Protocol),
                (_, Some(_)) => return Err(Error::Protocol),
                _ => {}
            }
            let encoded = wire::encode_reply(&ReplyPacket {
                request_id: self.request_id,
                op: self.op,
                result,
            })?;
            let bytes = encoded.channel_bytes()?;
            let message = Message::try_from_bytes(&bytes)?;
            Ok(message)
        })();
        let mut message = match prepared {
            Ok(message) => message,
            Err(error) => {
                return Err(PrepareFailure {
                    error,
                    endpoint: self,
                    grant,
                });
            }
        };
        if let Some(grant) = grant {
            if let Err(failure) = message.try_push_handle(grant.memory.into_untyped()) {
                // Preserve a failed attachment allocation as a failed reply.
                // The independent owner BO/pins are never reclaimed here.
                // SAFETY: try_push_handle failed without changing or sending
                // this uniquely owned, already-verified Memory capability.
                let memory = unsafe { Memory::from_raw(failure.handle.into_raw()) };
                return Err(PrepareFailure {
                    error: Error::Native(failure.error),
                    endpoint: self,
                    grant: Some(AuthorizedBo {
                        bo: grant.bo,
                        bytes: grant.bytes,
                        memory,
                    }),
                });
            }
        }
        Ok(PendingReply {
            endpoint: self,
            message,
        })
    }
}
impl PendingReply {
    pub fn request_id(&self) -> u64 {
        self.endpoint.request_id
    }
    pub fn op(&self) -> Op {
        self.endpoint.op
    }
    pub fn attachments(&self) -> usize {
        self.message.remaining_handles()
    }
    /// Each retry is atomic. A failed/closed reply does not cancel published
    /// work, signal a hardware fence or release any job/DMA custody.
    pub fn send(mut self, deadline: Deadline) -> Result<(), SendFailure> {
        let deadline = match bounded_at(deadline, sys::clock()) {
            Ok(deadline) => deadline,
            Err(error) => {
                return Err(SendFailure {
                    error,
                    pending: self,
                });
            }
        };
        let mut waiting = None;
        loop {
            match self.endpoint.channel.try_send(self.message) {
                Ok(()) => return Ok(()),
                Err(failure) => {
                    self.message = failure.message;
                    if failure.error != NativeError::ShouldWait {
                        return Err(SendFailure {
                            error: Error::Native(failure.error),
                            pending: self,
                        });
                    }
                }
            }
            if deadline.has_elapsed() {
                return Err(SendFailure {
                    error: Error::Native(NativeError::TimedOut),
                    pending: self,
                });
            }
            if waiting.is_none() {
                let events = (|| {
                    let mut events = Events::new(1)?;
                    events.watch(
                        self.endpoint.channel.as_handle(),
                        event::WRITABLE | event::PEER_CLOSED,
                        1,
                    )?;
                    Ok::<_, NativeError>(events)
                })();
                match events {
                    Ok(events) => waiting = Some(events),
                    Err(error) => {
                        return Err(SendFailure {
                            error: Error::Native(error),
                            pending: self,
                        });
                    }
                }
            }
            match waiting.as_mut().unwrap().wait(deadline) {
                Ok(events)
                    if events
                        .iter()
                        .any(|event| event.observed & event::PEER_CLOSED != 0) =>
                {
                    return Err(SendFailure {
                        error: Error::Native(NativeError::PeerClosed),
                        pending: self,
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    return Err(SendFailure {
                        error: Error::Native(error),
                        pending: self,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shape_and_capability_bounds_match_the_native_client() {
        let packet = wire::encode_request(&RequestPacket {
            request_id: 9,
            request: Request::GetTime,
        })
        .unwrap();
        assert_eq!(request_shape(packet.header, wire::HEADER_BYTES, 1), Ok(()));
        assert_eq!(
            request_shape(packet.header, wire::HEADER_BYTES, 0),
            Err(Error::Protocol)
        );
        assert_eq!(
            request_shape(packet.header, wire::HEADER_BYTES + 1, 1),
            Err(Error::Protocol)
        );
        assert_eq!(
            check_reply(Info {
                kind: CHANNEL_KIND,
                rights: rights::ALL,
                bytes: 0,
                flags: 0
            }),
            Ok(())
        );
        assert_eq!(
            check_reply(Info {
                kind: CHANNEL_KIND,
                rights: rights::WRITE,
                bytes: 0,
                flags: 0
            }),
            Err(Error::Capability)
        );
        for bytes in [65505, (1 << 20) - 1, 1 << 20] {
            let info = Info {
                kind: MEMORY_KIND,
                rights: rights::READ | rights::MAP | rights::TRANSFER,
                bytes: body_extent(bytes).unwrap(),
                flags: RAM,
            };
            assert_eq!(check_body(info, bytes), Ok(()));
            assert_eq!(
                check_body(
                    Info {
                        rights: info.rights | rights::WRITE,
                        ..info
                    },
                    bytes
                ),
                Err(Error::Capability)
            );
            assert_eq!(
                check_body(
                    Info {
                        flags: RAM | PAGER,
                        ..info
                    },
                    bytes
                ),
                Err(Error::Capability)
            );
            assert_eq!(
                check_body(
                    Info {
                        bytes: info.bytes + 4096,
                        ..info
                    },
                    bytes
                ),
                Err(Error::Capability)
            );
        }
        assert!(body_extent((1 << 20) + 1).is_err());
    }
    #[test]
    fn io_deadlines_are_finite_capped_and_not_extended_by_retries() {
        assert!(bounded_at(Deadline::FOREVER, 1).is_err());
        assert_eq!(
            bounded_at(Deadline::IMMEDIATE, 10).unwrap(),
            Deadline::IMMEDIATE
        );
        assert_eq!(
            bounded_at(Deadline::at_monotonic_ns(90), 10)
                .unwrap()
                .as_monotonic_ns(),
            90
        );
        let capped = bounded_at(Deadline::at_monotonic_ns(9_000_000_000), 10).unwrap();
        assert_eq!(capped.as_monotonic_ns(), 1_000_000_010);
        assert_eq!(bounded_at(capped, 500).unwrap(), capped);
        assert!(
            !bounded_at(Deadline::at_monotonic_ns(u64::MAX - 1), u64::MAX - 10)
                .unwrap()
                .is_forever()
        );
    }
}
