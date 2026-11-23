//! Administration of one unixd process. Keep this endpoint separate from its
//! launch/supervisor endpoint. Possession is the authority to change its namespace.

use crate::{
    Error, Handle,
    owned::{Channel, OwnedHandle},
    sys,
};
use dross_abi::{MSG_BYTES, personality as wire, rights};

/// Opt in to a separate control route for the remaining kernel adapters.
/// Init retains the only machine resource used here.
pub fn register_compatibility(system: Handle, launch: Handle, admin: Handle) -> Result<(), Error> {
    sys::raw(
        dross_abi::sys::PERSONALITY_REGISTER,
        [system.0 as u64, launch.0 as u64, admin.0 as u64, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn mount(admin: Handle, service: Handle, path: &str) -> Result<(), Error> {
    change_namespace(admin, wire::MOUNT, service, path.as_bytes())
}

pub fn register_net(admin: Handle, service: Handle) -> Result<(), Error> {
    change_namespace(admin, wire::NET_REGISTER, service, &[])
}

/// Drain the Unix mounts belonging to this admin endpoint.
pub fn unmount(admin: Handle, deadline: u64) -> Result<(), wire::UnmountError> {
    use wire::UnmountError::Transport;
    let now = sys::clock();
    let deadline = deadline.min(now.saturating_add(wire::UNMOUNT_NS));
    if deadline <= now {
        return Err(Transport(Error::TimedOut));
    }
    let request = wire::Request { number: wire::UNMOUNT, pid: 0, tid: 0, args: [0, deadline, 0, 0, 0, 0] };
    let (reply, receiver) = Channel::pair().map_err(Transport)?;
    sys::channel_write(admin, &request.encode(), &[receiver.as_handle().as_raw()]).map_err(Transport)?;
    let _ = receiver.into_raw();
    let mut bytes = [0; 16];
    let until = deadline.saturating_add(wire::UNMOUNT_REPLY_GRACE_NS);
    let (n, h) = sys::channel_read(reply.as_handle().as_raw(), &mut bytes, &mut [], until).map_err(Transport)?;
    wire::decode_unmount_reply(&bytes[..n], h)
}

/// Ask this instance to deliver SIGTERM. The process capability stays with its owner.
pub fn terminate(admin: Handle, process: Handle) -> Result<(), Error> {
    // SAFETY: duplication yields a new, uniquely owned slot.
    let target = unsafe { OwnedHandle::from_raw(sys::dup(process, rights::READ | rights::TRANSFER)?) };
    request(admin, wire::TERMINATE, &[], target)
}

/// The provider handle stays with its owner on every outcome. A deadline or
/// lost reply after the send leaves the operation's outcome uncertain.
fn change_namespace(admin: Handle, number: u64, service: Handle, body: &[u8]) -> Result<(), Error> {
    let rights = rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE;
    // SAFETY: duplication yields a new, uniquely owned slot.
    let provider = unsafe { OwnedHandle::from_raw(sys::dup(service, rights)?) };
    request(admin, number, body, provider)
}

/// Publish the exact bytes of one ACPI table inside this instance.
pub fn publish_acpi(
    admin: Handle,
    table: Handle,
    length: u64,
    signature: &str,
) -> Result<(), Error> {
    if signature.len() != 4
        || !signature
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(Error::InvalidArgs);
    }
    let path = alloc::format!("/sys/firmware/acpi/tables/{signature}");
    // SAFETY: duplication yields a new slot with no write access.
    let table = unsafe {
        OwnedHandle::from_raw(sys::dup(
            table,
            rights::READ | rights::MAP | rights::TRANSFER,
        )?)
    };
    exchange(admin, wire::PUBLISH, path.as_bytes(), length, table)
}

fn request(admin: Handle, number: u64, body: &[u8], attachment: OwnedHandle) -> Result<(), Error> {
    exchange(admin, number, body, 0, attachment)
}

fn exchange(
    admin: Handle,
    number: u64,
    body: &[u8],
    arg: u64,
    attachment: OwnedHandle,
) -> Result<(), Error> {
    let reply = send(admin, number, body, arg, Some(attachment))?;
    let mut bytes = [0; 8];
    let timeout_ms = if number == wire::TERMINATE { 2_000 } else { 30_000 };
    if sys::channel_read(
        reply.as_handle().as_raw(),
        &mut bytes,
        &mut [],
        sys::after_ms(timeout_ms),
    )? != (8, 0)
    {
        return Err(Error::InvalidArgs);
    }
    status(&bytes)
}

/// Read an executable from this instance's namespace and return its exact
/// file length alongside the page-rounded Memory handle.
pub fn image(admin: Handle, path: &str) -> Result<(Handle, u64), Error> {
    let reply = send(admin, wire::IMAGE, path.as_bytes(), 0, None)?;
    let mut bytes = [0; 16];
    let mut attachments = [Handle(0)];
    let (length, count) = sys::channel_read(
        reply.as_handle().as_raw(),
        &mut bytes,
        &mut attachments,
        sys::after_ms(30_000),
    )?;
    // SAFETY: a successful receive publishes new, uniquely owned slots.
    let memory: Option<OwnedHandle> = (count == 1).then(|| unsafe { OwnedHandle::from_raw(attachments[0]) });
    if length < 8 {
        return Err(Error::InvalidArgs);
    }
    status(bytes[..8].try_into().unwrap())?;
    let memory = memory.ok_or(Error::InvalidArgs)?;
    if length != 16 {
        return Err(Error::InvalidArgs);
    }
    let file_bytes = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    if file_bytes > sys::mem_size(memory.as_handle().as_raw())? {
        return Err(Error::InvalidArgs);
    }
    Ok((memory.into_raw(), file_bytes))
}

fn send(
    admin: Handle,
    number: u64,
    body: &[u8],
    arg: u64,
    attachment: Option<OwnedHandle>,
) -> Result<Channel, Error> {
    if body.len() > MSG_BYTES - wire::REQUEST_BYTES {
        return Err(Error::InvalidArgs);
    }
    let mut bytes = alloc::vec::Vec::new();
    bytes
        .try_reserve_exact(wire::REQUEST_BYTES + body.len())
        .map_err(|_| Error::NoMemory)?;
    bytes.extend_from_slice(
        &wire::Request {
            number,
            pid: 0,
            tid: 0,
            args: [body.len() as u64, arg, 0, 0, 0, 0],
        }
        .encode(),
    );
    bytes.extend_from_slice(body);

    let (reply, receiver) = Channel::pair()?;
    let handles = [
        receiver.as_handle().as_raw(),
        attachment
            .as_ref()
            .map_or(Handle(0), |h| h.as_handle().as_raw()),
    ];
    sys::channel_write(
        admin,
        &bytes,
        &handles[..1 + usize::from(attachment.is_some())],
    )?;
    let _ = receiver.into_raw();
    if let Some(attachment) = attachment {
        let _ = attachment.into_raw();
    }
    Ok(reply)
}

fn status(bytes: &[u8; 8]) -> Result<(), Error> {
    match i64::from_le_bytes(*bytes) {
        0 => Ok(()),
        value => Err(Error::from_status(value).unwrap_or(Error::InvalidArgs)),
    }
}
