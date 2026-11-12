//! MODEM_ATTACH / MODEM_SERVE: the modem's QRTR edge as a handle a program
//! holds, and the bounded step that keeps it alive.
use crate::{
    object::get_obj,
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
    let link = {
        let handles = process.handles.lock();
        get_obj!(
            handles,
            u32::try_from(args[0]).map_err(|_| Error::BadHandle)?,
            ModemLink,
            rights::READ
        )?
    };
    crate::board::qcom_modem::serve(&link, args[1])
}

/// Any other architecture has no modem to attach to, and says so at the door
/// rather than handing back a link that could never step.
#[cfg(not(target_arch = "aarch64"))]
pub(super) fn serve(_: &Arc<Process>, _: [u64; 6]) -> Result<u64, Error> {
    Err(Error::NotSupported)
}
