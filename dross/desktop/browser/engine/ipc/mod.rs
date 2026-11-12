//! Native IPC uses delegated kernel channels and Memory objects. No process-global
//! descriptor table, pathname rendezvous, or same-process transport is involved.

mod receiver_set;
mod shared_memory;
mod wire;

pub use receiver_set::{OsIpcReceiverSet, OsIpcSelectionResult, OsTrySelectError};
pub use shared_memory::OsIpcSharedMemory;

use crate::ipc::IpcMessage;
use dross_rt::abi::{event, rights};
use dross_rt::deadline::Deadline;
use dross_rt::events::Events;
use dross_rt::owned::{Channel, OwnedHandle, Untyped};
use dross_rt::{sys, Error};
use std::cell::RefCell;
use std::io;
use std::sync::Arc;
use std::time::Duration;

const SENDER_RIGHTS: u32 = rights::WRITE | rights::WAIT | rights::TRANSFER | rights::DUPLICATE;
const RECEIVER_RIGHTS: u32 = rights::READ | rights::WAIT | rights::TRANSFER | rights::DUPLICATE;

#[derive(Debug, thiserror::Error)]
pub enum NativeError {
    #[error("native IPC channel is closed")]
    Closed,
    #[error("native IPC channel has no message")]
    Empty,
    #[error("native IPC kernel error: {0:?}")]
    Kernel(Error),
    #[error("native IPC: {0}")]
    Io(#[from] io::Error),
}

impl NativeError {
    pub fn channel_is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }
}

impl From<Error> for NativeError {
    fn from(error: Error) -> Self {
        match error {
            Error::PeerClosed => Self::Closed,
            Error::ShouldWait | Error::TimedOut => Self::Empty,
            error => Self::Kernel(error),
        }
    }
}

impl From<NativeError> for io::Error {
    fn from(error: NativeError) -> Self {
        let kind = match &error {
            NativeError::Closed => io::ErrorKind::ConnectionReset,
            NativeError::Empty => io::ErrorKind::WouldBlock,
            NativeError::Kernel(Error::NoMemory) => io::ErrorKind::OutOfMemory,
            NativeError::Kernel(Error::AccessDenied) => io::ErrorKind::PermissionDenied,
            NativeError::Kernel(Error::InvalidArgs | Error::OutOfRange) => {
                io::ErrorKind::InvalidInput
            }
            NativeError::Kernel(Error::NotSupported) => io::ErrorKind::Unsupported,
            NativeError::Kernel(_) => io::ErrorKind::Other,
            NativeError::Io(_) => {
                if let NativeError::Io(error) = error {
                    return error;
                }
                unreachable!()
            }
        };
        io::Error::new(kind, error)
    }
}

impl From<NativeError> for crate::IpcError {
    fn from(error: NativeError) -> Self {
        match error {
            NativeError::Closed => Self::Disconnected,
            error => Self::Io(error.into()),
        }
    }
}

impl From<NativeError> for crate::TryRecvError {
    fn from(error: NativeError) -> Self {
        match error {
            NativeError::Empty => Self::Empty,
            error => Self::IpcError(error.into()),
        }
    }
}

fn invalid(message: &'static str) -> NativeError {
    io::Error::new(io::ErrorKind::InvalidData, message).into()
}

fn unsupported() -> NativeError {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "native IPC rendezvous requires a delegated broker",
    )
    .into()
}

fn object_info(handle: &OwnedHandle<Untyped>) -> Result<[u64; 6], NativeError> {
    let mut info = [0; 6];
    sys::raw(
        dross_rt::abi::sys::OBJECT_INFO,
        [
            handle.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )?;
    Ok(info)
}

fn checked_channel(handle: OwnedHandle<Untyped>, required: u32) -> Result<Channel, NativeError> {
    let info = object_info(&handle)?;
    if info[0] != 2 || info[1] != required as u64 {
        return Err(invalid("invalid native IPC channel type or rights"));
    }
    // SAFETY: OBJECT_INFO checked the actual kernel type, and ownership moves once.
    Ok(unsafe { Channel::from_raw(handle.into_raw()) })
}

/// Import a delegated channel, discarding all authority outside this endpoint's role.
fn import_channel(channel: Channel, required: u32) -> Result<Channel, NativeError> {
    let narrowed = channel.try_duplicate(required)?;
    checked_channel(narrowed.into_untyped(), required)
}

fn deadline_after(duration: Duration) -> Deadline {
    if duration.is_zero() {
        return Deadline::IMMEDIATE;
    }
    // MAX is reserved for infinity. Every finite timeout remains finite.
    let nanos = duration.as_nanos().min((u64::MAX - 1) as u128) as u64;
    Deadline::at_monotonic_ns(sys::clock().saturating_add(nanos).min(u64::MAX - 1))
}

pub fn channel() -> Result<(OsIpcSender, OsIpcReceiver), NativeError> {
    let (sender, receiver) = Channel::pair()?;
    Ok((
        OsIpcSender::from_native_channel(sender)?,
        OsIpcReceiver::from_native_channel(receiver)?,
    ))
}

#[derive(Clone, Debug)]
pub struct OsIpcSender {
    channel: Arc<Channel>,
}

impl OsIpcSender {
    pub fn from_native_channel(channel: Channel) -> Result<Self, NativeError> {
        Ok(Self {
            channel: Arc::new(import_channel(channel, SENDER_RIGHTS)?),
        })
    }

    pub fn into_native_channel(self) -> Result<Channel, NativeError> {
        match Arc::try_unwrap(self.channel) {
            Ok(channel) => Ok(channel),
            Err(channel) => Ok(channel.try_duplicate(SENDER_RIGHTS)?),
        }
    }

    pub fn connect(_: String) -> Result<Self, NativeError> {
        Err(unsupported())
    }

    pub fn get_max_fragment_size() -> usize {
        dross_rt::abi::MSG_BYTES - wire::HEADER_BYTES
    }

    pub fn send(
        &self,
        data: &[u8],
        ports: Vec<OsIpcChannel>,
        shared: Vec<OsIpcSharedMemory>,
    ) -> Result<(), NativeError> {
        let mut message = wire::encode(data, ports, shared)?;
        let mut events = None;
        loop {
            match self.channel.try_send(message) {
                Ok(()) => return Ok(()),
                Err(failure) => {
                    message = failure.message;
                    match failure.error {
                        Error::ShouldWait => {}
                        Error::PeerClosed => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "native IPC receiver closed",
                            )
                            .into())
                        }
                        error => return Err(error.into()),
                    }
                }
            }
            if events.is_none() {
                let mut queue = Events::new(1)?;
                queue.watch(
                    self.channel.as_handle(),
                    event::WRITABLE | event::PEER_CLOSED,
                    0,
                )?;
                events = Some(queue);
            }
            // Registration observes current levels, including a receiver draining
            // the channel between the failed send and this watch.
            events.as_mut().unwrap().wait(Deadline::FOREVER)?;
        }
    }
}

#[derive(Debug)]
pub struct OsIpcReceiver {
    channel: RefCell<Option<Channel>>,
}

impl OsIpcReceiver {
    pub fn from_native_channel(channel: Channel) -> Result<Self, NativeError> {
        Ok(Self::new(import_channel(channel, RECEIVER_RIGHTS)?))
    }

    fn new(channel: Channel) -> Self {
        Self {
            channel: RefCell::new(Some(channel)),
        }
    }

    pub fn into_native_channel(self) -> Result<Channel, NativeError> {
        self.channel
            .into_inner()
            .ok_or_else(|| invalid("native IPC receiver was consumed"))
    }

    pub fn consume(&self) -> Self {
        Self {
            channel: RefCell::new(self.channel.borrow_mut().take()),
        }
    }

    fn receive(&self, deadline: Deadline) -> Result<IpcMessage, NativeError> {
        let channel = self.channel.borrow();
        let channel = channel
            .as_ref()
            .ok_or_else(|| invalid("native IPC receiver was consumed"))?;
        wire::decode(channel.receive(deadline)?)
    }

    pub fn recv(&self) -> Result<IpcMessage, NativeError> {
        self.receive(Deadline::FOREVER)
    }

    pub fn try_recv(&self) -> Result<IpcMessage, NativeError> {
        self.receive(Deadline::IMMEDIATE)
    }

    pub fn try_recv_timeout(&self, duration: Duration) -> Result<IpcMessage, NativeError> {
        self.receive(deadline_after(duration))
    }
}

#[derive(Debug)]
pub enum OsIpcChannel {
    Sender(OsIpcSender),
    Receiver(OsIpcReceiver),
}

#[derive(Debug)]
pub struct OsOpaqueIpcChannel {
    channel: RefCell<Option<OsIpcChannel>>,
}

impl OsOpaqueIpcChannel {
    fn new(channel: OsIpcChannel) -> Self {
        Self {
            channel: RefCell::new(Some(channel)),
        }
    }

    pub fn to_receiver(&self) -> OsIpcReceiver {
        match self
            .channel
            .borrow_mut()
            .take()
            .expect("consumed IPC capability")
        {
            OsIpcChannel::Receiver(receiver) => receiver,
            OsIpcChannel::Sender(_) => panic!("IPC capability is not a receiver"),
        }
    }

    pub fn to_sender(&mut self) -> OsIpcSender {
        match self
            .channel
            .borrow_mut()
            .take()
            .expect("consumed IPC capability")
        {
            OsIpcChannel::Sender(sender) => sender,
            OsIpcChannel::Receiver(_) => panic!("IPC capability is not a sender"),
        }
    }
}

pub struct OsIpcOneShotServer;

impl OsIpcOneShotServer {
    pub fn new() -> Result<(Self, String), NativeError> {
        Err(unsupported())
    }

    pub fn accept(self) -> Result<(OsIpcReceiver, IpcMessage), NativeError> {
        Err(unsupported())
    }
}
