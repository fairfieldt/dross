use super::{
    checked_channel, invalid, NativeError, OsIpcChannel, OsIpcReceiver, OsIpcSender,
    OsIpcSharedMemory, OsOpaqueIpcChannel, RECEIVER_RIGHTS, SENDER_RIGHTS,
};
use crate::ipc::IpcMessage;
use dross_rt::abi::{MSG_BYTES, MSG_HANDLES};
use dross_rt::owned::{Message, OwnedHandle, Untyped};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"DRSIPC01";
pub(super) const HEADER_BYTES: usize = 32;
const BLOB: u32 = 1;

fn push_handle(message: &mut Message, handle: OwnedHandle<Untyped>) -> Result<(), NativeError> {
    message
        .try_push_handle(handle)
        .map_err(|failure| NativeError::from(failure.error))
}

pub(super) fn encode(
    data: &[u8],
    ports: Vec<OsIpcChannel>,
    shared: Vec<OsIpcSharedMemory>,
) -> Result<Message, NativeError> {
    let count = ports
        .len()
        .checked_add(shared.len())
        .filter(|&count| count <= MSG_HANDLES)
        .ok_or_else(|| invalid("too many native IPC capabilities"))?;
    let metadata_bytes = HEADER_BYTES + ports.len() + shared.len() * 8;
    let blob = data.len() > MSG_BYTES - metadata_bytes;
    if count + usize::from(blob) > MSG_HANDLES {
        return Err(invalid(
            "native IPC large-message capability limit exceeded",
        ));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(metadata_bytes + if blob { 0 } else { data.len() })
        .map_err(|_| dross_rt::Error::NoMemory)?;
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(if blob { BLOB } else { 0u32 }).to_le_bytes());
    bytes.extend_from_slice(&(ports.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(shared.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&(data.len() as u64).to_le_bytes());
    for port in &ports {
        bytes.push(match port {
            OsIpcChannel::Sender(_) => 0,
            OsIpcChannel::Receiver(_) => 1,
        });
    }
    for memory in &shared {
        bytes.extend_from_slice(&(memory.len() as u64).to_le_bytes());
    }
    if !blob {
        bytes.extend_from_slice(data);
    }
    let mut message = Message::try_from_bytes(&bytes)?;
    if blob {
        push_handle(&mut message, super::shared_memory::make_blob(data)?)?;
    }
    // Always duplicate before transfer: the serialized sender may share our
    // transport's Arc, or even be sent over its own channel. Kernel transfer
    // must never consume a borrowed transport slot or an Arc's only owner.
    for port in ports {
        let handle = match port {
            OsIpcChannel::Sender(sender) => sender.channel.try_duplicate(SENDER_RIGHTS)?,
            OsIpcChannel::Receiver(receiver) => {
                let channel = receiver.channel.borrow();
                channel
                    .as_ref()
                    .ok_or_else(|| invalid("native IPC receiver was consumed"))?
                    .try_duplicate(RECEIVER_RIGHTS)?
            }
        };
        push_handle(&mut message, handle.into_untyped())?;
    }
    for memory in shared {
        push_handle(&mut message, memory.duplicate()?)?;
    }
    Ok(message)
}

fn u32_at(bytes: &[u8], start: usize) -> u32 {
    u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap())
}

fn usize_at(bytes: &[u8], start: usize) -> Result<usize, NativeError> {
    usize::try_from(u64::from_le_bytes(
        bytes[start..start + 8].try_into().unwrap(),
    ))
    .map_err(|_| invalid("native IPC length exceeds address space"))
}

pub(super) fn decode(mut message: Message) -> Result<IpcMessage, NativeError> {
    let bytes = message.bytes();
    if bytes.len() < HEADER_BYTES || &bytes[..8] != MAGIC || u32_at(bytes, 20) != 0 {
        return Err(invalid("invalid native IPC message header"));
    }
    let flags = u32_at(bytes, 8);
    let ports = u32_at(bytes, 12) as usize;
    let shared = u32_at(bytes, 16) as usize;
    let length = usize_at(bytes, 24)?;
    let blob = flags & BLOB != 0;
    if flags & !BLOB != 0
        || ports > MSG_HANDLES
        || shared > MSG_HANDLES
        || ports + shared + usize::from(blob) > MSG_HANDLES
        || message.handles_len() != ports + shared + usize::from(blob)
    {
        return Err(invalid("invalid native IPC message capabilities"));
    }
    let metadata_bytes = HEADER_BYTES + ports + shared * 8;
    let expected_bytes = metadata_bytes.checked_add(if blob { 0 } else { length });
    if expected_bytes != Some(bytes.len()) {
        return Err(invalid("invalid native IPC message byte length"));
    }
    let kinds = bytes[HEADER_BYTES..HEADER_BYTES + ports].to_vec();
    if kinds.iter().any(|&kind| kind > 1) {
        return Err(invalid("invalid native IPC endpoint role"));
    }
    let lengths = (0..shared)
        .map(|index| usize_at(bytes, HEADER_BYTES + ports + index * 8))
        .collect::<Result<Vec<_>, _>>()?;
    // Reject impossible region sizes before consuming any attachment. Every
    // attachment still closes automatically on any subsequent error path.
    for &length in &lengths {
        super::shared_memory::allocation_size(length)?;
    }
    let data = if blob {
        super::shared_memory::read_blob(message.take_handle(0).unwrap(), length)?
    } else {
        bytes[metadata_bytes..].to_vec()
    };
    let mut cursor = usize::from(blob);
    let mut channels = Vec::new();
    channels
        .try_reserve_exact(ports)
        .map_err(|_| dross_rt::Error::NoMemory)?;
    for kind in kinds {
        let required = if kind == 0 {
            SENDER_RIGHTS
        } else {
            RECEIVER_RIGHTS
        };
        let channel = checked_channel(message.take_handle(cursor).unwrap(), required)?;
        cursor += 1;
        channels.push(OsOpaqueIpcChannel::new(if kind == 0 {
            OsIpcChannel::Sender(OsIpcSender {
                channel: Arc::new(channel),
            })
        } else {
            OsIpcChannel::Receiver(OsIpcReceiver::new(channel))
        }));
    }
    let mut regions = Vec::new();
    regions
        .try_reserve_exact(shared)
        .map_err(|_| dross_rt::Error::NoMemory)?;
    for length in lengths {
        regions.push(OsIpcSharedMemory::receive(
            message.take_handle(cursor).unwrap(),
            length,
        )?);
        cursor += 1;
    }
    Ok(IpcMessage::new(data, channels, regions))
}
