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
pub fn publish_acpi(admin: Handle, table: Handle, length: u64, signature: &str) -> Result<(), Error> {
    if signature.len() != 4 || !signature.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return Err(Error::InvalidArgs);
    }
    let path = alloc::format!("/sys/firmware/acpi/tables/{signature}");
    // SAFETY: duplication yields a new slot with no write access.
    let table = unsafe { OwnedHandle::from_raw(sys::dup(table, rights::READ | rights::MAP | rights::TRANSFER)?) };
    exchange(admin, wire::PUBLISH, path.as_bytes(), length, table)
}

fn request(admin: Handle, number: u64, body: &[u8], attachment: OwnedHandle) -> Result<(), Error> {
    exchange(admin, number, body, 0, attachment)
}

fn exchange(admin: Handle, number: u64, body: &[u8], arg: u64, attachment: OwnedHandle) -> Result<(), Error> {
    if body.len() > MSG_BYTES - wire::REQUEST_BYTES {
        return Err(Error::InvalidArgs);
    }
    let mut bytes = alloc::vec::Vec::new();
    bytes.try_reserve_exact(wire::REQUEST_BYTES + body.len()).map_err(|_| Error::NoMemory)?;
    bytes.extend_from_slice(&wire::Request {
        number,
        pid: 0,
        tid: 0,
        args: [body.len() as u64, arg, 0, 0, 0, 0],
    }.encode());
    bytes.extend_from_slice(body);

    let (reply, receiver) = Channel::pair()?;
    sys::channel_write(admin, &bytes, &[receiver.as_handle().as_raw(), attachment.as_handle().as_raw()])?;
    let _ = receiver.into_raw();
    let _ = attachment.into_raw();
    let mut status = [0; 8];
    let timeout_ms = if number == wire::TERMINATE { 2_000 } else { 30_000 };
    if sys::channel_read(reply.as_handle().as_raw(), &mut status, &mut [], sys::after_ms(timeout_ms))? != (8, 0) {
        return Err(Error::InvalidArgs);
    }
    match i64::from_le_bytes(status) {
        0 => Ok(()),
        value => Err(Error::from_status(value).unwrap_or(Error::InvalidArgs)),
    }
}
