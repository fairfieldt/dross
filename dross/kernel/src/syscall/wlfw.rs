//! Mandatory immutable assets (wlanmdsp, board data) + a sealed backing (its publisher may be another process), no raw operands.
use crate::{memory::Memory, process::Process, resource::Resource};
use alloc::sync::Arc;
use dross_abi::Error;
#[cfg(target_arch = "aarch64")]
pub(super) struct Inputs {
    pub authority: Arc<Resource>,
    pub wlan: Arc<Memory>,
    pub board: Arc<Memory>,
    pub backing: Arc<crate::board::qcom_rmtfs::Backing>,
    pub reserved: super::rmtfs::ReservedInputs,
}
#[cfg(not(target_arch = "aarch64"))]
pub(super) struct Inputs;
#[cfg(not(target_arch = "aarch64"))]
pub(super) fn inputs(_: &Arc<Process>, _: [u64; 6]) -> Result<Inputs, Error> {
    Err(Error::NotSupported)
}
#[cfg(target_arch = "aarch64")]
pub(super) fn inputs(process: &Arc<Process>, args: [u64; 6]) -> Result<Inputs, Error> {
    use crate::{object::get_obj, resource::Kind};
    use dross_abi::rights;
    if args[4..].iter().any(|n| *n != 0) {
        return Err(Error::InvalidArgs);
    }
    // authority, wlanmdsp, sealed backing, board data.
    let mut ids = [0; 4];
    for (i, n) in ids.iter_mut().enumerate() {
        *n = u32::try_from(args[i]).map_err(|_| Error::BadHandle)?;
    }
    if ids.iter().enumerate().any(|(i, h)| ids[..i].contains(h)) {
        return Err(Error::InvalidArgs);
    }
    let mut table = process.handles.lock();
    let authority = get_obj!(table, ids[0], Resource, rights::WRITE)?;
    if authority.kind != Kind::WlfwDiscovery {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    let wlan = get_obj!(table, ids[1], Memory, rights::READ)?;
    if table.get(ids[1])?.rights & rights::WRITE != 0 || !wlan.is_immutable() || wlan.writable() {
        return Err(Error::AccessDenied);
    }
    if wlan.size() != 3035876 && wlan.size() != 3039232 {
        return Err(Error::InvalidArgs);
    }
    let board = get_obj!(table, ids[3], Memory, rights::READ)?;
    if table.get(ids[3])?.rights & rights::WRITE != 0 || !board.is_immutable() || board.writable() {
        return Err(Error::AccessDenied);
    }
    let backing = get_obj!(table, ids[2], RmtfsBacking, rights::READ | rights::WRITE)?;
    let reserved = super::rmtfs::ReservedInputs::reserve(process, &mut table, &ids[2..3])?;
    Ok(Inputs {
        authority,
        wlan,
        board,
        backing,
        reserved,
    })
}
