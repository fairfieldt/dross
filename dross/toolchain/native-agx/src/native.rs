use crate::{
    Error, Result,
    client::{Received, Transport},
};
use apple_agx_service::wire::{self, Encoded};
use dross_abi::{event, rights, vm};
use dross_rt::{
    Error as NativeError, Handle,
    deadline::Deadline,
    events::Events,
    owned::{Channel, Memory, Message, OwnedHandle},
    sys,
};

pub(crate) fn error(error: NativeError) -> Error {
    match error {
        NativeError::NoMemory => Error::NO_MEMORY,
        NativeError::AccessDenied => Error::ACCESS,
        NativeError::OutOfRange | NativeError::InvalidArgs => Error::INVALID,
        NativeError::PeerClosed | NativeError::TimedOut => Error::NO_DEVICE,
        _ => Error::PROTOCOL,
    }
}

pub(crate) struct NativeMemory(pub Memory);
impl NativeMemory {
    pub fn map(&self, offset: u64, bytes: u64, permissions: u64) -> Result<u64> {
        sys::vm_map(self.0.as_handle().as_raw(), offset, bytes, 0, permissions).map_err(error)
    }
    pub fn unmap(address: u64, bytes: u64) -> Result<()> {
        sys::vm_unmap(address, bytes).map_err(error)
    }
    pub fn anonymous(bytes: u64) -> Result<Self> {
        Memory::create(bytes, 0).map(Self).map_err(error)
    }
}

/// No mutex protects this channel. Kernel sends are atomic; every call owns
/// its own reply channel and its own immutable request-data snapshot.
pub(crate) struct NativeTransport {
    channel: Channel,
}
impl NativeTransport {
    pub fn new(channel: Channel) -> Self {
        Self { channel }
    }
}

impl Transport for NativeTransport {
    type Memory = NativeMemory;
    fn clock(&self) -> u64 {
        sys::clock()
    }
    fn memory_size(&self, memory: &NativeMemory) -> Result<u64> {
        memory.0.size().map_err(error)
    }

    fn peer_closed(&self) -> bool {
        // A watch reports the signal for as long as the channel shows it, so a peer closed earlier shows now.
        let Ok(mut events) = Events::new(1) else { return false };
        if events.watch(self.channel.as_handle(), event::PEER_CLOSED, 1).is_err() {
            return false;
        }
        events
            .wait(Deadline::IMMEDIATE)
            .is_ok_and(|observed| observed.iter().any(|e| e.observed & event::PEER_CLOSED != 0))
    }
    fn exchange(&self, packet: &Encoded, deadline_ns: u64) -> Result<Received<NativeMemory>> {
        self.send(packet, None, deadline_ns)
    }
    fn exchange_import(
        &self,
        packet: &Encoded,
        import: u32,
        deadline_ns: u64,
    ) -> Result<Received<NativeMemory>> {
        self.send(packet, Some(import), deadline_ns)
    }
}
impl NativeTransport {
    fn send(
        &self,
        packet: &Encoded,
        import: Option<u32>,
        deadline_ns: u64,
    ) -> Result<Received<NativeMemory>> {
        let deadline = Deadline::at_monotonic_ns(deadline_ns);
        let (reader, reply) = Channel::pair().map_err(error)?;
        let bytes = packet.channel_bytes().map_err(|_| Error::INVALID)?;
        let mut message = Message::try_from_bytes(&bytes).map_err(error)?;
        message
            .try_push_handle(reply.into_untyped())
            .map_err(|e| error(e.error))?;
        if packet.header.body_memory {
            let bytes = (packet.body.len() as u64)
                .checked_add(4095)
                .map(|n| n & !4095)
                .ok_or(Error::OVERFLOW)?;
            let memory = Memory::create(bytes, 0).map_err(error)?;
            let mapping = memory.map(0, bytes, vm::READ | vm::WRITE).map_err(error)?;
            // SAFETY: newly allocated writable Memory is at least body.len().
            unsafe {
                std::ptr::copy_nonoverlapping(
                    packet.body.as_ptr(),
                    mapping.address() as *mut u8,
                    packet.body.len(),
                );
            }
            drop(mapping);
            let readonly = memory
                .try_duplicate(rights::READ | rights::MAP | rights::TRANSFER)
                .map_err(error)?;
            drop(memory);
            message
                .try_push_handle(readonly.into_untyped())
                .map_err(|e| error(e.error))?;
        }
        if let Some(import) = import {
            if !packet.header.import_memory {
                return Err(Error::INVALID);
            }
            let alias = sys::dup(
                Handle(import),
                rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
            )
            .map_err(error)?;
            // SAFETY: a fresh duplicate this call owns until it is transferred.
            let alias = unsafe { OwnedHandle::<dross_rt::owned::Untyped>::from_raw(alias) };
            message.try_push_handle(alias).map_err(|e| error(e.error))?;
        }
        if message.handle_count() != packet.header.attachment_count() {
            return Err(Error::PROTOCOL);
        }
        let mut events = None;
        loop {
            match self.channel.try_send(message) {
                Ok(()) => break,
                Err(failure) if failure.error == NativeError::ShouldWait => {
                    message = failure.message;
                    if events.is_none() {
                        let mut waiting = Events::new(1).map_err(error)?;
                        waiting
                            .watch(
                                self.channel.as_handle(),
                                event::WRITABLE | event::PEER_CLOSED,
                                1,
                            )
                            .map_err(error)?;
                        events = Some(waiting);
                    }
                    let observed = events.as_mut().unwrap().wait(deadline).map_err(error)?;
                    if observed
                        .iter()
                        .any(|e| e.observed & event::PEER_CLOSED != 0)
                    {
                        return Err(Error::NO_DEVICE);
                    }
                }
                Err(failure) => return Err(error(failure.error)),
            }
        }
        // Once accepted by the owner, any receive failure leaves effects
        // ambiguous. Report connection loss; do not imply allocation rollback
        // or job cancellation (even when the local failure is out of memory).
        let mut reply = reader.receive(deadline).map_err(|_| Error::NO_DEVICE)?;
        let header = wire::Header::decode(reply.bytes()).map_err(|_| Error::PROTOCOL)?;
        if !header.reply
            || header.request_id != packet.header.request_id
            || header.op != packet.header.op
            || reply.handle_count() != header.attachment_count()
        {
            return Err(Error::PROTOCOL);
        }
        let memory = if header.bo_memory {
            Some(NativeMemory(
                reply
                    .take_handle(0)
                    .ok_or(Error::PROTOCOL)?
                    .try_into_memory()
                    .map_err(|_| Error::PROTOCOL)?,
            ))
        } else {
            None
        };
        let bytes = reply.bytes().to_vec();
        Ok(Received { bytes, memory })
    }
}

/// Kernel-checked aliases copy a caller range without dereferencing an
/// unvalidated application pointer. Mapping capabilities preserve the original
/// mapping's permission ceiling and remain local to this request.
pub(crate) fn copy_user(address: u64, bytes: &mut [u8], write: bool) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    if address == 0 || address.checked_add(bytes.len() as u64).is_none() {
        return Err(Error::FAULT);
    }
    let mut copied = 0usize;
    while copied < bytes.len() {
        let at = address + copied as u64;
        let (handle, offset, rest) = sys::vm_memory(at).map_err(|_| Error::FAULT)?;
        // SAFETY: VM_MEMORY returns a fresh, uniquely owned Memory capability.
        let memory = unsafe { Memory::from_raw(handle) };
        let count = (rest.min((bytes.len() - copied) as u64)) as usize;
        if count == 0 {
            return Err(Error::FAULT);
        }
        let page = offset & !4095;
        let within = offset - page;
        let length = within
            .checked_add(count as u64)
            .and_then(|n| n.checked_add(4095))
            .map(|n| n & !4095)
            .ok_or(Error::FAULT)?;
        // Native VM_MAP requires READ on every nonempty mapping. VM_MEMORY's
        // narrowed capability still prevents adding WRITE to a readonly view.
        let permissions = if write {
            vm::READ | vm::WRITE
        } else {
            vm::READ
        };
        let mapping = memory
            .map(page, length, permissions)
            .map_err(|_| Error::FAULT)?;
        // SAFETY: kernel-verified alias and Rust's initialized slice cover count.
        unsafe {
            let pointer = (mapping.address() + within) as *mut u8;
            if write {
                std::ptr::copy_nonoverlapping(bytes[copied..].as_ptr(), pointer, count);
            } else {
                std::ptr::copy_nonoverlapping(pointer, bytes[copied..].as_mut_ptr(), count);
            }
        }
        copied += count;
    }
    Ok(())
}

/// Adopts a caller-owned channel only after an actual kernel channel operation
/// has established its type. Failure still closes the transferred raw slot.
pub(crate) unsafe fn channel_from_raw(raw: u32) -> Result<Channel> {
    // SAFETY: caller transfers unique ownership; type remains unclaimed.
    let owned: OwnedHandle = unsafe { OwnedHandle::from_raw(Handle(raw)) };
    sys::channel_progress(owned.as_handle().as_raw()).map_err(error)?;
    // SAFETY: CHANNEL_PROGRESS verified the object is a channel.
    Ok(unsafe { Channel::from_raw(owned.into_raw()) })
}
