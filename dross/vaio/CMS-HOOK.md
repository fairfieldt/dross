# A native-code hook for the VAIO's CMS

Status: **emulator only**. Nothing here has run on the laptop, and no tool here writes flash.

The hook is one small change to the captured Sony CMS 4.3.0-9-197. With it, ring-0 x86 code can upload native
TM5800 code to RAM and call it. Later native work then needs no further flash change. The first is
[an RV32I interpreter](RV32-NATIVE.md).

## Interface

The x86 opcode is `0F 0A`, which is undefined on this CPU. ECX selects the operation.

| ECX | Operation |
|---|---|
| 0 | EAX = native word at ESI |
| 1 | Native word at EDI = EAX |
| 2 | Make the 64-byte code line at EDI executable |
| 3 | Call the published code at EDI, with the guest registers in r0–r7 |
| other | #UD, as on the stock CMS |

Outside CPL 0 it raises #GP. It never reads guest memory, so it can't page-fault. Uploads go in
`[EF0000, EFF000)`, 60 KiB that the hook takes from the top of CMS's translation arena. Peek and poke aren't
limited to that range: a wrong poke can overwrite the running CMS, which a power cycle undoes.

Uploaded code must:

- start on a 64-byte boundary, with every line published
- keep r8–r33 and r47, and return its results in r0–r7
- be safe to start again after any commit it makes, with r0–r7 still holding the caller's values: an event rolls
  native code back to its last commit, then CMS runs the whole x86 instruction again. Code that never commits
  meets this by itself
- finish with a branch to `109A50`
- pass `tm5_spacing.lint`

## What changes in CMS

`cms_hook.py` lists every patch with the bytes it expects to replace. The payload keeps its size.

| Native address | Change |
|---|---|
| `17E6EC`, `17EAEC`, `17EEEC`, `17F2EC` | Interpreter cells for `0F 0A`, from the #UD stub to the hook |
| `111B60` | 160 bytes of padding: ring check, dispatch, peek, poke, publish |
| `11B550` | 80 bytes of padding: call, and the compiled-fault stub |
| `0C3CE0` | Exception entry used by compiled code, from `91558` to the stub |
| `0ED650`, `0ED660` | Arena rounding from 4 KiB to 64 KiB, which frees the upload buffer |

**The compiled-fault stub is required.** CMS interprets an address about 15 times and then compiles it. It
compiles an undefined opcode into a direct jump to its exception entry, which skips the interpreter cells. Without
the stub the hook works at first and then raises #UD once its address is hot. The stub sends vector 6 to the
interpreter and leaves the other vectors alone. A genuine undefined opcode is then raised by the interpreter.

The word at offset 14h of the flash container is the complement of the sum of its little-endian words from offset 8,
with that word as zero. `envelope()` updates it. `cms_flash_plan.py` still requires the original value, so it rejects a
hooked container.

## Checks

```sh
VAIO_CMS_EVIDENCE=DIR python3 -B dross/vaio/test_cms_hook.py
```

The tests run small x86 ROMs through the patched CMS in the Python CPU model. They cover each operation, replacing
code that has already run, flags and registers, the ring check, the stock CMS, and hot loops with and without the
fault stub. Size prefixes reach all four interpreter cells.

`tm5_spacing.py` covers something the emulators can't. They don't model the pipeline, and this CPU may not
interlock. The check surveys the Sony image for the closest producer-to-consumer distance of each kind and rejects
hand-written code that is tighter. For example, CMS never branches through the link register less than five bundles
after writing it. This is evidence from a working compiler, not a specification.

**Phoenix regression.** The stock and patched CMS each booted Sony's Phoenix ROM in the Python model, from reset to the
model's current stopping point at N `8EE90`. Both ran 33,742,506 recorded events of the same kinds. Guest stores, port
reads and writes, PCI accesses, CR0, GDTR, segment selectors and the four decompressed modules were identical. The
patched run placed its arena at `260000..EF0000`, restarted it three more times, and never published code in the upload
buffer. It took 211,268,604 bundles against 211,317,170, because the smaller arena takes less clearing. The boot never
executes `0F 0A`, so it shows that the patch is harmless there, not that the hook works late in a boot.

## Not shown

- Pipeline timing on silicon, beyond the spacing check.
- Interrupts or SMIs arriving inside uploaded code. The interpreter's tests force rollbacks and resume through CMS at
  `10B4C0`, but the rule that real events take that path is based on reading CMS.
- 32-bit protected mode. The four cells and the handler are the same, but every test ran in real mode. The model
  can't load a protected-mode code segment yet.
- A boot through Sony's own flash loader with the recompressed container. No model runs that loader's inflater.
- Whether running CMS or Sony's updater checks the container's sum.

## Before flashing

The guardian that restores the flash is an x86 program, so it needs a CMS that can start x86. A hook that hangs CMS
earlier than that can't be repaired by it. Prove an external way to reprogram the flash chip first. A hooked image
also needs its own write authorization and a planner that accepts the new sum.
