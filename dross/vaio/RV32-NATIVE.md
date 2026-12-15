# An RV32I interpreter in native code

Status: **emulator only**. Nothing here has run on the laptop.

`rv32_native.py` builds an RV32I interpreter as TM5800 native code. [The CMS hook](CMS-HOOK.md) loads it into RAM and calls it.
Fetch, decode, dispatch, execution, memory checks, traps and retirement all run natively. It covers the 40 base
instructions. M, A, C, CSRs, privilege modes, paging and devices aren't there yet.

## Calling it

ECX = 3, EDI = the entry address, EBX = the native address of the hart block. EAX returns the reason it stopped, and the
other registers are unchanged. The hart block is 32-bit words:

| Offset | Field |
|---|---|
| 0 | x0–x31 |
| 128 | pc |
| 132 | Instructions retired |
| 136, 140 | Reason and trap value |
| 144, 148 | Native address and size of guest RAM, size a multiple of 4 |
| 152 | Most instructions to run in this call |

Reasons are the RISC-V exception codes, or 100h when the call reached its instruction limit. On a trap, pc is the faulting
instruction and nothing of it has retired. The code (13 KiB), hart block and guest RAM all fit in the hook's 60 KiB buffer.

## How it works

- **One native transaction per instruction.** The register, memory, pc and count stores commit together. Nothing else needs to
  survive, so after an event CMS runs the x86 instruction again and the interpreter continues where it was.
- **Limited calls.** x86 takes interrupts between calls. At the measured 36 bundles per instruction, and if a bundle takes
  one clock, 1,000 instructions at 867 MHz are about 42 µs.
- **Dispatch.** The opcode and funct3 select one of 256 handlers. The branch through the link register needs five bundles after
  the link is written.
- **Guest addresses are checked before each access.** Guest code can reach only its own RAM.

`tm5_asm.py` is the assembler. It schedules operations into bundles with the slots and distances that Sony's CMS uses.
`Interpreter(base, slack=1)` keeps one more bundle between every result and its use, for a cautious first hardware run.

## Checks

```sh
VAIO_CMS_EVIDENCE=DIR python3 -B dross/vaio/test_rv32_native.py
```

Every test compares registers, memory, pc, count and trap with `rv32_frontend.Reference`, for both the normal and the slack
build. Calls go through the patched CMS from an x86 loop.

- All 40 instructions, every opcode and funct3 combination, every register field, immediate bits and memory bounds.
- 40 random programs, and a compiled C program (`rv32_guest.c`, 28,114 instructions). The C tests need an LLVM with RV32 and are
  skipped without one.
- Work thrown away at random points, then resumed through CMS.
- x86 code that uploads the interpreter and guest through the hook, publishes the code and calls it until the guest stops.
- Distances and operation placement against the Sony image, in the listing and along an executed path.

| Build | Bundles per instruction, C program |
|---|---|
| Normal | 36.2 |
| `slack=1` | 46.0 |

The count includes the x86 call. A shared ending for the handlers was smaller but took 40.3, so each handler has its own.

## Not shown

- Speed. The model counts bundles and has no caches or pipeline, so the clock figures above are estimates.
- Whether the distances are enough on silicon.
- Real interrupts during a call.
