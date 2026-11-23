# Native RV64 bring-up

For the current all-app/GLES/NVMe-root image, use [DESKTOP.md](DESKTOP.md).
The native acceptance payloads below test narrower mechanisms. The FU740 SPI
SD block driver and separate fsd/ext4 acceptance are implemented and physically
tested; default desktop SD-storage wiring is separate. Guest Rust Cargo and
language-server tooling are deferred; see [current scope](../STATUS.md).

Build a native SBI payload and run its acceptance suite:

```sh
cd dross
./rv64/build.sh
python3 rv64/run.py --no-build --machine sifive_u --cpus 4
python3 rv64/run.py --no-build --machine virt --cpus 4
```

Requires Rust's `riscv64gc-unknown-none-elf` target, Python 3, and
`qemu-system-riscv64`. The build enables the kernel's existing `audit-test`
feature. Boot modules are embedded in RAM; no disk or network is needed.
Output: `target/dross-rv64.Image`, with a RISC-V boot image header, and an ELF
with symbols at `target/riscv64gc-unknown-none-elf/release/dross`.

QEMU's `sifive_u` models the FU540 **Unleashed**, not the FU740 Unmatched.
It exercises SiFive UART/PLIC behavior and skips the monitor hart. `--cpus`
counts application harts; the runner adds the monitor hart for `sifive_u`.
Both runners select `sifive-u54`: RV64IMAFDC/Sv39, without vectors, Sv48,
Sstc, AIA, an IOMMU, or other newer hardware requirements. `virt` supplies a
16550 UART instead of the SiFive UART. These are functional emulation tests,
not U74 performance measurements or FU740 PCIe validation.

QEMU's `sifive_u` tree has no `rng-seed`, and the kernel starts no program
without entropy, so the runner gives each `sifive_u` run a fresh one in a copy
of QEMU's tree. `virt` takes up to the kernel's 64 harts. `--overflow-test [fresh|boot|far|irq]`
instead overflows a kernel stack and requires the kernel to report `kernel
stack overflow`: a fresh guarded stack, the boot CPU's own, a jump past the
guard page with a store there, or a jump 1 MiB away and a timer interrupt.

The runner sends two `Z` bytes after the UART test's prompts. A pass requires
all test markers and successful shutdown, or the explicit successful-halt
marker on firmware without shutdown support. A timeout, panic, missing marker,
or failed-halt marker fails the run. Logs default to `target/rv64-qemu.log`;
use `--log PATH` to retain each run separately.

## Five on the one desktop graph

Five is moving from rv-desktop, which builds its graph in code, to `user/init` with the lines
`desktop/tools/desktop_graph.py` makes from `desktop/oscar/platforms/five.toml` (ARCHITECTURE.md, Phase 3). init
starts pcid on the board's PCIe host as the kernel describes it: the FU740's DesignWare host with its MSI receiver
(`pcid::fu740`), or QEMU virt's ECAM. pcid gives each driver its function. The drivers are `service` lines: gpud brings
Cedar up itself (`gpud_platform::cedar_bringup`) and serves the window server's scanout, beside nvmed, usbd and rv-net.
`five-vm.toml` is the same graph on QEMU virt, with bochs-display (`user/vm-display`) in Cedar's place.

Build and boot five-vm on an x86_64 host (TCG; never on the Mac), from `dross/` with MESA and QUAKE_DATA as for the
desktop:

```sh
python3 rv64/build-graph.py --platform five-vm --out OUT --source-sha "$(git rev-parse HEAD)"
python3 rv64/run-graph.py OUT --log OUT/boot.log --screenshot OUT/screen.ppm
```

`run-graph.py --step restart:NAME`, `--step kill:NAME` and `--step files:NAME` type `initctl restart`, `initctl kill`
and a file write into the terminal, through QEMU's USB keyboard, and require init's next start of the service and the
step's own line on the console. The driver restart check:

```sh
python3 rv64/run-graph.py OUT --log OUT/drivers.log --step restart:nvmed --step files:a --step kill:nvmed \
  --step files:b --step restart:usbd --step kill:usbd --step restart:vm-display --step kill:vm-display --step files:c
```

The restart loop is the regression check for the trap fix (`kernel/src/arch/riscv64/trap.S`, a trap returning to the
kernel keeps this CPU's `tp`): before it, 3 of 4 five-vm boots stopped with `kernel stack pointer above its stack`.
Give it ten rounds of `--step restart:nvmed --step kill:nvmed` and a final `--step files:loop`.

`--platform five` builds the board's image (gpud on the dross toolchain, libgpud_drm.so in the root). Five's data disk
is its 600p, prepared once by `make-desktop-fs.py`. Boot it with the five-boot profile and options
`{"graph": true, "live": true, "expect": "launcher: started oscar-term"}` (stability/RUN-MANIFEST.md).

## What the suite checks

- Kernel heap expansion beyond 64 MiB and physical backing reclamation.
- Page-table allocation failures at all three preparation points, rollback,
  retry, and return of both physical frames and account charges.
- Existing process/thread preparation, handle-table and parking audits.
- Native ELF loading, process creation and bootstrap capabilities.
- Timed blocking, one-shot timer objects and event queues.
- Threads on every application hart and cross-hart wakeups.
- Floating-point registers, FCSR and user TP across syscalls/context switches.
- Shared memory and transferred handles across process channels.
- Repeated child exits with zero account charges and stable physical free bytes.
- Rejected over-budget launches and containment/reclamation of a user page fault.
- Userspace UART RX using a narrowly granted physical page and PLIC source:
  authority rejection, notification, ACK, second delivery and teardown.

RV64 Linux source programs now run through the shared userspace Unix server.
See [UNIX.md](UNIX.md) for build commands, ABI and CPython checks, and the
physical U74 core acceptance result.

## Hardware-tested Unmatched handoff

The machine is named **Five**. Validated on the original HiFive Unmatched A00, PCB revision 3, with 16 GiB
RAM, four U74 application harts, and the stock 2021-04-07 U-Boot 2021.01.
The acceptance suite passed on hardware, including repeated PLIC/UART delivery.
Current development boots fetch the image over the network through a U-Boot
stored on the microSD, and use the stock firmware and DTB. See
[uboot/README.md](uboot/README.md). Earlier USB boot files are no longer a supported boot source: the
disposable USB stick now holds native storage acceptance data.

### Repeat the physical checks

Run on the Mac connected to the board's FTDI USB interfaces. In the current
tool environment `hostname` is `pinkerton.local`; the Tailscale CLI reports
`ms.tdf.sh`. The Unmatched itself has no persistent SSH test service. UART is
`/dev/cu.usbserial-201201` (channel B, 115200 8N1); OpenOCD uses channel A
through `rv64/unmatched.cfg`. Coordinate exclusive ownership before opening
either interface. Rediscover channel B after a host reboot; the example path is
not stable. The guarded runner identifies the unique FT2232H (0403:6010) and opens its channel B.
On 2026-11-23 the Realtek hub was moved from the CalDigit dock directly to Pinkerton. The debug UART
then enumerated as `/dev/cu.usbserial-83201`. The HDMI capture appeared as `USB3 Video` (345f:2131).
Match device identities when reconnecting the hub. Do not run a second serial terminal alongside the runner.

The board must already have power. JTAG warm reset is tested. The current
shortcuts are `computer3poweron` and `computer3poweroff`, but this A00 board
requires a physical power-button press after AC restoration. The
[Uno power-button controller](power-controller/README.md) already implements a
300 ms timed `PRESS`. On 2026-11-23 Pinkerton had no Uno serial port, and the
bench record lists its isolated relay contact as unwired. To qualify unattended
starts, connect the Uno over USB and verify the isolated normally-open contact
at the front-panel button header. Keep routine board tests on JTAG warm reset.
Reserve `five` through gpuq on controller `ms.tdf.sh`, then retain the existing
`unmatched-board` lock inside `gpuq --on five run ID -- ...`. See
[hardware coordination](../stability/HARDWARE.md#controller-reservations-five-and-deck).
CPU-only QEMU on Voyage needs no GPU lease.

For an attended AC-start check, add `"attended-cold": true` to the prepared
`five-boot` manifest options. The controller stops at verified stock U-Boot,
opens channel B, and writes `cold-uart-armed.json` under the run directory.
Keep the gpuq and board locks through final restoration. After the UART and
the external HDMI capture are armed, cycle the Five outlet, restore AC, and
press the front-panel power button. The runner waits up to ten minutes for
a fresh SPL banner, checks the A00 board serial, then verifies and boots the
RAM image. Retain the separate AC and HDMI records for each cold start.

From `dross/`, use a new result directory for every invocation:

```sh
board_log_dir="$PWD/../results/rv64/hardware-$(date +%Y%m%d-%H%M%S)"
mkdir -p "$board_log_dir"
./rv64/build.sh rv-smoke
gpuq --on five run ID -- unmatched-board run --name '#TASK' --class normal --seconds 180 -- \
  python3 rv64/run-unmatched.py target/dross-rv64.Image \
  --port /dev/cu.usbserial-201201 --log "$board_log_dir/smoke.log" \
  --expect 'rv-smoke: PASS'
```

The runner resets through JTAG, interrupts U-Boot, chains to the stored U-Boot,
fetches the Image into RAM at `0x84000000`, verifies its SHA-256, reads the stock
DTB from microSD `mmc 0:3`, installs fresh private entropy, and boots at
`0x80200000`. It injects the two UART `Z` bytes automatically. It preserves
`.Image`/`.openocd.log`/`.server.log` evidence and refuses overwrite. The seeded
DTB and entropy are not archived. No flash, `saveenv`, SD writes or GPIO operation
is involved. With `--jtag-upload` it loads the files over JTAG instead.

Use the same runner with these additional images and required markers:

| Build selector | Image under `target/` | Required marker |
| --- | --- | --- |
| `rv-gpu` | `dross-rv64-rv-gpu.Image` | `rv-gpu: Cedar engine halted, PCI BME off and coherent DMA reclaimed PASS` |
| `rv-usb-fs` | `dross-rv64-rv-usb-fs.Image` | `rv-usb-fs: marker read, children exited, all DMA reclaimed PASS` |
| `rv-net-stack` | `dross-rv64-rv-net-stack.Image` | `rv-net-stack: physical GEM, OETH, Netstack3, external TCP client and account/DMA reclamation PASS` |
| `rv-storage` | `dross-rv64-rv-storage.Image` | `rv-storage: SPI stopped PASS` |
| `rv-sd-dump` | `dross-rv64-rv-sd-dump.Image` | `rv-sd-dump: complete, SPI stopped PASS` |
| `rv-sd-bench` | `dross-rv64-rv-sd-bench.Image` | `rv-sd-bench: complete, SPI stopped PASS` |
| `rv-sd-fs` | `dross-rv64-rv-sd-fs.Image` | `rv-sd-fs: filesystem read and write, children exited, SPI stopped PASS` |
| `rv-board` | `dross-rv64-rv-board.Image` | `rv-board: I2C stopped and restored PASS` |
| `rv-nvme` | `dross-rv64-rv-nvme.Image` | `rv-nvme: read-only: programs exited well, bus master off, child account charge 0 PASS` |

`rv-gpu` is silent: it does not start HDMI audio. Avoid `rv-audio-tone` during
routine regressions; its explicitly selected acceptance clip is still only
500 ms at peak 128/32768. The production desktop is interactive; UART Ctrl-D
requests USB, compositor and GPU teardown. Use `--live` only when intentionally
leaving it running, and capture the subsequent cleanup through successful halt.
Keyboard/mouse reports don't require devices attached at startup; their absence does
not fail the GPU or storage checks. `rv-usb-hotplug` drives repeatable removals through
hub port power ([HOTPLUG.md](../user/usbd/HOTPLUG.md)); marker `reports missed PASS`.

The USB filesystem test requires `DROSS_RV_FIXTURE` naming a 16 MiB ext4 image
containing `/storage-probe.txt` with exact bytes `Dross native storage\n`.
It writes only disposable USB LBAs 2048..34815. See
[`rv-usb-fs`](../user/rv-usb-fs/README.md) for fixture rules.

The card holds this board's firmware. `rv-storage`'s driver refuses every write below
the end of partition 3, to the backup GPT and to LBA 62000000..62199999, whatever range it is
given; see [its README](../user/rv-storage/README.md). `rv-sd-bench` and `rv-sd-fs` write only the
range fixed at build. Tests have used 20971520..21168127, unallocated space past partition 4.
Before writing anywhere new, archive the firmware with `rv-sd-dump` and compare afterwards.

For Ethernet, rebuild Netstack3 with
`python3 netstack3/build-netd.py --arch riscv64`, set `DROSS_RV_NETD` to the
resulting native ELF, and supply `DROSS_RV_NET_CONFIG`. Start the bounded peer
before booting; the board's address comes from DHCP and is kept by netd. See
[`rv-net-stack`](../user/rv-net-stack/README.md) for the configuration, the peer and
what was measured.

The finite Unix/controller path also accepts a **seedless** DROSSRV1 bundle:
`run-unmatched.py IMAGE --initrd BUNDLE ...`, up to 1 GiB. It loads the bundle at
`0x90000000`, verifies it, and passes raw initrd size to U-Boot using RAM-only
`initrd_high`. Rebuild kernel and modules from the source being tested; use
`rv64/pack.py --external-entropy` for a reusable bundle. Never reuse an archived
entropy module. [`UNIX.md`](UNIX.md) and
`user/personality-test/qemu-rv64.py` describe the source builds and fixtures.

A pass requires the requested marker **and**
`rv64: shutdown unavailable; halted (success)`. For Unix bundles require every
fixture marker, init success and exit zero, not just one summary line. Timeout,
panic, failed halt or missing cleanup is a failure. On an unsuccessful stop,
do not reclaim DMA or assume backing is reusable. Retain partial evidence and
coordinate reset before another owner takes the board. After a successful
finite run, leave the board powered and halted with the FTDI interfaces closed.

Keep the board's SPL/OpenSBI/U-Boot firmware. Do not flash firmware for this
port. It requires SBI TIME, IPI, RFENCE and HSM, an S-mode entry with paging
and interrupts off, `a0 = boot hart ID`, and `a1 = physical FDT address`.
Use the actual FU740 board device tree with the firmware's reservations.
The kernel discovers RAM, reserved ranges, timebase, application harts, UART
and PLIC contexts from that tree. Hart IDs need not start at zero or be dense.
The existing bootloader UART setup is retained.

Copy `dross-rv64.Image` and the matching `hifive-unmatched-a00.dtb` to an
existing boot filesystem. For an SD layout whose boot partition is `mmc 0:3`,
these U-Boot commands load into RAM only:

```text
load mmc 0:3 0x80200000 dross-rv64.Image
load mmc 0:3 ${fdt_addr_r} hifive-unmatched-a00.dtb
booti 0x80200000 - ${fdt_addr_r}
```

Check the filesystem device/partition and that `fdt_addr_r` does not overlap
the image before using those commands. This image is fixed at `0x80200000`;
`bootelf`'s application entry convention is not the required SBI/Linux handoff.
Connect the serial console before booting. Send `Z` after `UART RX ready`,
then another `Z` after the first `UART RX received`. The suite ends with
`rv-smoke: PASS`; firmware without shutdown support then halts.

FU740 boot, the 1 MHz timebase, four-hart SMP, native execution/reclamation
and the userspace UART/PLIC path passed on this board. Other board revisions,
firmware versions and peripherals remain unverified.

The original board does not support a persistent AC-restore auto-start setting.
It requires its power button after the smart plug restores AC. Rev B added an
auto-restart switch configuration; those settings do not apply to this PCB.
A brief externally controlled contact across the power-button header is the
practical remote-start path for this revision. See the
[SiFive discussion](https://forums.sifive.com/t/automatic-power-on-when-applying-power/4768)
and [Rev B guide](https://www.mouser.com/catalog/additional/SiFive_hifive_ummatched_revb_gsg_v1p5_FINAL.pdf).

## Boundaries and current limits

- `bootinfo::MemoryMap` is the common physical-memory handoff. The x86 UEFI
  `BootInfo` binary layout is retained and exposes that view; RV64 builds it
  from the FDT without fabricating x86 register/firmware fields.
- `kernel/src/mem/physical.rs` owns the shared frame allocator and physical
  ownership checks. x86 has its own page tables and guarded stacks. RV64 and
  AArch64 share `mem/address_space.rs` and `mem/guarded.rs`, with the table format
  and TLB maintenance in `arch/riscv64/paging.rs` and `arch/aarch64/paging.rs`.
- `arch/*/context.rs` owns register layout, initial stack alignment, context
  switching, extended state, interrupt masking and address-space installation.
- `platform/mod.rs` supplies counter ticks, timer programming and rescheduling
  to the shared scheduler. Existing APIC/HPET/ACPI support is under
  `platform/x86`; SBI, FDT, PLIC and UART support is under `platform/rv64`, and
  what device-tree boards share is under `platform/fdt`.
- `dross-abi::layout` defines architecture-dependent placement. RV64 currently
  uses a 2 GiB native user range, a supervisor-only identity image above it,
  a high Sv39 physical alias and shared guarded kernel mappings. Kernel text
  is RX, rodata is R and writable mappings are NX; direct aliases are NX.
  Expanding the native user range requires relocating the kernel image.
- Up to four application harts and RAM below 128 GiB are supported by the
  bootstrap layout. The monitor hart is excluded from scheduling.
- RV64 supports paged and composed RAM, partial unmaps, protection ceilings,
  address reservations, fork/vfork and atomic image replacement. Automatic
  mappings reuse freed ranges after the allocation cursor wraps. Empty user
  page tables are reclaimed after local and SBI remote translation invalidation.
  Executable mappings synchronize instruction caches on all application harts.
- Device memory includes the discovered UART's PMA-defined MMIO page,
  FU740 PCIe DBI/config/memory windows and separately granted known FU740
  GEM, SPI and I2C ranges. Separate
  range capabilities are delegated in a second bootstrap message. Drivers
  must use device fences; volatile accesses alone do not order MMIO. Device
  mappings cannot be executable. `dross-rt::io` supplies MMIO and coherent DMA
  ownership fences for RISC-V; this does not add DMA-domain support.
- IRQ_BIND (102) binds a granted wired source to a notification; IRQ_ACK (103)
  re-enables it after the driver drains the device. The kernel masks a source
  before notifying. ACK re-enables it before completing the PLIC claim, as
  hardware ignores completion of a disabled source
  ([PLIC completion semantics](https://docs.riscv.org/reference/plic/plic-completion.html)). Closing the last interrupt
  handle disables and releases the binding. Existing x86 IRQ_MSI is unchanged.
- There is **no identity-DMA fallback**. RV64 DMA-domain creation returns
  NotFound; the x86 Intel/AMD IOMMU backends retain their existing behavior.
  Trusted FU740 drivers instead require an explicit coherent physical-DMA
  grant under call 104; see [DMA.md](DMA.md). This mode provides no device
  DMA isolation. Native USB input, USB ext4 reads, microSD reads, board
  temperature/RTC reads and Cedar GPU copies have passed physical acceptance.
  GEM and HDMI audio have separate bounded acceptance programs. See
  [GRAPHICS.md](GRAPHICS.md) and `user/rv-*/README.md`. No virtio drivers
  were added. NVMe runs from the standalone `rv-nvme` image: see
  [`user/nvmed`](../user/nvmed/README.md).

See `VALIDATION.md` for commands and recorded results.

The board runner supplies fresh wall time at the RAM handoff; see
[`BOOT-TIME.md`](BOOT-TIME.md) for its source and compatibility fallback.
