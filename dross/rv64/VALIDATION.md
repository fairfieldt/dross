# RV64 boundary extraction validation

Validated locally on macOS, 2026-11-05. Baseline: `6a91eab`, including the
networking merge already present in this worktree. Worktree:
`/Users/fairfieldt/dev/dross-rv64`; branch: `port/rv64-unmatched-bringup`.
Exact final source revision, tool versions and raw logs are recorded outside
Git in `results/rv64/bringup-20261105/`.

## RV64

```sh
cd dross
./rv64/build.sh
python3 rv64/run.py --no-build --machine virt --cpus 1 --log target/rv64-virt-1.log
python3 rv64/run.py --no-build --machine virt --cpus 4 --log target/rv64-virt-4.log
python3 rv64/run.py --no-build --machine sifive_u --cpus 1 --log target/rv64-sifive_u-1.log
python3 rv64/run.py --no-build --machine sifive_u --cpus 4 --log target/rv64-sifive_u-4.log
```

All four runs passed using the flat boot `Image` and the `sifive-u54` CPU
model. The SiFive runs used two/five total harts, including the excluded monitor
hart. The acceptance runner requires the audit and userspace markers listed in
README.md, two serial IRQ deliveries, and successful termination/halt.

Allocation failure injection covers a Sv39 mapping crossing a lowest-level
page-table boundary: failure before allocating the middle table, before the
first leaf table, and after installing a page but before allocating the next
leaf table. Each failure rolls back, retries, unmaps and restores both account
charges and physical free bytes. Existing launch audits cover all four partial
process and thread preparation failures.

The userspace suite runs 16 process/IPC iterations, checks zero remaining
child account charges, and compares global free physical bytes after warmup.
It also checks over-budget launch rollback, a terminating user load fault,
FP/FCSR/TP preservation across yields, and a wired IRQ outside its capability
range being rejected.

## x86 regression

```sh
cd dross
cargo check -p dross --target x86_64-unknown-none --features unix,audit-test
cargo test -p bootinfo -p dross-abi -p pmm
cargo build --release -p dross --target x86_64-unknown-none
```

The kernel check passed. All seven host unit tests passed. The release kernel
built successfully.

The full native QEMU harness passed with two CPUs: **116 selftests, 0 failed**,
Intel IOMMU denial of the deliberate invalid DMA accesses, USB keyboard/mouse
input, and `init: all checks passed` / `qemu: boot ok`.

That run used the debug userspace modules produced by `build.sh` and the release
kernel copied into its private `target/esp/dross.elf`. The private image's
`modules/init.conf` was empty, so external Linux driver probes were excluded.
The command was:

```sh
PREBUILT=1 SMP=2 TIMEOUT=240 ./run-qemu.sh
```

The initial all-debug harness run exceeded its 120-second limit during the
selftest workload. Its partial console log is no longer available; the successful release
console is archived. It is not counted as a pass or used to claim a performance improvement.
The x86 boot regression preceded the final import cleanup; the final x86 check
and release rebuild also passed. No Linux runtime compatibility expansion was
attempted.

## Hardware and performance limits

No physical Unmatched was available. FU740 boot, firmware behavior, UART/PLIC
integration and SMP remain unverified on hardware. This patch supplies a
RAM-bootable image and documented U-Boot handoff, not a claim of a completed
hardware validation.

No GPU, Voyage workload, bulk transfer or performance optimization was run.
Clock sampling is not applicable to these functional emulation checks. Emulator
success establishes neither FU740 peripheral coverage nor hardware throughput.
