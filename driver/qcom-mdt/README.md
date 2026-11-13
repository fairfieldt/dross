# Qualcomm MDT and GPU PAS13

Source-qualified ELF32 MDT/MBN staging and a fixed PAS13 secure-call lifecycle.
The parser does not authenticate a signature, write firmware RAM, start a
processor, or execute SMC instructions.

`Image::parse(bytes)` validates a little-endian ELF32 header/program table,
unique hash segment, bounded metadata and segment geometry. `plan(region,
resolver)` reconstructs signed metadata without changing its bytes and builds
owned load segments confined to the caller's region. The resolver returns a
`.bNN` file by the original ELF PHDR index. Both monolithic and split images
are supported. Overlapping load segments, oversized files, missing split data,
address overflow and writes outside the region fail explicitly.

For the extracted OEM OnePlus 6 `a630_zap.elf` and `.mdt`/`.b02`:

- Metadata is 6684 bytes, byte-for-byte equal to the original `.mdt`.
- One 1968-byte load segment relocates from `0x5000` to `0x8c415000`.
- The aligned footprint is 4096 bytes; the exact reserved envelope is
  `0x8c415000+0x2000`. PAS MEM_SETUP uses the 4096-byte footprint.
- Full and split plans match the actual Linux MDT loader byte-for-byte.

`Plan::validate_gpu_zap()` checks that envelope. It does not supply a power
proof, an allocation authority, or signature authentication. `staged_bytes()`
is a host validation helper; actual staging must follow secure PAS init and
memory setup, use only that reserved range, and preserve ownership on errors.

## PAS ownership

`scm::Request` describes a fixed read-only INFO availability Probe64 and
PAS13 Supported, InitImage, MemSetup,
AuthAndReset and Shutdown. It builds ARM-SMCCC64 frames using the actual Linux
constants and argument types. The caller must first establish the firmware's
calling convention and SCM clocks/bandwidth. Probe64 reproduces matching R11
`is_scm_armv8`, verified against the exact stock kernel: FAST SMC64 INFO with
query target `0x82000601`. Generic Linux6.12 instead queries `0x02000601`;
the source comparator retains that distinction and writes `stock-probe.bin`
for `check-stock-reset.py --probe-vector` to compare with original stock words.
It must return transport success and A1=1 before any PAS call. An unsupported
probe fails closed; this code never guesses a 32-bit/legacy fallback.

`scm::Call` returns at most one secure-call frame at a time. Interrupted calls
resume with A0=1, original arguments and the saved A6 quirk value. Busy responses
use a 30 ms backoff and at most 20 retries. Resumptions are bounded to 64 and the
call deadline; those are implementation bounds, not measured firmware limits.
Unknown statuses, unsupported waitqueue responses or an expired issued call
remain quarantined. No automatic retry follows an unknown result. A completed
transport call can still report a PAS failure in A1.

The kernel backend is `dross/kernel/src/platform/aarch64/qcom_scm.rs`.
`Engine<M,P>` retains opaque metadata/power owners and a global serialization
gate across interruptions/backoff. It executes no instruction until its trusted
caller invokes `step`. An uncertain destructor retains those owners and gate.
A containing PAS session must independently retain its metadata allocation
across InitImage until actual auth/stop lifecycle completion, including errors.

Metadata must be physically contiguous, 4 KiB aligned, uncached and pinned.
Linux documents that secure firmware establishes XPU protection for it and
that an existing TZ SHM bridge must not be reused. Preserve an independent
hardware reboot watchdog before physical calls: a software deadline bounds
retries and resumptions, not a single synchronous SMC instruction.

There is no raw userspace SMC interface. The platform syscall still must check
an exact power epoch, immutable OEM inputs and the reserved-region capability.
No physical PAS13 authentication or GPU acceleration is claimed by CPU tests.
Modem PAS/remoteproc startup needs its own explicit commands and authority;
this API cannot select a modem PAS ID.

## Check

From the repository root, with original OEM firmware extracted under a task's
`target/` directory:

```sh
python3 driver/qcom-mdt/tools/fetch-reference.py --out target/qcom-mdt/reference
python3 driver/qcom-mdt/tools/check-source.py \
  --reference target/qcom-mdt/reference \
  --firmware /path/to/extracted/vendor/firmware --out target/qcom-mdt/source
cargo test --manifest-path driver/qcom-mdt/Cargo.toml --locked \
  --target-dir target/qcom-mdt/cargo
cargo run --manifest-path driver/qcom-mdt/Cargo.toml --locked \
  --example source-vectors --target-dir target/qcom-mdt/cargo \
  -- /path/to/extracted/vendor/firmware target/qcom-mdt/source
cargo check --manifest-path driver/qcom-mdt/Cargo.toml --locked --lib \
  --target aarch64-unknown-none --target-dir target/qcom-mdt/aarch64
```

`UPSTREAM.json` pins Linux v6.12 commit
`adc218676eef25575469234709c2d87185ca223a`, primary URLs and hashes. The C fixture
compiles the actual MDT metadata/load routines, source PAS descriptor
initializers and Qualcomm A6-resume loop with only host service stubs. It
compares metadata/staged memory and SMC frames against the Rust implementation.
No stub is used in the kernel backend. Evidence is retained in the primary
checkout's `results/oneplus-6/port-20261111/wifi/`.
