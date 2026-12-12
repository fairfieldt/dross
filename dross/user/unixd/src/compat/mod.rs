//! Native mechanisms used by the userspace Unix policy.
pub mod account;
pub mod control;
pub mod cpu;
pub mod elf;
pub mod events;
pub mod interrupts;
pub mod ipc;
pub(crate) mod lifecycle;
pub mod linux;
pub mod lock;
pub mod log;
pub mod mem;
pub mod memory;
pub mod object;
pub mod paging;
pub mod park;
pub mod process;
pub mod qemu;
pub mod sched;
pub mod smp;
pub mod time;
pub mod timer;

pub fn initialize_system(handle: dross_rt::Handle) -> Result<(), dross_abi::Error> {
    mem::initialize(handle)
}
