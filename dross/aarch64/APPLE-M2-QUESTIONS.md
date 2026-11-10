# Companion: M2 unknowns and decisions

Companion to the [bring-up plan](APPLE-M2-PLAN.md), reviewed against main
`ab1e97ef338ec3eb32e7043712bcf6fe161d3b0c` on 2026-11-10.

## What the code already answers

Dross is written in Rust, uses handles as capabilities, and runs drivers and
Oscar services in userspace. It already has an AArch64 kernel, scheduler, native
program ABI, Unix personality and software desktop. There is no need to ask
whether this is a new C kernel or choose Mach versus seL4 before starting.
The first target is J413/T8112; J415 is a separate board-validation task.

## Decisions for the owner

1. **Which physical machine and recovery host?** Is the intended J413 the M2
   machine called `hallow` in the ARM VM notes, or another Mac? We still need
   RAM/SSD size, current OS/firmware, a host/cable for tethered work, and the
   reservation/recovery arrangement. The repository only establishes that
   `hallow` hosted M2 VM tests, not that it is this 13-inch Air or is available.
2. **What defines the first deliverable?** Recommended: interactive Oscar on
   the internal panel with the built-in keyboard/trackpad and RAM-loaded apps,
   followed by USB-backed persistence/networking. If internal SSD or Wi-Fi is
   required for the first demo, those tracks move onto its critical path.
3. **What installation/storage scope is allowed?** Is there already an Asahi
   or other custom-OS boot environment? Which boot volume may hold dross, and
   is any exact partition available for later destructive storage tests?
   Planning and RAM-only bring-up do not authorize repartitioning or testing
   writes against macOS user data. A concrete layout/restore procedure should
   precede installation changes.
4. **What is the code-reuse policy?** Recommended: retain the MIT kernel and
   owned interfaces; track third-party code and firmware by exact license and
   source revision, with separately distributed bootloader dependencies.
   Clarify whether separately licensed driver components are acceptable before
   incorporating GPL-only implementations. A Rust translation does not by
   itself settle provenance or licensing.
5. **Is EL2 residency a product requirement?** Recommended: reuse dross at EL1
   with a small, audited loader/entry setup and no new persistent monitor. If
   virtualization or an EL2-resident kernel is required, decide that before
   exception, memory and firmware ownership interfaces stabilize.

These decisions do not block the source refactoring, test-fixture work or
interface design. Machine access and a recovery route do block physical
acceptance; storage authority blocks write testing on that device.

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
| USB convenience | One supported USB2 Ethernet/storage configuration | Prove port role/PHY/power initialization, xHCI adaptation and actual adapter protocol. USB4 support is not needed for the initial development link. |
| Internal storage isolation | ANS2 with privileged SART/NVMMU enforcement | Determine enforceable register ownership and firmware memory lifetime. If full untrusted-driver isolation is not feasible initially, classify ANS as trusted and restrict its block clients to the approved partition. |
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
