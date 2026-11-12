//! Fixed discovery authority boundary. No packet/address/deadline operands.
use crate::{
    object::get_obj,
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use dross_abi::{Error, rights};
pub(super) fn authority(process: &Arc<Process>, args: [u64; 6]) -> Result<Arc<Resource>, Error> {
    if args[1..].iter().any(|n| *n != 0) {
        return Err(Error::InvalidArgs);
    }
    let authority = get_obj!(
        process.handles.lock(),
        u32::try_from(args[0]).map_err(|_| Error::BadHandle)?,
        Resource,
        rights::WRITE
    )?;
    if authority.kind != Kind::WlfwDiscovery {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    Ok(authority)
}
