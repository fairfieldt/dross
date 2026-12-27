//! Read-only `programs` files endpoint backed by init's `files-image` store (`files-image-provider` in
//! init.conf). The launcher gets it through the service broker as `programs`; only paths below the
//! configured prefix are readable, writes are refused, and the store's limits and validation still apply.
use crate::images::{self, Content};
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    owned::{self, OwnedHandle},
    protocol::{
        directory::{self, Client as DirectoryClient},
        filesystem::{code, directory_ops, file_ops, open_flags, MAX_TRANSFER},
        frame::Frame,
        rpc::reply_message,
        schema,
    },
    thread, sys,
};

const INFO_BYTES: usize = 56;

struct Client {
    channel: OwnedHandle,
    protocol: u32,
    content: Option<Content>,
}

/// `files-image-provider CHANNEL NAME PREFIX`: takes the remaining end of `CHANNEL` (the broker's
/// admin connection), registers a read-only PROTOCOL_FILES provider `NAME` rooted at `PREFIX`, and serves it.
pub fn add(channel: Handle, name: &str, prefix: &str) -> bool {
    if !dross_rt::deploy::valid_prefix(prefix)
        || !images::serves_prefix(prefix)
        || name.is_empty()
        || name.len() > schema::MAX_NAME_BYTES
        || !name.bytes().all(|b| b.is_ascii_graphic())
    {
        return false;
    }
    let name = String::from(name);
    let prefix = String::from(prefix);
    match thread::spawn(u64::MAX, move || serve(channel, &name, &prefix)) {
        Ok(handle) => {
            let _ = sys::close(handle);
            true
        }
        Err(_) => false,
    }
}

fn serve(channel: Handle, name: &str, prefix: &str) {
    // SAFETY: init gives this provider the sole ownership of the remaining channel end.
    let admin = unsafe { OwnedHandle::from_raw(channel) };
    let mut admin = DirectoryClient::resumed(admin);
    let (ours, theirs) = match sys::channel_create() {
        Ok(pair) => pair,
        Err(_) => return,
    };
    let theirs: OwnedHandle = unsafe { OwnedHandle::from_raw(theirs) };
    let deadline = Deadline::from_now(Duration::from_secs(10));
    if admin
        .register(name, schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, theirs, deadline)
        .is_err()
    {
        let _ = sys::close(ours);
        return;
    }
    // The admin connection stays open for as long as the provider exists.
    let _admin = admin;
    let control: OwnedHandle = unsafe { OwnedHandle::from_raw(ours) };
    let mut clients: Vec<Client> = Vec::new();
    loop {
        while let Ok(message) = owned::receive(control.as_handle(), Deadline::IMMEDIATE) {
            let Ok(offer) = directory::decode_offer(message) else { continue };
            let accepted = offer.protocol == schema::PROTOCOL_FILES && clients.len() < 32;
            if let Ok(reply) = directory::offer_reply(
                offer.id,
                if accepted { schema::STATUS_OK } else { schema::STATUS_UNAVAILABLE },
            ) {
                let sent = owned::try_send(control.as_handle(), reply).is_ok();
                if accepted && sent {
                    clients.push(Client { channel: offer.endpoint, protocol: offer.protocol, content: None });
                }
            }
        }
        let mut at = 0;
        while at < clients.len() {
            let mut keep = true;
            loop {
                let message = match owned::receive(clients[at].channel.as_handle(), Deadline::IMMEDIATE) {
                    Ok(message) => message,
                    Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                    Err(_) => {
                        keep = false;
                        break;
                    }
                };
                let protocol = clients[at].protocol;
                let (answered, opened) = answer(&mut clients[at], &message, protocol, prefix);
                drop(message);
                if let Some(file) = opened {
                    if clients.len() < 32 {
                        clients.push(file);
                    }
                }
                if matches!(answered, Answer::Closed) {
                    keep = false;
                    break;
                }
            }
            if keep {
                at += 1;
            } else {
                clients.remove(at);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}

enum Answer {
    Continued,
    Closed,
}

fn answer(client: &mut Client, message: &owned::Message, protocol: u32, prefix: &str) -> (Answer, Option<Client>) {
    let Ok(frame) = Frame::parse(message.bytes(), message.handle_count()) else {
        return (Answer::Closed, None);
    };
    if frame.header.kind != schema::KIND_REQUEST
        || !frame.header.supported(protocol, 1)
        || frame.header.handle_count != 0
    {
        return (Answer::Closed, None);
    }
    let ordinal = frame.header.ordinal;
    let id = frame.header.request_id;
    let body = frame.body;
    let (wire, payload, attach, opened) = match protocol {
        schema::PROTOCOL_FILES => match ordinal {
            directory_ops::OPEN_FILE => {
                if body.len() < 12 {
                    (code::INVALID, Vec::new(), None, None)
                } else {
                    let flags = u32::from_le_bytes(body[8..12].try_into().unwrap());
                    match core::str::from_utf8(&body[12..]) {
                        Ok(path) if flags == open_flags::READ && valid_relative(path) => {
                            match images::content(&absolute(prefix, path)) {
                                Some(content) => {
                                    match sys::channel_create() {
                                        Ok((client_end, server_end)) => {
                                            let attach = unsafe { OwnedHandle::from_raw(client_end) };
                                            let file = Client {
                                                channel: unsafe { OwnedHandle::from_raw(server_end) },
                                                protocol: schema::PROTOCOL_FILE,
                                                content: Some(content),
                                            };
                                            (code::OK, Vec::new(), Some(attach), Some(file))
                                        }
                                        Err(_) => (code::FAILED, Vec::new(), None, None),
                                    }
                                }
                                None => (code::NOT_FOUND, Vec::new(), None, None),
                            }
                        }
                        Ok(_) => (code::DENIED, Vec::new(), None, None),
                        Err(_) => (code::INVALID, Vec::new(), None, None),
                    }
                }
            }
            directory_ops::INFO => {
                if body.len() < 8 {
                    (code::INVALID, Vec::new(), None, None)
                } else {
                    match core::str::from_utf8(&body[8..]).ok().filter(|p| valid_relative(p))
                        .and_then(|p| images::content(&absolute(prefix, p)))
                    {
                        Some(content) => (code::OK, info(content.len()), None, None),
                        None => (code::NOT_FOUND, Vec::new(), None, None),
                    }
                }
            }
            _ => (code::DENIED, Vec::new(), None, None),
        },
        schema::PROTOCOL_FILE => match ordinal {
            file_ops::READ if body.len() >= 20 => {
                let offset = u64::from_le_bytes(body[8..16].try_into().unwrap());
                let count = u32::from_le_bytes(body[16..20].try_into().unwrap()) as usize;
                let count = count.min(MAX_TRANSFER);
                match client.content.as_ref().and_then(|content| content.read(offset, count)) {
                    Some(bytes) => (code::OK, bytes, None, None),
                    None => (code::FAILED, Vec::new(), None, None),
                }
            }
            file_ops::INFO if body.len() >= 8 => {
                let size = client.content.as_ref().map_or(0, Content::len);
                (code::OK, info(size), None, None)
            }
            _ => (code::DENIED, Vec::new(), None, None),
        },
        _ => return (Answer::Closed, None),
    };
    if !send_reply(&client.channel, protocol, ordinal, id, wire, &payload, attach) {
        return (Answer::Closed, None);
    }
    (Answer::Continued, opened)
}

fn valid_relative(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\')
}

fn absolute(prefix: &str, path: &str) -> String {
    format!("{prefix}/{path}")
}

fn info(size: u64) -> Vec<u8> {
    let mut out = Vec::new();
    out.resize(INFO_BYTES, 0);
    // inode, accessed, modified and mode are stable placeholders; the launcher needs size and a file mode.
    out[8..16].copy_from_slice(&size.to_le_bytes());
    out[16..24].copy_from_slice(&1u64.to_le_bytes());
    out[24..32].copy_from_slice(&1u64.to_le_bytes());
    out[40..44].copy_from_slice(&0o100644u32.to_le_bytes());
    out
}

fn send_reply(
    channel: &OwnedHandle,
    protocol: u32,
    ordinal: u32,
    id: u64,
    wire: i32,
    payload: &[u8],
    attach: Option<OwnedHandle>,
) -> bool {
    let mut body = Vec::new();
    if body.try_reserve_exact(4 + payload.len()).is_err() {
        return false;
    }
    body.extend_from_slice(&wire.to_le_bytes());
    body.extend_from_slice(payload);
    let attached = usize::from(attach.is_some());
    let Ok(message) = reply_message(protocol, ordinal, id, 0, &body, attached) else {
        return false;
    };
    let mut handles = [Handle(0); 1];
    if let Some(handle) = &attach {
        handles[0] = handle.as_handle().as_raw();
    }
    if sys::channel_write(channel.as_handle().as_raw(), message.bytes(), &handles[..attached]).is_err() {
        return false;
    }
    if let Some(handle) = attach {
        let _ = handle.into_raw();
    }
    true
}
