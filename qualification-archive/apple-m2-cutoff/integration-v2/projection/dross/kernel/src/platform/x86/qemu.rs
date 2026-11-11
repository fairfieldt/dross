//! QEMU's `isa-debug-exit` device at port 0xf4: QEMU exits with status 33 for success, 35 for failure.

use x86_64::instructions::port::Port;

/// Ends QEMU. Only for a guest: nothing on real hardware is known to be at the port.
pub fn debug_exit(success: bool) {
    // SAFETY: QEMU's debug-exit port; callers check for a hypervisor, so real hardware never gets here.
    unsafe { Port::<u32>::new(0xf4).write(if success { 0x10 } else { 0x11 }) };
}
