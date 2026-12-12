#![no_std]
extern crate alloc;
pub mod compat;
pub mod loader;
mod service;
use alloc::vec::Vec;
pub use compat::{
    account, control, cpu, events, interrupts, ipc, linux, log, mem, memory, object, paging, park,
    process, qemu, sched, smp, time, timer,
};
pub use dross_rt::println;
use dross_rt::{Error, Handle};

/// UTS namespace owned by this Unix environment, rather than global kernel state.
pub struct Environment {
    hostname: Vec<u8>,
    rootfs: Option<alloc::sync::Arc<memory::Memory>>,
}
impl Default for Environment {
    fn default() -> Self {
        Self {
            hostname: b"dross".to_vec(),
            rootfs: None,
        }
    }
}
impl Environment {
    pub fn rootfs(&mut self, handle: Handle) -> Result<(), Error> {
        let source = alloc::sync::Arc::new(memory::Memory::adopt(handle)?);
        let data = match source.readonly_bytes() {
            Ok(bytes) => {
                // The archive's own pages, for a program in it to be loaded from without a copy.
                linux::unix::vfs::root_image(bytes.as_ptr() as usize, source.clone());
                bytes
            }
            Err(_) => {
                let size = usize::try_from(source.size()).map_err(|_| Error::InvalidArgs)?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(size).map_err(|_| Error::NoMemory)?;
                bytes.resize(size, 0);
                source.read(0, &mut bytes)?;
                alloc::boxed::Box::leak(bytes.into_boxed_slice())
            }
        };
        linux::unix::vfs::init();
        linux::init_rootfs(data);
        self.rootfs = Some(source);
        Ok(())
    }

    pub fn with_hostname(hostname: &[u8]) -> Result<Self, Error> {
        if hostname.len() > 64 || hostname.contains(&0) {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            hostname: hostname.to_vec(),
            rootfs: None,
        })
    }
}
/// Serves one environment. Reply channels are closed after every call, including errors.
pub fn run(service: Handle, environment: Environment) -> Result<(), Error> {
    crate::service::run(service, None, environment)
}
/// Serve the explicit administration endpoint alongside launch and traps.
pub fn run_with_admin(service: Handle, admin: Handle, environment: Environment) -> Result<(), Error> {
    crate::service::run(service, Some(admin), environment)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hostname_bounds_and_uts_layout() {
        assert_eq!(
            Environment::with_hostname(&[b'x'; 65]).err(),
            Some(Error::InvalidArgs)
        );
        assert_eq!(
            Environment::with_hostname(b"bad\0name").err(),
            Some(Error::InvalidArgs)
        );
        let result = linux::utsname(b"served");
        assert_eq!(&result[..6], b"Linux\0");
        assert_eq!(&result[65..72], b"served\0");
        assert_eq!(
            &result[260..260 + crate::cpu::PLATFORM.len()],
            crate::cpu::PLATFORM
        );
        assert_eq!(result.len(), 390);
    }
}
