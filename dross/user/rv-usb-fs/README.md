# Native USB filesystem acceptance

This standalone test writes only USB logical blocks **2048 through 34815**
(16 MiB), then mounts that delegated view read-only through the existing fsd.
The USB medium is disposable. The MBR and every block outside that interval are
untouched; the microSD controller and media are never opened by this package.
It requires 512-byte logical blocks and enough capacity before the first write.

The fixture contains `/storage-probe.txt` with exact contents
`Dross native storage\n`, including one trailing newline. Build input is a
regular-file 16 MiB ext4 image with 4096-byte filesystem blocks. The build script
encodes only nonzero 4096-byte blocks. Runtime first zeroes the entire delegated
view in 64 KiB requests, then writes sparse records, flushes, and reads back each
present record before launching fsd. Every record is validated before any write.
The whole sparse fixture still represents 16 MiB; old USB bytes cannot leak
through omitted zero blocks.

The supervisor creates a 128 MiB account and launches the compact RV64 fsd and
rv-file-probe images through `rv_storage::probe::FileProbe`. It continues polling
USB and servicing the block channel during mount, marker-file read and child
shutdown. On failure it can close block/control peers to wake a blocked fsd RPC.
Both child process/channel handles are closed and account charge must become
zero. It always stops the xHCI controller and reclaims DMA before the enclosing
`rv_gpu::run` performs the clean System halt. Failed cleanup reports failure;
it does not claim success or wait forever.

Build from `dross/`:

```
cargo build --release --target riscv64gc-unknown-none-elf \
  --config profile.release.debug=0 -p fsd -p rv-storage --bin fsd --bin rv-file-probe
DROSS_RV_FSD="$PWD/target/riscv64gc-unknown-none-elf/release/fsd" \
DROSS_RV_FILE_PROBE="$PWD/target/riscv64gc-unknown-none-elf/release/rv-file-probe" \
DROSS_RV_FIXTURE="/absolute/path/to/storage-probe.ext4" \
  cargo build --release --target riscv64gc-unknown-none-elf \
    --config profile.release.debug=0 -p rv-usb-fs
```

The build script retains ELF headers and file-backed load segments at their
original offsets, drops optional non-load metadata, and removes section/debug
tables. The native loader consumes program headers and does not use section
tables. The compact modules and sparse fixture keep the payload small even if
the supplied ELFs contain debug information. `rv64/build.sh` image selection is
owned by platform integration.

Two host tests check sparse record preservation and rejection of malformed,
reordered, duplicate and out-of-range records before installation. To run them,
provide the same three build inputs and use
`cargo test -p rv-usb-fs --lib --target aarch64-apple-darwin`.
