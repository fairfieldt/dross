//! Native virtual address layout. Board MMIO addresses are not user addresses.
#[cfg(target_arch = "riscv64")]
pub const DIRECT_MAP: u64 = 0xffff_ffc0_0000_0000;
#[cfg(not(target_arch = "riscv64"))]
pub const DIRECT_MAP: u64 = 0xffff_8000_0000_0000;
// RV64: Sv39's lower half, 256 GiB, less the one GiB at 2 GiB where the kernel keeps the supervisor-only identity
// mapping of its linked image (USER_HOLE): nothing of a process's is ever placed there.
#[cfg(target_arch = "riscv64")]
pub const USER_TOP: u64 = 0x40_0000_0000;
#[cfg(not(target_arch = "riscv64"))]
pub const USER_TOP: u64 = 0x0000_8000_0000_0000;
/// The part below USER_TOP that is never a process's: start and end (empty where there is none).
#[cfg(target_arch = "riscv64")]
pub const USER_HOLE: (u64, u64) = (0x8000_0000, 0xc000_0000);
#[cfg(not(target_arch = "riscv64"))]
pub const USER_HOLE: (u64, u64) = (0, 0);
/// Whether [start, end) touches USER_HOLE.
pub const fn in_user_hole(start: u64, end: u64) -> bool {
    start < USER_HOLE.1 && end > USER_HOLE.0
}
pub const STACK_TOP: u64 = USER_TOP - 0x10000;
#[cfg(target_arch = "riscv64")]
pub const AUTO_BASE: u64 = 0x1000_0000;
#[cfg(not(target_arch = "riscv64"))]
pub const AUTO_BASE: u64 = 0x0000_1000_0000_0000;
