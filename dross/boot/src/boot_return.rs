//! Optional pre-ExitBootServices return selection. No runtime mappings or guest EFI API.
use alloc::{format, string::String};
use bootinfo::Module;
use uefi::{cstr16, runtime::{self, VariableAttributes as A, VariableVendor}, Status};
use crate::return_policy::{Error, Key, Policy, Variable, Variables};

struct Firmware;
impl Variables for Firmware {
    fn get(&mut self, key: Key) -> Result<Option<Variable>, Error> {
        let option;
        let name = match key {
            Key::Current => cstr16!("BootCurrent"),
            Key::Next => cstr16!("BootNext"),
            Key::Option(n) => {
                option = uefi::CString16::try_from(format!("Boot{n:04X}").as_str()).map_err(|_| Error::Read)?;
                option.as_ref()
            }
        };
        // Fixed bound: malformed/oversize firmware variables fail before any write.
        let mut data = alloc::vec![0; crate::return_policy::MAX_OPTION];
        match runtime::get_variable(name, &VariableVendor::GLOBAL_VARIABLE, &mut data) {
            Ok((bytes, attributes)) => Ok(Some(Variable { attributes: attributes.bits(), data: bytes.to_vec() })),
            Err(e) if e.status() == Status::NOT_FOUND => Ok(None),
            Err(_) => Err(Error::Read),
        }
    }
    fn set_next(&mut self, number: u16) -> Result<(), Error> {
        runtime::set_variable(cstr16!("BootNext"), &VariableVendor::GLOBAL_VARIABLE,
            A::NON_VOLATILE | A::BOOTSERVICE_ACCESS | A::RUNTIME_ACCESS,
            &number.to_le_bytes()).map_err(|_| Error::Write)
    }
}

/// Reuse the policy's loader-owned pages as a read-only status handoff to init.
/// No status can be supplied by the bundle; only a successful readback creates it.
pub fn prepare(modules: &mut [Module]) -> Result<(), Error> {
    if modules.iter().any(|m| m.name() == "boot.return.status") { return Err(Error::Malformed); }
    let mut policies = modules.iter_mut().filter(|m| m.name() == "boot.return");
    let Some(module) = policies.next() else { return Ok(()); };
    if policies.next().is_some() || module.size > (36 + 2 * crate::return_policy::MAX_OPTION) as u64 { return Err(Error::Malformed); }
    // SAFETY: modules are in loader-owned identity-mapped allocations, prior to ExitBootServices.
    let bytes = unsafe { core::slice::from_raw_parts_mut(module.phys as *mut u8, module.size as usize) };
    let policy = Policy::parse(bytes)?;
    let token: String = policy.token.iter().map(|b| format!("{b:02x}")).collect();
    let status = format!("boot-return-v1 {token} {:04X} {:04X} armed", policy.current, policy.target);
    if status.len() > bytes.len() { return Err(Error::Malformed); }
    policy.arm(&mut Firmware)?;
    bytes.fill(0);
    bytes[..status.len()].copy_from_slice(status.as_bytes());
    module.size = status.len() as u64;
    module.name.fill(0);
    module.name[..18].copy_from_slice(b"boot.return.status");
    log::info!("{status}");
    Ok(())
}
