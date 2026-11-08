# sdm845-lite

This custom board is for boot/handoff modeling. The current full-app 6T layout
emulator uses stock QEMU virt; see [PHONE.md](../../aarch64/PHONE.md). It does
not require this custom QEMU build or claim Snapdragon device emulation.

A QEMU board with the Snapdragon 845's memory map, running under HVF, for testing kernel and driver bring-up against the
OnePlus 6T's layout before there is a phone.

**A pass here shows the model agrees with our reading of the hardware. It says nothing about a real phone.** Nothing in this
directory has run on one. The model comes from Linux's drivers and device tree, and from offline reading of OnePlus's ABL in
`results/oneplus-6t/firmware/abl-findings.md`. It can't show caches, memory attributes, speculation, security faults, QHEE,
real timing, or registers touched with their clock off.

## Build

    phone/qemu/build.sh

This clones QEMU v11.1.0 into `target/qemu`, applies `patches/`, and builds and signs `aarch64-softmmu` with HVF. It needs
Homebrew's glib, ninja, pixman and pkgconf. The Mac build has no TCG, so it can't run anything but HVF. `target/` may be
deleted at any time, and this rebuilds it in a few minutes.

To change the board, work in `target/qemu`, commit there, then export:

    cd target/qemu && git format-patch --no-signature --zero-commit -o ../../phone/qemu/patches v11.1.0..HEAD

## Run

    phone/qemu/run.sh DIR/load.json [QEMU ARGS...]

`SDM845_TIMEOUT` bounds the run, 300 seconds by default. `load.json` is what `phone/abl_sim.py` writes. Paths are relative to it, and
addresses are numbers or `"0x..."` strings:

| Field | Meaning |
|---|---|
| `kernel`, `dtb` | Required. The Image is loaded at the entry address with its header ignored, including `text_offset`. It is decompressed. The tree gets what ABL would add and it lacks. |
| `initrd` | The ramdisk, if any. |
| `kernel_entry` | Where to load and enter. Default `0x80080000`. |
| `dtb_addr`, `initrd_addr` | Checked, not used. A value that differs from ABL's stops QEMU. |
| `ram` | List of `{"base", "size"}`. Each must fit `-m`, which defaults to 8 GiB. |
| `cmdline` | Not from `abl_sim.py`, whose tree already has one. Appended to `/chosen/bootargs` after a NUL, as ABL does, so a C string reader misses it if the tree already sets `bootargs`. Dross takes GENI as its console only with `console=ttyMSM0` here. |
| `cmd_db` | A table to put at `0x85fe0000`, which makes that region RAM. Without it, the region traps like any other. |

Take a screenshot from the monitor with `-monitor stdio` and `screendump FILE`, or use `-display cocoa` for a window.

## What's on the board

| Block | Address | Model |
|---|---|---|
| RAM | `0x80000000` | Real |
| 8 CPUs | MPIDR `n << 8` | `-cpu host`. MIDR `0x517f803c` on 0-3, `0x516f802d` on 4-7, from a Galaxy S9 log |
| PSCI | SMC | QEMU's |
| GIC | `0x17a00000`, `0x17a60000` | Software GICv3, one security state |
| Arch timer | INTIDs 19 virtual, 18 physical, 17 secure, 16 hypervisor | 24 MHz, which HVF fixes. The phone is reported as 19.2 MHz |
| GENI UART | `0xa84000`, SPI 354 | FIFO mode as `qcom_geni_serial.c` uses it, with no line timing |
| Scanout | `0x9d400000`, 1080x2340, stride 4320 | Real RAM, shown as a display |
| Autorefresh | `0x0ae71030` | **An assumption.** Reads `0x80000001` at handoff, from XBL's config and code, not a register read. Clearing bit 31 freezes the display |
| GCC, TLMM, PDC, QUP | `0x100000`, `0x3400000`, `0xb220000`, `0xac0000`, `0x8c0000` | Read back, plus the polling rules in `sdm845_regs.c` |
| RSC DRV 2 | `0x179e0000`, SPI 5 | Acknowledges only |
| Everything else | Up to 36 bits of address | Reads zero, ignores writes, logs with `-d unimp` |

These values are invented, since no phone has been read: the UART's FIFO size and firmware version, the QUP version, the RSC's
version and sizes, and all of `cmd-db`.

## ABL handoff

From OnePlus's 11.1.2.2 ABL, read offline, not Qualcomm's reference, whose fixed addresses are wrong for this build:

    ramdisk = 0x85600000 - (roundup(ramdisk_size, 0x1000) + 0x1000)
    dtb     = ramdisk - (0x200000 + 0x1000)

With no ramdisk, `x0` is `0x853fe000`. It is never 2 MiB aligned. CPU 0 enters at EL1h with `x1`-`x3` zero, I, F and A masked, and
the MMU and caches off. The others stay off until `CPU_ON`. Debug is left at reset's masked value, because ABL doesn't touch it
and nothing has measured it. EL1 itself is inferred.

The board adds these to the tree if they are missing: `/chosen/rng-seed` (512 bytes), `/chosen/kaslr-seed` (8), and `/memory`
`reg` when its size is zero. It always sets `linux,initrd-start` and `-end` when there is a ramdisk. ABL's other edits aren't
imitated, but `abl_sim.py` makes more of them. The board also lists window padding in `/memreserve/`, which ABL doesn't do: see below.

## What stops the machine

Touching these prints a report and exits with status 77:

- **All 23 `no-map` regions of `phone/fixtures/sdm845-oneplus-fajita-dross.dtb`**, 329.35 MiB, generated by `gen_nomap.py`: mainline's
  22, plus the span `0x96500000+0x1800000` over where stock's device tree moves `mba`, `slpi` and `spss`. Its 4 reserved regions
  without `no-map` stay RAM.
- **Registers that reset the phone on a read:** TLMM GPIOs 0-3 and 81-84, and the protected GCC clocks.

This covers reads, writes, pairs, SIMD, instruction fetch and `dc` by address. The report for an access with no syndrome, such as
`ldp`, gives its size as 1. Windows are in 16 KiB pages because HVF's are, which has two effects:

- The framebuffer's region is RAM up to the end of the buffer and traps past it, from `0x9dda4000`.
- Windows cover memory the tree calls free: `0x8c417000+0x1000` and `0xf5d02000+0x2000`. The board adds these to `/memreserve/`, so a
  kernel that honors it never gets them. Dross and Linux do. Boot the dross tree: mainline's lists the span's top, `0x97c00000+0x100000`,
  as free too, and it traps.

Under HVF any other access to MMIO with no syndrome stops QEMU with status 1 and names the address, PC and region. Such an access
is fine on the phone, so treat that as a limit of this model. It catches explicit access only. Speculation through a cacheable map
can't be seen here: that takes the page table audit.

## Tests

    phone/qemu/probes/build.sh
    phone/qemu/probes/test.py --runs 48 --parallel 12 smp abl geni scanout stubs
    phone/qemu/probes/test.py --runs 4 --parallel 2 trap
    phone/qemu/probes/test.py --runs 12 --parallel 6 e2e

The probes are small freestanding programs that report through a RAM log and the console. `e2e` runs `mkboot.py` and `abl_sim.py`
through to this board. Each run also checks the no-map table against the dross tree and `phone/no_map.py`. Run these in parallel, since
dross's races have shown up only with several guests at once. They need LLVM and LLD from Homebrew, and `dtc`.

## Dross

    aarch64/build.sh virtio
    phone/qemu/probes/dross_boot.py --runs 48 --parallel 12 [--ramdisk] [--results DIR]

This is Phase 1's end-to-end test: `mkboot.py` with the dross tree, then `abl_sim.py`, then this board's ABL mode. There's no `console=` in
bootargs, so the UART must stay silent. It reads the frame back and decodes every cell against the kernel's font, and passes only if the no-map
audit's line for 23 regions is on screen and no cell is unreadable. It also reads the kernel's log from guest RAM, which needs no output
device, so a dark screen still says how far dross got.

`--framebuffer-reg` and `--console` change the tree to see past a failure, and aren't the required test. `--trace` lists the registers dross touched.

## Linux as a check on the model

`linux/` boots mainline Linux with the fajita tree. A pass means the model satisfies an independent driver stack. It says nothing
about the silicon, and the `cmd-db` is invented.

    linux/build-kernel.sh WORK                      # on x86_64: see the script for what WORK holds
    linux/make_dtb.py phone/fixtures/sdm845-oneplus-fajita-dross.dtb DIR/dtb
    linux/gen_cmd_db.py LINUX_TREE phone/fixtures/sdm845-oneplus-fajita-dross.dtb DIR/cmd-db
    linux/cross_check.py --kernel DIR --results RESULTS

The results include `touched-registers.txt`, every register Linux touched in order of first touch, a checklist for writing dross's
drivers. Values in it are the model's.

`make_dtb.py` turns off the nodes that have no model. It also removes the RSC's `power-domains`: QEMU's PSCI has no extended power
states, so the cluster domain never appears and everything behind the RSC would wait for it. On a phone PSCI differs here.
