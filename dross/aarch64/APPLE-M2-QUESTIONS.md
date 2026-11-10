# Companion: M2 unknowns and decisions

Companion to the [bring-up plan](APPLE-M2-PLAN.md), reviewed against main
`ab1e97ef338ec3eb32e7043712bcf6fe161d3b0c` on 2026-11-10.

## What the code already answers

Dross is written in Rust, uses handles as capabilities, and runs drivers and
Oscar services in userspace. It already has an AArch64 kernel, scheduler, native
program ABI, Unix personality and software desktop. There is no need to ask
whether this is a new C kernel or choose Mach versus seL4 before starting.
The first target is J413/T8112; J415 is a separate board-validation task.

## Owner decisions, confirmed 2026-11-10

1. **Machines:** `hallow` is the target 13-inch M2 Air; `pinkerton` is the
   development and recovery host.
2. **Initial system:** RAM-loaded apps are acceptable. Target external USB
   persistence and wired Ethernet before Wi-Fi or internal ANS storage. The
   interactive Oscar milestone still includes the internal display and built-in
   keyboard/trackpad, while USB work can proceed in parallel after protection
   and power foundations are ready.
3. **Installation:** no custom-OS boot environment is installed. The owner
   authorizes the small internal bootstrap modification while preserving the
   existing macOS installation and user data. Inspect the disk and prepare the
   exact allocation/recovery procedure before applying it. This decision does
   not designate a macOS partition for destructive driver tests.
4. **Peripherals:** reuse the Deck's Anker A8380 USB/Ethernet hub and, if suitable,
   its SanDisk Cruzer. The [Deck notes](../deck/README.md#hardware-and-recovery)
   identify RTL8153 `0bda:8153`, Cruzer serial `4C530000270104204405`, FAT UUID
   `1E41-5AEB`, label `DROSSBOOT`. The existing CDC-ECM path has physical Deck
   evidence. Recheck identity, contents and live use before relocation or writes;
   preserve existing boot files and unique data. Hub hotplug is not part of the
   initial acceptance.
5. **Code reuse:** GPL reuse is acceptable; the project will move to GPL before
   public release. Continue recording exact licenses and provenance. This
   planning branch changes no license files.
6. **Privilege level:** start dross at EL1, with explicit loader/entry EL2 setup
   as needed. No persistent EL2 monitor is required. Native EL1 execution does
   not imply running as a virtual machine.

## Setup facts still to inspect

- The [initial inventory and host setup](apple/README.md) confirm J413/Mac14,2,
  24 GiB RAM, 1 TB internal SSD, macOS 26.5.1 and firmware `mBoot-18000.120.36`.
  The macOS APFS physical store is `disk0s2`, initially 994.66 GB with about
  189 GB free. Its snapshot-constrained minimum equals its current size.
- The owner authenticated the installer, approved deleting the blocking local
  snapshot, then instructed us to stop waiting for the backup and proceed.
  Stop the backup and clear the local Time Machine snapshots needed for the
  bootstrap, preserving the backup destination and system snapshots. The
  bootstrap allocation and Recovery authorization still need to be completed.
- Pinkerton runs macOS 27.0.1. The data cable and C922 camera are visible and a
  physical-screen capture succeeded. Actual m1n1 proxy and DFU recovery behavior
  still need verification before native payload testing.
- The owner moved the Deck peripherals to hallow. The expected Cruzer serial
  is present with 8.6 GB EFI and 119.4 GB Linux partitions, and RTL8153 is using
  configuration 2. Read-only filesystem inspection over SSH was restricted by
  macOS Files and Folders permissions; inspect through an authorized local
  Terminal before changing any files. Existing contents still need review.
- `hallow` is registered in gpuq as a controller resource on `ms.tdf.sh`. Use its
  lease for native boot and storage changes; prove the bounded recovery path.

Resolve these through inventory and experiments, using available evidence before
asking the owner for facts the machines can provide. The minimal bootstrap scope
is already authorized; preserve macOS and user data throughout installation.

## Unknowns to resolve experimentally

| Unknown | Proposed starting point | Evidence needed / consequence |
| --- | --- | --- |
| Actual boot state | Linux Image + loader-personalized FDT, fresh entropy and module bundle | Capture primary and secondary EL/cache/MMU state and relevant system registers. Verify the J413 firmware/m1n1 combination, rather than assume any upstream head is compatible. |
| EL1 with 4 KiB CPU pages | Keep existing VM/ABI initially | Test both TTBRs, faults, cache/TLB operations, FIQ routing and timers. Resolve failures before driver work; a 16 KiB CPU-page migration would also affect allocator, user ABI, unixd/ELF loading and toolchain assumptions. |
| Apple-specific EL2 setup | Guard all GIC accesses; explicit Apple entry path | Check E2H/HCR behavior, timer permissions, FIQ routing and implementation-defined registers. No unsupported-system-register access may precede observable diagnostics. |
| Secondary handoff | Use FDT spin tables and MPIDR rendezvous | Confirm entry state, reserved holding-pen lifetime, cache publication and zero argument convention. Test a delayed secondary and partial startup without reusing its live stack. |
| Surviving debug channel | Firmware framebuffer plus an identified UART route and bounded memory log | m1n1 shuts down ordinary USB I/O before handoff. Verify what can be captured after a fault/reset; hypervisor-assisted experiments are separate from native boot acceptance. |
| Display format and lifetime | Keep inherited scanout; software composition | Capture width/height/stride/format and reserved mappings. Handle 10-bit pixels if present. Determine whether scanout/backlight remain stable without DCP; if not, minimal DCP work becomes a prerequisite. |
| DMA granules and authority | Dedicated complete-granule buffers; no arbitrary physical DMA grant | Read each DART's parameters and stream relationships; prove 4 KiB CPU allocation cannot expose neighboring memory through larger device mappings. Account for multiple DARTs/streams serving one controller. |
| Device coherency and MMIO ordering | Follow each binding, not one board-wide assumption | Prove CPU/device visibility under stress; use required device/nonposted attributes and cache synchronization. |
| Firmware ownership | Preserve inherited firmware state until explicit takeover | Record which coprocessors/mappings remain active, what must be quiesced and which endpoint/version protocols apply. Avoid blanket DART, PMGR or coprocessor resets. |
| MTP input | DockChannel HID with ASC/RTKit, DART and SMC reset support | Capture firmware version and the J413 `apple/tpmtfw-j413.bin` provisioning route; verify initialization, keyboard layout, trackpad reports and restart. Host-generated seat events do not settle this. |
| USB development link | Boot-attached Anker A8380 RTL8153 CDC-ECM and identified Cruzer, starting with USB2 | Prove M2 port role/PHY/power initialization, DART/xHCI adaptation and descriptors at the chosen speed. Deck evidence establishes a reusable device protocol, not the Apple host path. USB4 and hub hotplug are not initial dependencies. |
| Internal storage isolation, deferred | ANS2 with privileged SART/NVMMU enforcement | Determine enforceable register ownership and firmware memory lifetime. If full untrusted-driver isolation is not feasible initially, classify ANS as trusted and restrict its block clients to an explicitly designated scratch partition. |
| Reset, idle and thermal behavior | Bounded tests, watchdog/reset, SMC reporting; no deep suspend initially | Prove recovery from failed payloads, counter consistency across P/E cores, bounded idle wakeup and acceptable temperatures. Treat suspend/lid resume as a separate dependency graph. |

## Boundaries to retain in the handoff

- The supplied research is a useful starting point. It does not establish
  current firmware compatibility or authorize importing every referenced driver.
- AIC is necessary, but FIQ masking and vectors are equally necessary; merely
  replacing GIC register accesses will not make scheduling reliable.
- Native EL1 operation with 4 KiB CPU pages and safe larger-granule DMA is the
  recommended experiment, not an already validated M2 configuration.
- A first framebuffer demo can precede DCP/AGX. Built-in input cannot be assumed
  from U-Boot keyboard support; the kernel must own its post-handoff driver.
- No estimate for AGX, suspend, Wi-Fi or broad M-series coverage follows from
  successful J413 kernel bring-up. Define each claim by its hardware gate.
- The only changes in this planning branch are the plan and this companion.
  No new runtime options or unvalidated candidate driver code were retained.
