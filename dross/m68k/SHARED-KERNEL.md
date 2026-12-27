# Status of the shared-kernel port

`q800` still runs the GNU hardware bring-up in this directory, **not**
`dross/kernel` or `user/init`. Do not select the Rust target for the managed image
on the strength of the GNU boot or a successful `cargo check`.

## Compiler gate

On Pinkerton (QEMU 11.1.0, GNU m68k ELF GCC 16.2.0), this test of the **shared**
`pmm::Frames` allocator returned `0x1000`, a frame that was never released:

```rust
use pmm::{FRAME, Frames};

let mut bits = [0; Frames::words_for(128 * FRAME)];
let mut frames = Frames::new(&mut bits);
frames.release(33 * FRAME, 126 * FRAME);
frames.reserve(124 * FRAME, 126 * FRAME);
assert_eq!(frames.free_frames(), 91);
assert_eq!(frames.alloc(1, FRAME, u64::MAX), Some(0x21000));
```

The probe called this allocator from a freestanding Rust function, using the
GNU reset/SCC routines from this directory so it did not depend on a Rust panic
formatter, trap setup, or MMU. The CPU was `m68040` with QEMU `-M q800 -accel tcg`.
It compared and printed the allocator's return value before ever using it as an
address. With `-C target-cpu=M68040 -C code-model=large -C codegen-units=1`:

| Rust toolchain | Optimization | q800 result |
|---|---|---|
| `nightly-2026-11-01` (`f9ceb4a4d`, LLVM 23.1.4) | 3 | `0x1000`, wrong |
| installed nightly (`cb1dc3302`, LLVM 23.1.7) | 3 | `0x1000`, wrong |
| `nightly-2026-12-26` (`6f5af70d5`, LLVM 23.1.8) | 3 | `0x1000`, wrong |
| `nightly-2026-11-01` | 0 | `0x21000`, expected for this case |

The latest compiler was tested with `core` and `compiler_builtins` built
directly from its matching `rust-src`, after Cargo could not resolve an
unrelated registry dependency for `-Z build-std`. The `pmm` host suite passed.
The optimized m68k `Frames::alloc_between` disassembly has a `move.l`
overwriting the condition flags between `cmpi.b` and `bne`, consistent with
LLVM's [M68k CCR preservation issue](https://github.com/llvm/llvm-project/issues/213564).
Size optimization, different register allocation, and selecting M68020 or
M68060 for code generation did not pass the probe. Optimization level 0
is not qualified: `-C llvm-args=-verify-machineinstrs` rejects both `core` and
`compiler_builtins` at that level on the two installed development nightlies.
This is not a claim about every possible compiler or code layout.

## Atomic and architecture requirements

For the actual shared kernel and native init, reproduce the next missing
pieces from `dross/` (requires the pinned nightly's `rust-src`):

```sh
export RUSTFLAGS='-C target-cpu=M68040 -C linker=m68k-elf-gcc'
for package in dross init; do
    cargo +nightly-2026-11-01 check --locked --release \
      -p "$package" --target m68k-unknown-none-elf \
      -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem
done
```

The stock target only offers 8-, 16- and 32-bit atomics; the kernel and
`dross-rt` both import `AtomicU64`. Setting `max-atomic-width: 64` in a copy of
the target JSON lets Rust compile a small 64-bit atomic test, but generates
unresolved `__atomic_fetch_add_8` and `__atomic_compare_exchange_8` calls on
this freestanding GNU toolchain. Do not claim atomicity from the target JSON
alone; a real implementation must cover the operations and execution contexts
that use them.

First qualify a compiler/runtime on the actual CPU model, including optimized
allocator and atomic tests. Then add an m68k backend to the **shared** kernel
and runtime: separate SRP/URP and 7:7:6 page-table walks (the common mapping code
currently assumes equal index widths), context switching and trap/return, a
scheduler timer and SCC console, a 32-bit VA layout, and ELF32/MSB native
loading. The handoff milestone is the shared scheduler launching native Dross
tasks, including init, with an interactive serial command on q800. The GNU
hardware bring-up remains useful for isolating board failures from those steps.
