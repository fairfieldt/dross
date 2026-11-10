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
3. **Installation:** initially no custom-OS boot environment was installed. The owner
   authorizes the small internal bootstrap modification while preserving the
   existing macOS installation and user data. Inspect the disk and prepare the
   exact allocation/recovery procedure before applying it. The tethered m1n1
   bootstrap and owner Recovery authorization are now complete. This decision does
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
7. **GPU trust:** use a trusted native userspace AGX hardware owner and isolate
   applications through restricted GPU connections and authorized memory
   mappings. The owner chose “Trusted AGX owner; isolate applications.” Full
   isolation of the hardware owner is not an initial port requirement; verify
   the UAT/firmware enforcement boundary and application isolation explicitly.
8. **First accelerated milestone:** the owner chose “Accelerate apps first;
   retain current scanout.” Target hardware wgpu and OpenGL/GLES applications on
   the inherited panel path. Full DCP display ownership, brightness/modes and
   optimized presentation are follow-up work.
9. **Initial internal storage:** the owner chose “Dedicated dross filesystem
   first.” Defer APFS file access. Preserve macOS and Recovery, and review the
   concrete partition sizes/layout separately before allocation. This decision
   does not select a partition or encryption policy. The initial implementation
   can reuse the existing native `fsd`/ext4 path.
10. **Power architecture:** the owner chose “Shared power service with platform
    backends.” Common policy and driver coordination belong in userspace;
    ACPI/Apple mechanisms remain platform-specific.
11. **Speaker safety:** the owner confirmed that speaker protection is required.
12. **Source integration:** useful committed Servo work may be pulled into the
    M2 branch when it helps. This does not require a separate confirmation.
13. **Wi-Fi control:** use a common scan/join/disconnect/radio API across supported
    hardware, with restricted credential access and private driver backends.
14. **Driver recovery:** attempt safe local recovery, leave a noncritical device
    offline if that fails, and reboot when a critical device cannot safely
    recover. Retain uncertain DMA backing until quiescence is proven.
15. **Independent boot:** normal installed dross must boot without pinkerton or
    the development cable while macOS remains available. Start with an external
    data disk; internal installation is a later target.

## Setup evidence and remaining checks

- The [initial inventory and host setup](apple/README.md) confirm J413/Mac14,2,
  24 GiB RAM, 1 TB internal SSD, macOS 26.5.1 and firmware `mBoot-18000.120.36`.
  The macOS APFS physical store is `disk0s2`, initially 994.66 GB with about
  189 GB free. The initially snapshot-constrained minimum equaled its current size.
- The owner authenticated the installer, approved deleting the blocking local
  snapshot, then instructed us to stop waiting for the backup and proceed.
  The backup was stopped and three blocking local snapshots were removed.
  The physical store was shrunk by 2,999,095,296 bytes; its APFS check passed.
  The 2.5 GB Dross development stub and Recovery authorization are complete.
  The backup destination and macOS system snapshots were retained.
- Pinkerton runs macOS 27.0.1. The data cable and C922 camera are visible and a
  physical-screen capture succeeded. The USB m1n1 proxy, RAM chainloading and two
  native dross probes worked. The second probe returned to the installed proxy
  in 66.8 seconds with a 60-second watchdog. DFU restore remains untested.
- The owner moved the Deck peripherals to hallow. The expected Cruzer serial
  is present with 8.6 GB EFI and 119.4 GB Linux partitions, and RTL8153 is using
  configuration 2. Read-only filesystem inspection over SSH was restricted by
  macOS Files and Folders permissions; inspect through an authorized local
  Terminal before changing any files. Native read-only listing and scoped write
  verification subsequently passed. The app profile uses a new `/dross-m2/home`
  directory and pins the ext4 filesystem UUID; existing Deck files remain.
- `hallow` is registered in gpuq as a controller resource on `ms.tdf.sh`. Use its
  lease for native boot and storage changes. The watchdog recovery path is proven;
  the owner returned to macOS 26.5.1 and LAN SSH verified the original volume group,
  Nix Store, system snapshot and both Recovery containers. Dross development
  remains the default boot choice; the owner did not select Always Use for macOS.

Resolve these through inventory and experiments, using available evidence before
asking the owner for facts the machines can provide. The minimal bootstrap scope
is already authorized; preserve macOS and user data throughout installation.

## Unknowns to resolve experimentally

| Unknown | Proposed starting point | Evidence needed / consequence |
| --- | --- | --- |
| Actual boot state | Linux Image + loader-personalized FDT, fresh entropy and module bundle | Capture primary and secondary EL/cache/MMU state and relevant system registers. Verify the J413 firmware/m1n1 combination, rather than assume any upstream head is compatible. |
| EL1 with 4 KiB CPU pages | Basic native entry, kernel translations and allocator demonstrated twice; keep existing VM/ABI | User translations/fault containment, timer/FIQ scheduling and SMP now pass the native suite; retain the existing VM/ABI and extend stress/recovery tests. A 16 KiB CPU-page migration would also affect allocator, user ABI, unixd/ELF loading and toolchain assumptions. |
| Apple-specific EL2 setup | Guard all GIC accesses; explicit Apple entry path | Check E2H/HCR behavior, timer permissions, FIQ routing and implementation-defined registers. No unsupported-system-register access may precede observable diagnostics. |
| Secondary handoff | Use FDT spin tables and MPIDR rendezvous | Confirm entry state, reserved holding-pen lifetime, cache publication and zero argument convention. Test a delayed secondary and partial startup without reusing its live stack. |
| Surviving debug channel | Firmware framebuffer plus an identified UART route and bounded memory log | m1n1 shuts down ordinary USB I/O before handoff. Verify what can be captured after a fault/reset; hypervisor-assisted experiments are separate from native boot acceptance. |
| Display format and lifetime | Native console works with inherited `x2r10g10b10` scanout; keep software composition | Firmware reports 2560×1664 with 10240-byte stride; m1n1 provides the notchless handoff. Verify long-term scanout/backlight stability and userspace ownership. If DCP is necessary, minimal DCP work becomes a prerequisite. |
| DMA granules and authority | Dedicated complete-granule buffers; no arbitrary physical DMA grant | Read each DART's parameters and stream relationships; prove 4 KiB CPU allocation cannot expose neighboring memory through larger device mappings. Account for multiple DARTs/streams serving one controller. |
| Device coherency and MMIO ordering | Follow each binding, not one board-wide assumption | Prove CPU/device visibility under stress; use required device/nonposted attributes and cache synchronization. |
| Firmware ownership | Preserve inherited firmware state until explicit takeover | Record which coprocessors/mappings remain active, what must be quiesced and which endpoint/version protocols apply. Avoid blanket DART, PMGR or coprocessor resets. |
| MTP input | DockChannel HID with ASC/RTKit, DART and SMC reset support | The pinned 13.5 firmware is extracted and digest-checked locally; keyboard/STM/multi-touch initialize, and owner interaction passed. Verify layout, repeat, special keys, scrolling, haptics and restart. Host-generated seat events do not settle this. |
| USB development link | Boot-attached Anker A8380 RTL8153 CDC-ECM and identified Cruzer, starting with USB2 | Prove M2 port role/PHY/power initialization, DART/xHCI adaptation and descriptors at the chosen speed. Deck evidence establishes a reusable device protocol, not the Apple host path. USB4 and hub hotplug are not initial dependencies. |
| Internal storage isolation, deferred | ANS2 with privileged SART/NVMMU enforcement | Determine enforceable register ownership and firmware memory lifetime. If full untrusted-driver isolation is not feasible initially, classify ANS as trusted and restrict its block clients to an explicitly designated scratch partition. |
| Reset, idle and thermal behavior | Bounded tests, watchdog/reset, SMC reporting; no deep suspend initially | Prove recovery from failed payloads, counter consistency across P/E cores, bounded idle wakeup and acceptable temperatures. Treat suspend/lid resume as a separate dependency graph. |

## Boundaries to retain in the handoff

- The supplied research is a useful starting point. It does not establish
  current firmware compatibility or authorize importing every referenced driver.
- AIC is necessary, but FIQ masking and vectors are equally necessary; merely
  replacing GIC register accesses will not make scheduling reliable.
- Native EL1, 4 KiB userspace VM/faults, AIC/FIQ, all eight cores and translated
  16 KiB USB/MTP DMA now have physical evidence. Negative DMA tests and
  recoverable driver restart remain open.
- A first framebuffer demo can precede DCP/AGX. Built-in input cannot be assumed
  from U-Boot keyboard support; the kernel must own its post-handoff driver.
- No estimate for AGX, suspend, Wi-Fi or broad M-series coverage follows from
  successful J413 kernel bring-up. Define each claim by its hardware gate.
- `port/apple-m2-20261110` extends the original planning branch with the guarded
  EL2 entry, 10-bit console, host tools and bounded probe. It now includes the native kernel/SMP, framebuffer desktop, USB and initial
  MTP transport work. All eleven packaged apps have launched; the owner exercised
  built-in input successfully. Focused layout/repeat/scroll/haptic tests and longer
  stability/recovery acceptance remain open.
