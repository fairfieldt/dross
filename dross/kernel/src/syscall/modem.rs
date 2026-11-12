//! MODEM_ATTACH / MODEM_SERVE: the modem's QRTR edge as a handle a program
//! holds, and the bounded step that keeps it alive.
use crate::{
    object::{get_obj, Object},
    process::Process,
    resource::Kind,
};
use alloc::sync::Arc;
use dross_abi::{rights, Error};

/// The fixed `MssStart` authority, and nothing else.
///
/// There are no operands because there is nothing to choose: a link attaches to
/// the retained session of this epoch, and there is one of those. The receipts
/// that make attaching safe are taken in the session module, beside the ones the
/// Wi-Fi path goes through, so a modem that is not qualified or not owned is
/// refused the same way by both doors.
#[cfg(target_arch = "aarch64")]
pub(super) fn attach(
    process: &Arc<Process>,
    args: [u64; 6],
) -> Result<Arc<crate::board::qcom_modem::Link>, Error> {
    if args[1..].iter().any(|&n| n != 0) {
        return Err(Error::InvalidArgs);
    }
    let handles = process.handles.lock();
    let authority = get_obj!(
        handles,
        u32::try_from(args[0]).map_err(|_| Error::BadHandle)?,
        Resource,
        rights::WRITE
    )?;
    if authority.kind != Kind::MssStart {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        crate::println!("qcom-modem: refused authority extent");
        return Err(Error::AccessDenied);
    }
    drop(handles);
    crate::board::qcom_modem::attach(process)
}

/// A local port on a service the modem announced. No memory operands: a port is
/// a number the router hands out and nothing else.
#[cfg(target_arch = "aarch64")]
pub(super) fn open(process: &Arc<Process>, args: [u64; 6]) -> Result<u64, Error> {
    if args[2..].iter().any(|&n| n != 0) {
        return Err(Error::InvalidArgs);
    }
    let link = link(process, args[0])?;
    let service = u32::try_from(args[1]).map_err(|_| Error::InvalidArgs)?;
    crate::board::qcom_modem::open(&link, service).map(u64::from)
}

/// One datagram out. The request is read-only and immutable for the call: the
/// peer may still be reading it when this returns, because returning means
/// queued, and a caller that could write into it afterwards would be racing a
/// modem.
#[cfg(target_arch = "aarch64")]
pub(super) fn send(process: &Arc<Process>, args: [u64; 6]) -> Result<u64, Error> {
    if args[3..].iter().any(|&n| n != 0) {
        return Err(Error::InvalidArgs);
    }
    let link = link(process, args[0])?;
    let port = u32::try_from(args[1]).map_err(|_| Error::InvalidArgs)?;
    let handles = process.handles.lock();
    let request = {
        let handle = u32::try_from(args[2]).map_err(|_| Error::BadHandle)?;
        let entry = handles.get(handle)?;
        let Object::Memory(memory) = &entry.object else {
            return Err(Error::WrongType);
        };
        if entry.rights & rights::READ == 0
            || entry.rights & rights::WRITE != 0
            || !memory.is_immutable()
            || memory.writable()
        {
            return Err(Error::AccessDenied);
        }
        memory.clone()
    };
    drop(handles);
    let size = request.size() as usize;
    let mut body = alloc::vec![0u8; size];
    request.read(0, &mut body)?;
    crate::board::qcom_modem::send(&link, port, &body)
}

/// One datagram from a port's queue into a writable buffer.
#[cfg(target_arch = "aarch64")]
pub(super) fn receive(process: &Arc<Process>, args: [u64; 6]) -> Result<u64, Error> {
    if args[3..].iter().any(|&n| n != 0) {
        return Err(Error::InvalidArgs);
    }
    let link = link(process, args[0])?;
    let port = u32::try_from(args[1]).map_err(|_| Error::InvalidArgs)?;
    let out = {
        let handles = process.handles.lock();
        let handle = u32::try_from(args[2]).map_err(|_| Error::BadHandle)?;
        let entry = handles.get(handle)?;
        let Object::Memory(memory) = &entry.object else {
            return Err(Error::WrongType);
        };
        if entry.rights & rights::WRITE == 0 {
            return Err(Error::AccessDenied);
        }
        memory.clone()
    };
    crate::board::qcom_modem::receive(&link, port, &out)
}

/// The link every QRTR call is made on. Read is enough: none of these change
/// what the link is, only what passes over it.
#[cfg(target_arch = "aarch64")]
fn link(process: &Arc<Process>, handle: u64) -> Result<Arc<crate::board::qcom_modem::Link>, Error> {
    let handles = process.handles.lock();
    let link = get_obj!(
        handles,
        u32::try_from(handle).map_err(|_| Error::BadHandle)?,
        ModemLink,
        rights::READ
    )?;
    Ok(link)
}

/// One bounded pass over a link the caller already holds.
///
/// The bound is the caller's, and the window the runtime grants is the smaller
/// of the two - which is why reaching it is a completion rather than a timeout,
/// and why the return value counts work instead of saying whether the link was
/// healthy. A caller that wants a service to appear calls this again; a caller
/// that stops calling has stopped the step, not broken it.
#[cfg(target_arch = "aarch64")]
pub(super) fn serve(process: &Arc<Process>, args: [u64; 6]) -> Result<u64, Error> {
    if args[2..].iter().any(|&n| n != 0) {
        return Err(Error::InvalidArgs);
    }
    let link = link(process, args[0])?;
    crate::board::qcom_modem::serve(&link, args[1])
}

/// Any other architecture has no modem to attach to, and says so at the door
/// rather than handing back a link that could never step.
#[cfg(not(target_arch = "aarch64"))]
pub(super) fn serve(_: &Arc<Process>, _: [u64; 6]) -> Result<u64, Error> {
    Err(Error::NotSupported)
}

#[cfg(not(target_arch = "aarch64"))]
pub(super) fn open(_: &Arc<Process>, _: [u64; 6]) -> Result<u64, Error> {
    Err(Error::NotSupported)
}

#[cfg(not(target_arch = "aarch64"))]
pub(super) fn send(_: &Arc<Process>, _: [u64; 6]) -> Result<u64, Error> {
    Err(Error::NotSupported)
}

#[cfg(not(target_arch = "aarch64"))]
pub(super) fn receive(_: &Arc<Process>, _: [u64; 6]) -> Result<u64, Error> {
    Err(Error::NotSupported)
}
