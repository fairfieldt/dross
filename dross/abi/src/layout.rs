//! Native virtual address layout. Board MMIO addresses are not user addresses.
#[cfg(target_arch = "riscv64")]
pub const DIRECT_MAP: u64 = 0xffff_ffc0_0000_0000;
// 32-bit x86: the kernel has the top gigabyte, and the direct map starts it (kernel/src/arch/i586/paging.rs).
#[cfg(target_arch = "x86")]
pub const DIRECT_MAP: u64 = 0xc000_0000;
// 68040: the supervisor root identity-maps low RAM (kernel/src/arch/m68k/paging.rs). User roots are separate, so
// user virtual addresses do not share the supervisor root.
#[cfg(target_arch = "m68k")]
pub const DIRECT_MAP: u64 = 0;
#[cfg(not(any(target_arch = "riscv64", target_arch = "x86", target_arch = "m68k")))]
pub const DIRECT_MAP: u64 = 0xffff_8000_0000_0000;
// RV64: Sv39's lower half, 256 GiB, less the one GiB at 2 GiB where the kernel keeps the supervisor-only identity
// mapping of its linked image (USER_HOLE): nothing of a process's is ever placed there.
#[cfg(target_arch = "riscv64")]
pub const USER_TOP: u64 = 0x40_0000_0000;
#[cfg(target_arch = "x86")]
pub const USER_TOP: u64 = 0xc000_0000;
#[cfg(target_arch = "m68k")]
pub const USER_TOP: u64 = 0xc000_0000;
#[cfg(not(any(target_arch = "riscv64", target_arch = "x86", target_arch = "m68k")))]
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
/// The type of a `Dross` ELF note (in a PT_NOTE) stating the bytes a native program's main stack needs, a 32-bit
/// little-endian count (dross_rt's `main!(f, stack = BYTES)`): the kernel gives it that much, in whole pages and at
/// least MIN_MAIN_STACK, where that is less than its usual 1 MiB.
pub const STACK_NOTE: u32 = 1;
pub const MIN_MAIN_STACK: u64 = 16 << 10;
/// The type of a `Dross` note naming the shared toolkit a native program was linked against (desktop/tools/toolkit.py):
/// TOOLKIT_ID_BYTES of the toolkit's identity. The kernel maps that toolkit, given with the spawn
/// (task::NativeSpawn::toolkit), into the program's process, or refuses to start it.
pub const TOOLKIT_NOTE: u32 = 2;
/// The type of the toolkit's own `Dross` note: its identity, TOOLKIT_ID_BYTES.
pub const TOOLKIT_ID_NOTE: u32 = 3;
pub const TOOLKIT_ID_BYTES: usize = 16;
/// Where the shared toolkit is linked and mapped, the same on every architecture: above every program's image (at 4
/// MiB), within AArch64's direct calls of it (128 MiB) and x86_64's kernel code model, and below AUTO_BASE everywhere.
/// Its segments lie in [TOOLKIT_BASE, TOOLKIT_END).
pub const TOOLKIT_BASE: u64 = 0x0400_0000;
pub const TOOLKIT_END: u64 = 0x1000_0000;
#[cfg(target_arch = "riscv64")]
pub const AUTO_BASE: u64 = 0x1000_0000;
// 32-bit x86: a gigabyte for what a program places itself (its image is at 4 MiB), two for everything else.
#[cfg(target_arch = "x86")]
pub const AUTO_BASE: u64 = 0x4000_0000;
#[cfg(target_arch = "m68k")]
pub const AUTO_BASE: u64 = 0x4000_0000;
#[cfg(not(any(target_arch = "riscv64", target_arch = "x86", target_arch = "m68k")))]
pub const AUTO_BASE: u64 = 0x0000_1000_0000_0000;
const _: () = assert!(TOOLKIT_END <= AUTO_BASE && (USER_HOLE.0 == 0 || TOOLKIT_END <= USER_HOLE.0));
