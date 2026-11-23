//! Administration of one unixd process. Keep this endpoint separate from its
//! launch/supervisor endpoint. Possession is the authority to change its namespace.

use crate::{Error, Handle, owned::{Channel, OwnedHandle}, sys};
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

/// The provider handle stays with its owner on every outcome. A deadline or
/// lost reply after the send leaves the operation's outcome uncertain.
fn change_namespace(admin: Handle, number: u64, service: Handle, body: &[u8]) -> Result<(), Error> {
    let rights = rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE;
    // SAFETY: duplication yields a new, uniquely owned slot.
    let provider = unsafe { OwnedHandle::from_raw(sys::dup(service, rights)?) };
    request(admin, number, body, provider)
}

fn request(admin: Handle, number: u64, body: &[u8], attachment: OwnedHandle) -> Result<(), Error> {
    if body.len() > MSG_BYTES - wire::REQUEST_BYTES {
        return Err(Error::InvalidArgs);
    }
    let mut bytes = alloc::vec::Vec::new();
    bytes.try_reserve_exact(wire::REQUEST_BYTES + body.len()).map_err(|_| Error::NoMemory)?;
    bytes.extend_from_slice(&wire::Request {
        number,
        pid: 0,
        tid: 0,
        args: [body.len() as u64, 0, 0, 0, 0, 0],
    }.encode());
    bytes.extend_from_slice(body);

    let (reply, receiver) = Channel::pair()?;
    sys::channel_write(admin, &bytes, &[receiver.as_handle().as_raw(), attachment.as_handle().as_raw()])?;
    let _ = receiver.into_raw();
    let _ = attachment.into_raw();
    let mut status = [0; 8];
    if sys::channel_read(reply.as_handle().as_raw(), &mut status, &mut [], sys::after_ms(30_000))? != (8, 0) {
        return Err(Error::InvalidArgs);
    }
    match i64::from_le_bytes(status) {
        0 => Ok(()),
        value => Err(Error::from_status(value).unwrap_or(Error::InvalidArgs)),
    }
}
