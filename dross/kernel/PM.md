# Private platform S3 boundary

`SYSTEM_SUSPEND` (59) is a privileged development boundary. It requires a
System resource with WRITE, a pointer to `dross_abi::pm::x86::Request`, and the exact
64-byte size; the three other syscall arguments must be zero. The caller must
run on CPU 0. It does not quiesce applications or drivers, prepare AML, arm RTC,
own the watchdog, or restore peripheral PCI configuration. The private userspace
coordinator retains those responsibilities and their capabilities.

The i586 kernel uses this same request and result protocol on two legacy-PC
profiles: the Sony PCG-C1MSX and the KVM PIIX machine used by `vaio-vm`.
[Legacy PC S3](PC-S3.md) describes their separate admission and wake checks.
The SMP/AMDVI/Deck design below applies to the x86-64 backend, not the VAIO.

The fixed little-endian request is u32 version=1, u32 operation (0 PREFLIGHT,
1 ENTER), u64 flags (0 or REPORT_PRE_ENTRY_REFUSAL=2), u64 earliest recovery
fire time in monotonic ns, u64 final
PM1a value, u64 final PM1b value, and three zero u64 reserved fields. There are
no caller-provided addresses, ports, callbacks, or arbitrary register writes.
The kernel derives FACS, PM1, ECAM, IOAPIC, HPET and AMDVI from checked firmware.

Result flag KERNEL_READY=1 means validation only for PREFLIGHT. Only a successful
ENTER return with KERNEL_READY permits PPM1 Restore. RESUMED=2 is present only
when firmware returned through the reserved FACS vector and retained CPU
checkpoint. When the final callback skips the sleep write, the kernel restores
its owners and returns KERNEL_READY alone. The coordinator then aborts firmware
preparation and unwinds. If execution continues past the SLP_EN stores without
a firmware checkpoint return, the kernel fail-stops after a bounded wait.

With flags=0, pre-entry failures return the original native errors. With
REPORT_PRE_ENTRY_REFUSAL, a checked refusal before stopping AMDVI returns
PRE_ENTRY_REFUSED=4 after any AP park has been undone. The coordinator can cancel
the matching PCI freeze through PPM1 CancelRestore with BME kept off, run ACPI
Abort, then thaw. A malformed request, held entry lock or replayed RTC token
does not grant cancellation authority.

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

If preflight after parking fails, AP parking is undone before reporting
refusal. Failure to prove that the APs are running again fail-stops. After AMDVI stop begins, uncertain IOMMU, PCI, IOAPIC, timer or CPU
restoration must fail-stop with APs and all DMA backing retained. Returning an
ordinary error could let userspace release a driver gate or free a domain while
hardware still reaches that memory. The watchdog/recovery owner handles that
state; the kernel does not attempt to free, reassign, or hide uncertain backing.

QEMU acceptance (`deck/test-system-pm.py`) invokes this exact internal boundary,
not the older CPU-only sleep routine. It checks invalid arguments/deadlines,
active-BME rejection and its opt-in refusal receipt, a no-sleep callback which
restores kernel owners without RESUMED, and genuine S3 evidenced by QMP suspended/system_wakeup. A live attached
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
checks. See Native S3 below for ENTER and complete Deck S3.

## Native S3

The LCD Deck enters S3 and wakes natively, on BIOS F7A0133: ENTER returned
READY|RESUMED with all eight CPUs, followed by PCI Restore, ACPI wake, PCI Thaw and
GPU, USB and touch resume. Display output returns only with `gpud serve --display-core`; see
`driver/docs/vangogh-display-resume.md`. The stage list, matched measurements and
images are in `results/deck-20261105-power/RESULT.md`.

Two defects behind boots 98 and 104 needed real hardware to find:

- Restore wrote the fixed MTRRs with `SYSCFG.MtrrFixDramModEn` set. Capture reads their
  RdMem and WrMem bits as 0 without it, so that write sent the CPU's low 1 MiB to MMIO.
  The BSP's own cache hid this, but its writes to the trampoline never reached the DRAM
  an AP starts from, and the AP ran stale or empty code. The bit now stays clear. QEMU
  does not model these bits.
- Firmware leaves the FCH watchdog stopped after S3 (control `0x10`), so a checked
  fail-stop during restoration halted forever. The BSP now restarts it first.

The `pm-probe` feature is a bring-up aid for runs with no network or display. The
kernel records stages and coordinator log lines in CMOS bank 2, which survive S3 and
reset. Read them with `deck/pm-marks.py` on SteamOS. Linux's `/dev/mem` shows RAM below
1 MiB as zeros, which is why the boot107 RAM collector read nothing. The ring uses bytes
seen to stay zero across boots on this unit; `0xf6` does not hold data.

## Exact Deck LPC owner

The LCD Deck's 00:14.3 `1022:790e`, revision 0x51, class 0x060100 and Valve
subsystem `1e44:1776` has PCI command BME read-only at one. Treating that bit as
a writable endpoint exclusion latch prevents preparation even when every DMA
path is unused. `platform/x86/pm/fch.rs` establishes a separate kernel owner before init,
only for this exact identity/layout, checked FADT legacy flags and SPI aperture.
Other LPC functions receive no exemption. Its BAR0 is a write-only IOAPIC base;
this owner never probes, saves, writes or restores it as an endpoint BAR.

The boot probe requires the 8237 I/O decode and FCH MMIO decode already enabled,
a non-floating DMA page register, documented eSPI master capability, reset
inactive, and ROM-copy DMA neither running nor reporting error. Fresh slave0
configuration must match the accepted General 0x9b2c000f and Peripheral 0x1113,
with bus mastering disabled and the peripheral channel enabled/ready. The
host upstream-memory permission may remain enabled because the target cannot
generate bus-master cycles with its own BME clear. Unknown/zero/all-ones eSPI decode refuses ownership. ROM
B8 is read only: writing its start bit or replaying reserved bits could start
a transfer. The eSPI reset bit would flush/reset the EC link and is never used;
an unknown upstream-memory owner refuses this policy. Host/slave BME, channel
enables, clock, I/O mode, resets and ROM-DMA registers are never written.
Configuration GETs use the bounded command-mailbox ownership described below.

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

Every preflight obtains a new bounded configuration GET after AML `_PTS`, and
again with APs parked before AMDVI stops. Validation writes the command mailbox
and temporarily masks/restores its command interrupt; it never changes sleep,
channel, BME, legacy request gates or controller reset state. Firmware wake re-establishes the known unused
controller state before AMDVI resumes, while requiring unchanged identity,
SPI/decode, fresh target BME0 and inactive ROM-copy DMA. Captured masked
IOAPIC routes are restored before this query, and it completes before retained
AMDVI resumes. A no-sleep return uses the stricter ordinary Owned state. Any uncertainty refuses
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

The pure policy tests cover gate-before-reset ordering, no ROM/eSPI enable writes,
unknown/active-path rejection before writes, failed gate/mask readback, exact
identity/decode, changed-state refusal, and I/O reservation boundaries. Native
boot ownership/readback passed in boot91; native post-`_PTS` validation,
FirmwareWake and ENTER remain separate pending acceptance steps.

```
rustc --edition 2024 --test kernel/src/platform/x86/pm/fch_policy.rs -o target/deck-fch-pm/policy-tests
target/deck-fch-pm/policy-tests
```

Boot82 reached the normal desktop and passed a fresh exact wired transfer, but
correctly refused LPC ownership: host eSPI control1 was 0x12ff02, with its
upstream-memory permission enabled. The cap/decode/ROM/8237 observations matched
the documented profile; this does not prove an upstream requester is active or
inactive. The refusal is named `EspiPermission`, separately from controller
reset. LPC ownership and native ENTER remain blocked on a supported proof.

An initial diagnostic can issue standard GET_CONFIGURATION for slave registers
0x08 and 0x10 before userspace starts. Slave peripheral CFG0x10 bit2 is its
independent bus-master enable; disabling it is distinct from disabling the
peripheral channel, which also resets that channel. The diagnostic writes only
the host command mailbox and acknowledges its completion bit. It never issues
SET_CONFIGURATION, reset, virtual-wire commands or enable changes. Each
ready/sent/completion wait is bounded to 100us as in coreboot's AMD controller
implementation. An enabled command interrupt, existing error, timeout, failed
acknowledgement or changed host configuration refuses the query. Unrelated
VW/OOB/flash/error flags remain untouched. No controller cancel/reset is used
to conceal a failed transaction.

The PPR's upstream header-valid flag describes OOB/flash packets, not pending
upstream-memory traffic, and is logged under that narrower name. Neither that
flag nor the command-mailbox completion is a memory-DMA drain acknowledgement.
The eSPI base specification additionally requires no outstanding non-posted
completion before clearing the slave BME. Its HOST_RST_WARN/ACK handshake
quiesces upstream requests as part of platform reset. After ACK the target
cannot send peripheral traffic or host-domain SCI/SMI/IRQ virtual wires until
PLTRST# is deasserted, so this is not a reversible preparation/abort drain.
No new ownership exception follows
merely from a query result.

Primary source snapshots, URLs and hashes are in
`results/deck-20261104/espi-review/`: Intel eSPI interface base specification
327432-004 rev1.0 and 841685 rev1.6 (Peripheral Channel Configuration and Host Reset Warn), plus
coreboot AMD `espi_util.c` at eab226a1c3f7ee496afbd88882f1e55f8f60ae6d.
The original PPR55772-A1 documents the host command/status register layout.

```
rustc --edition 2024 --test kernel/src/platform/x86/pm/espi.rs -o target/deck-fch-pm/espi-query-tests
target/deck-fch-pm/espi-query-tests
```

Boot84 preserved the retained setup without issuing a command: interrupt enable
was 0xffffffff, interrupt status 0x10000010, and DN_TXHDR0 0x00100001. The
guard returned InterruptOwner and the before/after snapshots matched. The
status is sticky command-complete plus NO_RESPONSE; it is not a live DMA-busy
indicator. Host control1 maps command events to IRQ 23 and errors to SMI, while
the EC's target SCI virtual wire and ACPI SCI9 are distinct paths. The Intel
base specification also allows NO_RESPONSE to a configuration read during
initialization to indicate an absent target; absence is not inferred from this
old flag alone.

Boot86 added read-only historical DN_TXHDR1 command data/response
and DN_TXHDR2, LPC PCI44/48, the eSPI first-four I/O decode windows, and FCH
SMI90/98/c4. DN_TXHDR1 is explicitly historical: a value left by a completed
or failed command cannot establish current slave BME. FIFO data ports 0x0c,
0x18 and 0x7c are not read for this snapshot. LPC44 bit30 enables the ACPI
62/66 pair. The eSPI diagnostic separately reports explicit generic-window
coverage of each port and subtractive-decode permission; it does not resolve
overlapping decode priority or silently assume absence of newer windows.
SMI90 bit18 is the pending eSPI source146, SMI98 bit31 is global SMI-disable,
and SMIc4 bits5:4 select source146 disable/SMI/NMI/IRQ13. None is acknowledged
or changed. That snapshot retained the conservative query and LPC permission
guards; no command-owner handoff followed merely from those observations.

Boot86 captured historical CFG data 0x1113, explicit eSPI I/O windows covering
both EC ports, and SMI 146 disabled/not pending. The overlapping LPC enable is
not interpreted as absence of eSPI. The separate boot-only command handoff
verifies CPU0/interrupts-off, the MADT-derived IRQ 23 route still masked, SMI 146
disabled/not pending, the unchanged command23/error-SMI mapping, no active
mailbox or OOB/flash header, and exactly the known completed slave0 GET_CFG10
with sticky NO_RESPONSE. The historical data and all status bits are logged
before any mutation. No slave state is inferred from the historical response.

This handoff temporarily masks only host command-completion enable bit 28, verifies
all other enables and setup unchanged, then deliberately services only the
old command's done/NO_RESPONSE flags with W1C 0x10000010. Every unrelated
VW/OOB/flash/error indication remains untouched. It runs the ordinary guarded
GET_CONFIGURATION 0x08/0x10 operations with fresh completion/error checks and
rechecks interrupt isolation between queries. It restores its saved enable
bit on every Result failure, verifies all other enables, configuration and
decode unchanged, and rechecks isolation. An unexpected other owner's setup
change is reported, not overwritten by a stale snapshot. A failed interrupt
enable restore fail-stops for watchdog recovery. No reset, channel enable,
clock, I/O mode, BME, virtual-wire, SCI or global SMI setting changes.

Native89 accepted the handoff and fresh GET 0x08=0x9b2c000f / GET 0x10=0x1113,
restored INT_EN 0xffffffff and unchanged globals/slave/decode, with final status 0.
Strict ACPI/EC/SCI, HID, wired transfers, storage parking and GPU/window checks
continued normally. That image deliberately retained the ownership refusal.
Native91 subsequently accepted the retained owner with kernel
`b9d855b629e01819cb47f43505b4f76c94612ae00f0e7bccaab3a1ca3f4154b2`.
`boot91/native-early-log.txt` records Boot and two Owned fresh query pairs,
control40 changing 0x1c to 0x18, control78 staying 0x90, both mask nibbles 0xf,
unchanged ROM 0x336d0004, and kernel ownership of 00:14.3. pcid received
`[0002, 00a3]`. Strict ACPI/EC/SCI and input initialization continued; the
original wired peer passed exact 131072-byte upload/download, storage parked,
and exact Vulkan/scanout/window checks passed. These prove normal boot
ownership, not post-`_PTS` or FirmwareWake behavior. No kernel PREFLIGHT or
ENTER was run. Frozen source, 27 host tests and actual AMD8 QEMU S3 evidence
are in `results/deck-20261104/kernel-lpc-owner-1/`; see
[FCH provenance](FCH-PROVENANCE.md) for the register/source mapping.


The retained configuration owner has distinct Boot, Owned and FirmwareWake
states. Boot services only the accepted completed firmware GET10's recorded
done/NO_RESPONSE. Ordinary Owned calls require clean command/error flags and
the previous kernel-owned GET10 response; an unexpected done/error is not
acknowledged as another boot fault. Every call obtains new 0x08/0x10 values and
checks the exact saved host setup, decode, interrupt enables, IRQ 23 mask and
SMI 146 state. A changed capability, BME, routing or error quarantines the owner.
Its BDF, mappings and reservations remain held; no reset/reassignment/retry
conceals the loss of proof.

Only a real FACS resume selects FirmwareWake. With captured masked IOAPIC
routing restored, it may reclaim an idle known firmware GET10 with no flags,
done alone, or the accepted done/NO_RESPONSE pair; every other error/state
refuses. Historical data never substitutes for fresh 0x08/0x10 validation. The
existing unused 8237 policy is then re-established before AMDVI resumes/READY.
The peripheral BME inventory is checked again after this platform validation.
Failures after IOMMU stop fail-stop with all backing and gates retained.

Once the eSPI configuration owner is attempted, MEM_PHYSICAL cannot create a
new mapping overlapping its 0xfec20000..0xfec20fff page. The reservation survives
quarantine; current AML grants do not overlap it. Trusted pcid filters the
LPC kernel-owned BDF, and the existing 8237 I/O reservation stays permanent.
The LPC function's own ECAM page stays mappable through MEM_PHYSICAL (unlike
the AMD IOMMU's page and register windows): acpid's AML needs it. DMA_ATTACH
refuses both kernel-owned BDFs.
AML's separate trusted ECAM fields can change LPC decode/LDRQ0, which is why
preflight rechecks after `_PTS`. These checks exclude new bus-master generation
under an exclusive unused-fabric owner. They are not an integrated
posted-transaction drain acknowledgement for arbitrary earlier firmware DMA;
firmware remains trusted across EBS and the S3 handoff, as in Linux.

## Moving the LPC policy out of the kernel (design, 2026-11-09; not implemented)

Why the kernel holds it: 00:14.3 reads BME 1 permanently, and preflight and wake refuse any bus master but the
IOMMU and an exact kernel owner. Someone must show that LPC's DMA paths (8237 via LDRQ0, ROM-copy DMA, the eSPI
target's upstream memory) are excluded at two points where no userspace runs: with APs parked just before
AMD-Vi stops, and at wake before it resumes. The 8237 ports, the eSPI page and the BDF must also be claimed before
init can grant an I/O bitmap or pcid can inventory the function.

Smallest kernel primitive that keeps those guarantees:

- Before init, on the exact identity (config 0x00/0x08/0x2c) only: claim the 8237 ports, the eSPI page and the BDF.
- A fixed snapshot: the reads `pm::fch_policy::observe` makes today, returned raw.
- One eSPI transaction: GET_CONFIGURATION of slave registers 0x08 and 0x10 with today's bounded waits, IRQ 23 and
  SMI 146 isolation and enable-bit restore, returning the status before and after and the responses.
- The park writes (LDRQ0 gates, masks, master-clear) as a fixed list with readback.
- An accepted state that userspace registers once and the kernel then freezes: expected snapshot values under
  masks, accepted slave 0x08/0x10 values, and the historical statuses the transaction may acknowledge (today
  done|NO_RESPONSE, and done|WAIT_TIMEOUT 0x10000012, the 2026-11-06 Deck S3 fix). At preflight and wake the
  kernel compares and fail-stops or refuses on any difference, as now.

Userspace (acpid, which already owns the platform's ACPI policy and starts before any driver) would hold the
identity, decode and eSPI interpretation, the boot handoff decision and the diagnostics.

Stopped after the design: the kernel would keep the mailbox transaction (bounded waits, interrupt isolation,
quarantine), which is the riskiest part of `platform/x86/pm/espi.rs`, plus park, snapshot and a comparator, so roughly
600-700 of the 1.7k lines would move while a registration ABI and a mask comparator whose correctness depends on
userspace's masks are added. Every S3 fail-stop path changes, and the WAIT_TIMEOUT path occurs in about 1 boot of
16, so acceptance needs dozens of Deck S3 boots to compare with the recorded pass rates. The S3 coordinators still use this checked owner in the opt-in Deck images.
Changing that custody needs its own hardware evidence.

