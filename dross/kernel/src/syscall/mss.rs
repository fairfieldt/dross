//! Fixed status-only MSS startup boundary. Firmware execution requires the held
//! process-bound power owner and accepted independent finite watchdog.
use crate::{
    memory::Memory,
    object::{Object, get_obj},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use dross_abi::{Error, rights};

/// Status only: no transport, epoch, physical address or writable memory output.
pub(super) fn start(
    process: &Arc<Process>,
    args: [u64; 6],
    run: impl FnOnce(&Arc<Process>, &Resource, Arc<Memory>, Arc<Memory>) -> Result<(), Error>,
) -> Result<u64, Error> {
    if args[3..].iter().any(|&n| n != 0) {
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
        crate::println!("qcom-mss-dispatch: refused authority extent");
        return Err(Error::AccessDenied);
    }
    let immutable = |name: &str, handle: u64| -> Result<Arc<Memory>, Error> {
        let entry = handles.get(u32::try_from(handle).map_err(|_| Error::BadHandle)?)?;
        let Object::Memory(memory) = &entry.object else {
            return Err(Error::WrongType);
        };
        if entry.rights & rights::READ == 0
            || entry.rights & rights::WRITE != 0
            || !memory.is_immutable()
            || memory.writable()
        {
            crate::println!(
                "qcom-mss-dispatch: refused {name} rights={:x} immutable={} writable={}",
                entry.rights,
                memory.is_immutable(),
                memory.writable()
            );
            return Err(Error::AccessDenied);
        }
        Ok(memory.clone())
    };
    let mba = immutable("MBA", args[1])?;
    let bundle = immutable("bundle", args[2])?;
    drop(handles);
    run(process, &authority, mba, bundle)
        .inspect_err(|error| crate::println!("qcom-mss-dispatch: backend refused {error:?}"))
        .map(|_| 0)
}
