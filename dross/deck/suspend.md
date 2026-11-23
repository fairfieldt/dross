# LCD Deck platform power

This guide records bounded service behavior and dated suspend experiments. A
retained preparation/abort or an individual device resume is not full-system
display/input recovery. Current physical full-app/touch and S3 acceptance remain
separate gates; see [STATUS.md](../STATUS.md) and the [Deck guide](README.md).

`deck-power` provides the bounded PNP0C09 EC command protocol, i8042 translated
volume keys, and polled fixed power-button status. The initial service reads
EC status and the firmware's XEC3 telemetry region without changing fan,
charger or sleep policy. `results/deck-20261104/boot50/native-log.txt` records
successful native initialization: AC present, battery 5009/5204 mAh at 8750 mV,
CPU 66 C and fan 4578 RPM. Boot83 later recorded both physical volume keys
and the ACPI Power event. The desktop graph sends acpid's power button to powerd
(`acpievents`), which asks the launcher's power dialog (user/powerd/POWER.md);
the volume keys' desktop actions are not connected yet.

`acpi-runtime` vendors uACPI at the revision recorded in its `UPSTREAM.md`.
Its Rust host callbacks preserve IO widths, use an explicit physical-map
policy, and queue GPE/Notify work in preallocated entries. AML while loops
have a one-second limit and the call-depth limit is 64. The EC OpRegion/GPE
handler executes `_Qxx` methods rather than discarding EC queries. A batch
handles at most eight queries before rearming the level event.

`acpid` accepts kernel firmware memory handles `acpi/N` and metadata:

```
acpi-range/N PAGE_BASE MAPPED_LENGTH EXACT_PHYS EXACT_LENGTH WRITABLE
rsdp PHYSICAL_ADDRESS
```

The values may use `0x` hexadecimal notation. `firmware/N` and
`firmware-range/N` are also accepted. FACS must remain the actual shared,
writable firmware RAM; tables may be read-only. Additional physical resource
handles use `region/BASE/LENGTH`; IO-port resource handles use
`ports/BASE/LENGTH`. Every range is granted explicitly. Missing mappings and
denied IO are logged and rejected.

New kernels pack adjacent backing pages with the same permissions into fewer
`acpi/N` memory handles, with separate metadata:

```
acpi-map/N PAGE_BASE MAPPED_LENGTH WRITABLE
acpi-region/T MAPPING_INDEX EXACT_PHYS EXACT_LENGTH
```

The service maps each handle once and exposes only its exact table subranges
to the interpreter. FACS write authority remains separate. A complete plan
must fit the bootstrap handle budget; tables are never silently truncated.
Boot 67 accepted all 34 regions in four handles, the complete 13-blob namespace,
166 devices/one thermal zone, and exact GPU rendering/display reacquisition.
Evidence is `results/deck-20261104/boot67/native-latest-log.txt` and the camera
capture. Legacy `acpi-range/N` remains supported.

The default native `acpid` stage loads the namespace and validates S3/S4/S5
packages. It retains the SCI callback without unmasking the IOAPIC or polling
it. Boot 54 accepted the complete 13-table namespace and actual GNVS `DAS3=1`.
DSDT loading itself reads GNVS `DAS3` before creating `_S3`; the live GNVS
page and indexed PM ports are therefore required even for this stage.

`%stage=initialize` transfers the EC command interface to `acpid`, selects the
IOAPIC firmware model, runs `_REG`/`_STA`/`_INI`, installs the power-button
handlers, then polls SCI and deferred AML work. `deck-power` must receive no EC
or PM1 grant in that configuration; it retains telemetry MMIO and i8042.
Initialize before GPU/USB drivers. Firmware startup has a ten-second callback
budget; the supervisor must also bound its readiness wait (15 seconds).

Boot 59 accepted this complete initialization on the Deck before GPU/USB
startup: 13 AML blobs, 166 devices and one thermal zone, with no denied
resources or AML initialization errors. Firmware readiness arrived at 452425 us
after boot. The EC and PM1 capabilities belonged only to `acpid`; the separate
volume/telemetry service remained active. Evidence is
`results/deck-20261104/boot59/native-log-late.txt` and that directory's
`init.conf`. This establishes firmware initialization, not native S3 resume.

An optional `ready` channel receives exactly 16 bytes: `ACP1`, little-endian
`i32 status`, `u32 loaded`, `u32 initialized`. Full initialization success is
`41435031000000000100000001000000`. A nonzero status means startup failed;
partial AML loads and failed `_REG`/`_STA`/`_INI` never report success. Physical
power events use the optional `events` channel's `DPW1` records. Neither stage
enters sleep.

Power-button delivery covers both fixed PM1 events and control-method
`PNP0C0C` device notifications. Only Notify `0x80` from a discovered power
button is a press; device-wake Notify `0x02` and other devices are ignored.
The captured Deck firmware notifies `PWRB` with `0x02` from `_WAK`; no EC
`_Qxx` route to a power-button `0x80` was found. The interpreter test executes
both kinds of Notify and checks the fixed event's acknowledgement. These
handlers have no sleep action. Physical power/volume presses still need an
operator check.

Before running `_INI` or enabling EC GPE 0x0a, stop the earlier EC transaction
owner. The AML service must run on CPU 0 for deferred GPE execution. Its
single-threaded callback domain can poll SCI initially, with work drained
outside the callback. Polling cannot wake a machine from S3: the eventual
sleep coordinator must establish the actual SCI/wake routes.

The remaining S3 lifecycle is:

1. Stop new client work; quiesce GPU, USB, network and storage while preserving
   their allocations, DMA domains, interrupt ownership and configuration.
2. Disarm the already-running FCH watchdog through its validated owner and
   arrange rollback/rearming if any preparation fails.
3. Preserve ACPI NVS, install a real-mode FACS waking vector, save BSP state,
   and park APs. Retain all required kernel mappings and trampoline RAM.
4. Evaluate the firmware's `_PTS` through uACPI. Set wake sources and perform
   the final interrupt-disabled cache flush and SLP_EN write in the kernel.
5. On the firmware wake vector, restore CPU/control-register/FPU/MSR state,
   interrupt fabric, clocks and APs; run the wake AML phases and restore
   device state before resuming clients. Rearm the recovery watchdog.

The stock SteamOS deep-sleep baseline woke from an RTC alarm after 21.68 s;
`results/deck-20261104/linux-rtc/test.log` records a normal suspend exit. A
first controlled native test must arm its own checked 20-second RTC recovery
alarm last, pause SCI polling, and reject sleep entry if the alarm's earliest
firing deadline has passed. The `deck-power::rtc` helper handles binary/BCD,
12/24-hour time, midnight, UIP, alarm readback, rollback and the owner's
tracked NMI mask. It writes no clock/date registers and rejects an RTC already
using alarm, periodic or update interrupts. Its fake-register tests pass; no
sleep-control channel is exposed yet. FADT
DAY_ALRM is `0x0d` on this Deck, so its upper alarm field must also be saved and
restored.

The native `deck-power` adapter has an explicit one-shot `%rtc-check=1` mode.
It reads the clock, arms and verifies a 30-second alarm, then immediately
cancels it and verifies the original alarm/control fields before reporting
success. It requires a dedicated `rtc` IO-port capability for `0x70/2` and
`%rtc-nmi-mask=0` or `1` from the OS policy; it never guesses the mask from
port 0x70 readback. Run it as a one-shot `native-check` with exclusive RTC
ownership. The kernel's existing RTC read runs during clock initialization
before `init`; it does not run for each Linux-ABI process:

```
ioport rtc 0x70 2
native-check deck-power 0 @rtc=rtc %rtc-check=1 %rtc-nmi-mask=0 %cpu=0
```

Use the actual tracked NMI policy for `rtc-nmi-mask`; `0` above means unmasked.
The one-shot exits without starting volume/telemetry polling. It does not
enable a PM1 wake source or enter sleep. Restore failures get an additional
bounded restoration attempt followed by an independent AIE clear/readback.
`RollbackFailed` means original fields were not confirmed restored;
`AlarmStillArmed` means hardware did not confirm the alarm-disable recovery.
Neither failure reports success.
Boot 61 accepted the one-shot on the Deck: RTC `17:57:42`, target `17:58:12`,
control `0x2`, with original alarm restored and AIE off in 433 us. That boot
also installed the PNP0C0C notification handler before firmware readiness.
Evidence is `results/deck-20261104/boot61/native-log-final.txt`.

A controlled test with paused application clients does not establish a
general session suspend API. A user-facing API additionally needs a scheduler
freezer, complete device/client participation, bounded rollback, and handling
of time elapsed asleep. The GPU's accepted retained engine cycle does not
restore DCN/DMUB/eDP after platform S3 by itself.
Real S3 now enters and wakes natively; see "Native S3" in [PM.md](../kernel/PM.md).
Stock SteamOS leaves the panel dark too if amdgpu is not loaded, so firmware does not
restore it.

Final sleep entry is privileged: the user service cannot execute the required
WBINVD or control CPU interrupt state. uACPI's architecture hook is explicitly
bound to `Host::flush_cpu_cache`; the native user host rejects final sleep
entry, and the privileged QEMU test host performs WBINVD. Its user polling
domain only controls delivery of its own callbacks.

`kernel/src/platform/x86/pm/mod.rs` now retains CPU state and wakes through a private low-memory
page table without allocating replacement PerCpu/scheduler state. Park IPIs
defer kernel frames to explicit idle safe points; the BSP retries with a
deadline and rollback waits for in-flight captures. CPU snapshots include
GDT/TSS/IDT, selectors, GS/FS/syscall MSRs, XSAVE/XCR0, PAT and MTRRs. The
firmware wake image returns to a single-return assembly checkpoint. APs remain
stopped until the device coordinator releases them. No production sleep
syscall is exposed yet.

Both the Intel four-CPU and AMD eight-CPU QEMU checks pass actual firmware S3:
QMP reports the suspended machine, `system_wakeup` follows the shared FACS
real-mode vector, and the checkpoint verifies FS/GS, x87, MXCSR and YMM state.
QEMU does not model AMD's fixed-MTRR RdMem and WrMem bits, so these checks did not
find the AP startup defect described in PM.md.
The default audit separately checks mock restoration and cold AP startup.
Evidence is `results/deck-20261104/cpu-pm-foundation/`. These are CPU/firmware
checks before DMA and userspace, not Deck device-resume tests.

The retained-IOMMU QEMU audit exposed a reciprocal wait after AP release:
an AP needed the BSP's TLB-shootdown acknowledgement while the BSP waited for
that AP's test IPI. Both APIC requests were pending; all PM states were already
running. SMP/PM waits now service the existing lock-free TLB request without
enabling other interrupts. A deliberate AP-to-BSP shootdown reproduces the
failure before the fix; both CPU families now pass it, parked-AP shootdowns,
mock/cold AP restore and actual firmware S3. The eight-CPU AMD-Vi test also
passes retained DTE/domain/mapping checks, post-resume DMA, 102 native
selftests, EDU MSI/DMA/revocation and USB input, exiting 33. Evidence is
`results/deck-20261104/cpu-pm-shootdown/`. This wait correction has no separate
native Deck acceptance yet.

Those checks exposed AP cache-disable and missing write-protect/numeric-error
bits after INIT. The separate correction copies the BSP's PAT/MTRR policy,
checks readback, and restores CR0 consistently before enabling caching. Its
source freeze is `f4b3865ba739c61f433c505a9cb2ae867c180d7cdcf4c94ba7a9cfcd1f163e3f`;
the four QEMU cases pass with this correction. Native DMA/GPU/network and
sustained-load acceptance remains a separate check before accepting it.
Boot 60 confirmed all eight native cores at CR0 `0x80010033` with matching
memory-type fingerprints, plus retained USB/GPU cycles and Wi-Fi reception.
Its post-cycle GPU clock and one transient graphics-check failure remain
under investigation, so this is not a blanket acceptance of that boot.
Evidence is `results/deck-20261104/boot60/native-early-log.txt`.

CPU-side checks:

```
cd dross
cargo test -p acpi-runtime -p deck-power --lib --target-dir ../target/deck-pm
cargo build -p acpid -p deck-power --features native --release \
  --target x86_64-unknown-none --target-dir ../target/deck-pm
cd ..
python3 dross/deck/test-cpu-pm.py --cpu intel --smp 4
python3 dross/deck/test-cpu-pm.py --cpu amd --smp 8
python3 dross/deck/test-cpu-pm.py --cpu intel --smp 4 --s3
python3 dross/deck/test-cpu-pm.py --cpu amd --smp 8 --s3
```

The interpreter test uses synthetic physical tables and fake registers but
executes actual AML through the same C/Rust ABI. The captured Deck's 13 AML
blobs also load in the upstream ASan/UBSan host runner, producing 125 devices
and one thermal zone; this is parser evidence, not a hardware resume test.
