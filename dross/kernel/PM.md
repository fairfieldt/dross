# Private platform S3 boundary

`SYSTEM_SUSPEND` (59) is a privileged development boundary. It requires a
System resource with WRITE, a pointer to `dross_abi::pm::Request`, and the exact
64-byte size; the three other syscall arguments must be zero. The caller must
run on CPU 0. It does not quiesce applications or drivers, prepare AML, arm RTC,
own the watchdog, or restore peripheral PCI configuration. The private userspace
coordinator retains those responsibilities and their capabilities.

The fixed little-endian request is u32 version=1, u32 operation (0 PREFLIGHT,
1 ENTER), u64 flags=0, u64 earliest recovery fire time in monotonic ns, u64 final
PM1a value, u64 final PM1b value, and three zero u64 reserved fields. There are
no caller-provided addresses, ports, callbacks, or arbitrary register writes.
The kernel derives FACS, PM1, ECAM, IOAPIC, HPET and AMDVI from checked firmware.

Result flag KERNEL_READY=1 means validation only for PREFLIGHT. Only a successful
ENTER return with KERNEL_READY permits PPM1 Restore. RESUMED=2 is present only
when firmware returned through the reserved FACS vector and retained CPU
checkpoint. A final entry callback that returns without S3 restores kernel
owners and returns KERNEL_READY alone. The coordinator must abort firmware
preparation and unwind, without claiming suspend. Rejected preflight/arguments
return native Error values before stopping AMDVI or changing CPU state.

Preflight requires a strict initialized AML owner which has written S3 SLP_TYP
with SLP_EN clear, prepared the exact FACS vector, and armed its checked +20s
RTC recovery alarm last. The system-capability owner attests that AML selected
S3; this kernel boundary deliberately has no AML interpreter. The requested
PM1 values must exactly equal the live 16-bit controls plus SLP_EN, with SCI_EN
set and GBL_RLS clear. Absent banks require zero. Recovery must be more than
one second away and no more than thirty seconds away; the deadline is checked
again at the final write. Fixed RTC wake enables and RTC AIE/other interrupt
masks must agree. The kernel and private acpid use the established NMI-unmasked
policy, and acpid pauses all RTC index/data access across this syscall. Each
ENTER consumes its recovery deadline once. Replaying it returns Busy, including
after a no-sleep return; checked Abort and a fresh alarm are required. This
prevents reusing an RTC alarm which already fired while monotonic time paused.

All driver-owned PCI functions must have BME clear. Active ATS/PRI/PASID or malformed
PCIe capability lists reject preparation. Inaccessible extended config, a
version-zero header or a broken interior list cannot hide an active requester.
Conventional functions without a
PCIe capability are not treated as extended config space: Deck dummy host
functions mirror their initial 256 bytes there. All IOAPIC routes must already
be masked; this matches the current native service's serialized SCI polling.
The trusted kernel AMDVI BDF retains its own PCI state. The exact Deck LPC fabric
can additionally become kernel-owned only through the checked policy below;
its immutable BME does not describe a running DMA engine. Native AMDVI support
is scoped to the Deck's root-bus 00:00.2 Van Gogh AMDVI. A unit behind a bridge, another
native IOMMU, programmable HT MSI mapping, reduced-hardware ACPI, or non-I/O
PM1 blocks is rejected rather than partially restored.

Entry parks APs only at the existing user/idle safe points, repeats preflight,
and reserves the shared low trampoline exclusively for firmware wake. It stops
AMDVI with original device table, DTEs, domain roots, DMA allocations, event and
command storage retained, checkpoints the existing BSP continuation, flushes
caches, and writes only the validated final PM1 controls. Each AP flushes its
own captured context/XSAVE and retained state before publishing PARKED; the
BSP's final WBINVD also flushes the wake image and shared FACS. All mappings and
snapshot allocations exist before AP parking. No scheduler or PerCpu is rebuilt.

On return from firmware the kernel first clears/verifies any peripheral BME
which firmware re-enabled. Before readiness, every retained BDF must remain
reachable with the original identity/header/class and saved bridge bus-number
routing. A bridge reset which hides a leaf fails closed; a present-only scan
would not establish DMA exclusion. This inventory is allocated at boot, and
no new requester can be introduced during entry. It restores only its AMDVI PCI D0/secure-device
aperture, fixed HT MSI mapping and command state; AMDVI's existing owner restores
its MSI and original translation/event/command backing. Saved capability offsets
are revalidated against their original chain and immutable fields before any
write, and conventional pointers must be aligned as read. Peripheral BARs, bridge
windows, PM states and MSI/MSI-X remain pcid's PPM1 responsibility. IOAPIC routes
are restored masked, PICs remain masked, HPET main clock/control is restored and
checked, and retained CPU/AP state is restored before KERNEL_READY is returned.
CPU-local APIC timers and kernel MSI notification ownership retain their existing
objects. Peripheral BME stays off until explicit PPM1 Thaw and driver resume.

The BSP's restored TSC keeps monotonic time excluding S3. On a real wake, the
kernel reads battery time once using `linux::set_clock()` while APs remain
parked and acpid's exclusive RTC owner is paused, resynchronizing wall time.
This is the additional serialized RTC reader beyond initial bootstrap; no RTC
alarm/time/date register is written by this resynchronization. Generic absolute
wall-clock timer accounting and a general session freezer remain production
power-management work, not claims of this development boundary.

If preflight after parking fails, AP parking is undone before returning its
error. After AMDVI stop begins, uncertain IOMMU, PCI, IOAPIC, timer or CPU
restoration must fail-stop with APs and all DMA backing retained. Returning an
ordinary error could let userspace release a driver gate or free a domain while
hardware still reaches that memory. The watchdog/recovery owner handles that
state; the kernel does not attempt to free, reassign, or hide uncertain backing.

QEMU acceptance (`deck/test-system-pm.py`) invokes this exact internal boundary,
not the older CPU-only sleep routine. It checks invalid arguments/deadlines,
active-BME rejection, a no-sleep callback which restores kernel owners without
RESUMED, and genuine S3 evidenced by QMP suspended/system_wakeup. A live attached
EDU domain and mapped frame survive both paths, execute fresh DMA after wake,
and deny that same DMA after domain teardown. The BSP also carries recognizable
live TLS, x87, MXCSR and vector state; APs return to their retained contexts and
acknowledge IPIs. QEMU resets EDU BAR0 on S3; a test-only PPM1-equivalent restore
with BME off precedes AML wake and saved-command thaw. Production never delegates
peripheral BAR restoration to this kernel module.

```
cargo test -p dross-abi --target-dir target/deck-system-pm
python3 deck/test-system-pm.py --cpu amd --smp 8
python3 deck/test-system-pm.py --cpu amd --smp 4
python3 deck/test-system-pm.py --cpu intel --smp 4
```

The `pm-platform-test` feature is QEMU-only and runs before native device drivers.
Its optional interpreter/RTC dependencies are absent from the normal kernel.
Native ACPI preparation/arm/abort passed in `results/deck-20261104/boot79/`,
with GPU and both USB controllers paused and exact post-resume Vulkan/wired
checks. The privileged ENTER path and complete Deck S3 remain untested.

## Exact Deck LPC owner

The LCD Deck's 00:14.3 `1022:790e`, revision 0x51, class 0x060100 and Valve
subsystem `1e44:1776` has PCI command BME read-only at one. Treating that bit as
a writable endpoint exclusion latch prevents preparation even when every DMA
path is unused. `pm_fch.rs` establishes a separate kernel owner before init,
only for this exact identity/layout, checked FADT legacy flags and SPI aperture.
Other LPC functions receive no exemption. Its BAR0 is a write-only IOAPIC base;
this owner never probes, saves, writes or restores it as an endpoint BAR.

The boot probe requires the 8237 I/O decode and FCH MMIO decode already enabled,
a non-floating DMA page register, documented eSPI master capability, neither
eSPI upstream-memory posting nor reset active, and ROM-copy DMA neither running
nor reporting error. Unknown/zero/all-ones eSPI decode refuses ownership. ROM
B8 is read only: writing its start bit or replaying reserved bits could start
a transfer. The eSPI reset bit would flush/reset the EC link and is never used;
an enabled upstream-memory path requires its own supported owner and refuses
this policy. No eSPI configuration or ROM-DMA register is written.

Only then does the owner close and read back LPC config40.LegacyDmaEnable bit2
and config78.LDRQ0Enable bit2, preserving unrelated controls. The cited PPR
documents LDRQ0, not a second invented gate. With external requests excluded,
it masks both unused 8237 controllers, master-clears both to reset command and
software requests, then leaves all channels and cascade masked with checked
general-mask readback. This OS has no ISA DMA allocator or clients; it never
restores unknown firmware channel programming or allocates a low-memory buffer
to them. A later ISA DMA implementation must replace this no-client policy.

Controller command/request/address/count/mask ports 0x00..0x0f and 0xc0..0xdf
are permanently reserved before init can grant an I/O bitmap. A partial write
failure retains that reservation but never advertises a kernel-owned BDF.
POST/debug ports 0x80..0x83 remain available for the firmware's S80H method;
their availability does not permit starting a controller transfer. Explicit
System/MMIO capabilities remain trusted platform owners rather than an ISA
DMA allocation interface.

Every preflight rechecks this proof read-only after AML `_PTS`, and again with
APs parked before AMDVI stops. Firmware wake re-establishes the known unused
controller state before AMDVI resumes, while requiring unchanged identity,
SPI/decode and inactive independent ROM/eSPI paths. Any uncertainty refuses
preflight or fail-stops the wake path. The LPC BDF is supplied to pcid as
kernel-owned only after the complete boot proof succeeds.

This establishes reset/no-client ownership, not a generic posted-transaction
drain acknowledgement. Master-clear is documented to reset the 8237 into Idle;
masking alone would not exclude nonmaskable software requests or block-mode
work. AMDVI Completion Wait serializes its command queue; it is not an LPC
engine-idle oracle. Linux supplies relevant supported precedent: its i8237
syscore owner has a resume reset and no suspend drain, and driverless PCI PM
does not require an immutable LPC BME bit to read back zero. Normal device
suspend precedes AP-offline/syscore IOMMU stop. We retain that firmware handoff
model while explicitly excluding the independent paths this OS does not own.

Primary references and hashes are archived in
`results/deck-20261104/lpc-dma-reference/` and
`results/deck-20261104/lpc-architecture-review/`: AMD PPR55772-A1 rev3.08
config40/78/B8, PMx000/004, ESPIx2c/34; Intel 8237A 231466 Master Clear and
software-request semantics; Linux24a19b953e2a `arch/x86/kernel/i8237.c`,
`drivers/pci/pci-driver.c`, `kernel/power/suspend.c`, and AMD IOMMU syscore PM.

The pure policy tests cover gate-before-reset ordering, no ROM/eSPI writes,
unknown/active-path rejection before writes, failed gate/mask readback, exact
identity/decode, changed-state refusal, and I/O reservation boundaries. Native
boot probe/readback acceptance is required before any Deck ENTER test.

```
rustc --edition 2024 --test kernel/src/pm_fch_policy.rs -o target/deck-fch-pm/policy-tests
target/deck-fch-pm/policy-tests
```
