# Qualifying the local 68040 toolchain

The managed image is the shared Dross kernel plus the regular native `init`.
The GNU image survives separately as a hardware fixture (`cargo xtask image
q800 --test …`). That image alone does not test the Rust compiler or runtime.

## Compiler

Vanilla Rust/LLVM at optimization level 3 returned an incorrect physical
address in Dross's `pmm::Frames` on QEMU 11.1.0. The test released frames
33–125, reserved 124–125, and expected its first allocation at `0x21000`.
It got `0x1000`, a frame never released, on the 2026-11-01 and 2026-12-26
nightlies and on unpatched 2026-12-12. This was not a virtual-memory setup
failure: the probe printed the wrong value using GNU startup and serial code
before enabling the MMU.

The port builds the exact `llvm-project` revision used by
`nightly-2026-12-12`, with local code-generation fixes:

- [LLVM e7dd336](https://github.com/llvm/llvm-project/commit/e7dd336e0f7884c34108a1e722205a16c3f5307b),
  preserving the condition register across physical-register copies when live.
  Previously a `move.l` overwrote `cmpi.b`'s flags before `bne` in the allocator.
- [`frame-index.patch`](toolchain/frame-index.patch), preventing the M68k
  selector from accepting a dynamic index with a frame base when it cannot
  emit both. On the uncorrected build the boot-bundle parser repeatedly loaded
  the first byte of a 56-byte stack buffer instead of indexing it; this was
  visible in the installed kernel's disassembly and boot transcript.
- [`divide-quotient.patch`](toolchain/divide-quotient.patch), encoding a
  quotient-only long division's destination as both Dq and Dr. The previous
  hard-coded Dr=D0 corrupted the caller's live D0. In Oscar's glyph loop,
  the remainder clobbered an array index and took windowd into an unmapped
  page. The shared desktop smoke exercises the corrected code.
- [`select-carry.patch`](toolchain/select-carry.patch) avoids replacing
  compare/select masks with `SUBX`: `CMP` updates C, not X. This made the
  default ICU locale compare equal to a longer tag and loop during startup.
- [`extend-data-reg.patch`](toolchain/extend-data-reg.patch) restricts register
  widening to data registers: `AND`/`EXT` cannot write an address register.
  Before this fix a zero extension selected for A4 instead truncated D4,
  corrupting the font shaping library's array base.
- [`move-width.patch`](toolchain/move-width.patch) rejects load/store fusion
  when a load extends or a store truncates. The bad fold made a font outline's
  16-bit counts read four bytes each, giving a spurious 351 MB allocation.

`platforms.toml` pins the source archive and upstream patch by SHA-256.
`toolchain/llvm.py` goes through `tools/pinned.py`, then builds the dylib under
`target/q800-llvm`. The versioned Cargo output and stamp incorporate the
in-tree patch hash. The Rust wrapper loads the rebuilt LLVM for this build
only, without replacing or patching the installed toolchain. A cold build
requires Xcode, CMake and Ninja, and takes several minutes on Pinkerton.
Nothing is published upstream.

From `dross/`, after installing the dated nightly with `rust-src`:

```sh
python3 m68k/toolchain/llvm.py             # also run on first image build
python3 m68k/toolchain/test-pmm.py         # expects 0x21000 under QEMU q800
```

This qualifies optimized Dross code on the pinned compiler, not the m68k
backend for arbitrary Rust. In particular, q800 uses the integral 100 Hz
conversion instead of the generic 128-bit multiply/divide clock path, which
gave badly delayed deadlines after a few seconds on this backend.

## Runtime and architecture

The stock Rust target only reports atomics up to 32 bits. The Dross target
enables the 64-bit types and links actual 68040 CAS2 implementations of LLVM's
8-byte atomic libcalls. They work in supervisor and user mode and do not mask
interrupts or require privileged state. They assume writable atomic storage
and the supported uncached uniprocessor; the console's `check` runs optimized
Rust fetch-add (including a low-word carry), failed/successful CAS, and load.
The timer uses the same runtime in the kernel.

The board delegates the SCC page and a display object limited to the visible VRAM range. The rest is shared Dross process,
IPC, native launch and service supervision: separate SRP/URP roots,
validated copyin/out mappings, ELF32/MSB, context switches and
VIA1 timer IRQs. Copyin/out uses a reserved SRP alias window with reusable
alias page tables (`kernel/src/arch/m68k/alias.rs`): only the validated
buffer's user leaves are installed, alias-relative to `USER_ALIAS_BASE`, then
cleared when the copy returns. Steady-state syscalls allocate no alias tables.
Mapping and clearing invalidate only the one or two supervisor alias pages with
68040 `PFLUSH (An)` after DFC is set to supervisor data (5) at MMU enable; user
ATC entries and all other supervisor translations stay valid. A model that
over-invalidates both modes for that page (QEMU, and the pinned TM5 runtime's
current `pflush` page path) is also safe and leaves no stale user translation.
Failure rollback still uses a global `PFLUSHA` before freeing tables, and a
process root switch (URP change) still uses `PFLUSHA` to discard every user
translation of the old root. `cargo test --manifest-path kernel/tools/q800-alias-check/Cargo.toml`
checks reuse, root isolation, exact page-flush scope, nested-call rejection,
allocation-failure rollback and unmap/remap invalidation; the console's `check`
also exercises a cross-page copy and remapping at the same user VA on QEMU. Handle arrays and
native spawn requests remain little-endian on the wire; m68k native syscall
argument registers and the startup stack use the processor's big-endian
convention.

The desktop smoke types into Notepad and opens the catalog apps through the
shared launcher using QEMU ADB input. The GNU smoke separately
checks privilege/MMU and ELF behavior. See the [Quadra runbook](README.md).
