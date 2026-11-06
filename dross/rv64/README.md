# Native RV64 bring-up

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

The runner sends two `Z` bytes after the UART test's prompts. A pass requires
all test markers and successful shutdown, or the explicit successful-halt
marker on firmware without shutdown support. A timeout, panic, missing marker,
or failed-halt marker fails the run. Logs default to `target/rv64-qemu.log`;
use `--log PATH` to retain each run separately.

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

Validated on the original HiFive Unmatched A00, PCB revision 3, with 16 GiB
RAM, four U74 application harts, and the stock 2021-04-07 U-Boot 2021.01.
The acceptance suite passed on hardware, including repeated PLIC/UART delivery.
Current development boots use JTAG RAM uploads and the stock microSD firmware
and DTB. Earlier USB boot files are no longer a supported boot source: the
disposable USB stick now holds native storage acceptance data.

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
  ownership checks. Page tables, guarded stacks and mapping maintenance have
  separate implementations under `arch/x86_64` and `arch/riscv64`.
- `arch/*/context.rs` owns register layout, initial stack alignment, context
  switching, extended state, interrupt masking and address-space installation.
- `platform/mod.rs` supplies counter ticks, timer programming and rescheduling
  to the shared scheduler. Existing APIC/HPET/ACPI support is under
  `platform/x86`; SBI, FDT, PLIC and UART support is under `platform/rv64`.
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
  were added; NVMe has no installed endpoint on the tested board.

See `VALIDATION.md` for commands and recorded results.
