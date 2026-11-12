//! Fixed mandatory-asset discovery; no packet/address/deadline operands.
use crate::{object::{Object,get_obj},process::Process,resource::{Kind,Resource},memory::Memory};
use alloc::sync::Arc;
use dross_abi::{Error,rights};
pub(super) struct Inputs{pub authority:Arc<Resource>,pub wlan:Arc<Memory>}
pub(super) fn inputs(process:&Arc<Process>,args:[u64;6])->Result<Inputs,Error>{
 if args[2..].iter().any(|n|*n!=0){return Err(Error::InvalidArgs)}
 let handles=process.handles.lock();
 let authority=get_obj!(handles,u32::try_from(args[0]).map_err(|_|Error::BadHandle)?,Resource,rights::WRITE)?;
 if authority.kind!=Kind::WlfwDiscovery{return Err(Error::WrongType)}
 if authority.base!=1||authority.size!=1{return Err(Error::AccessDenied)}
 let handle=u32::try_from(args[1]).map_err(|_|Error::BadHandle)?;
 let wlan=get_obj!(handles,handle,Memory,rights::READ)?;
 if handles.get(handle)?.rights&rights::WRITE!=0||!wlan.is_immutable()||wlan.writable(){return Err(Error::AccessDenied)}
 if wlan.size()!=3035876&&wlan.size()!=3039232{return Err(Error::InvalidArgs)}
 drop(handles);Ok(Inputs{authority,wlan})
}
