# Private no-final-sleep-write diagnostic

The isolated `pm-no-sleep-write` kernel feature replaces only the final
callback selected by the real SYSTEM_SUSPEND59 implementation. The normal
callback and its PM1 stores are excluded by cfg in this diagnostic. No public
ABI, runtime flag, loader, NVRAM, BootNext or RAM recorder is added.

The callback validates the same recovery deadline, performs WBINVD, marks a
fresh stack-local AtomicBool and returns0. It takes no lock and performs no
allocation, logging, firmware, storage or sleep-port operation. The ordinary
ENTER path still parks APs, repeats preflight, snapshots HPET, prepares the
vector, consumes the recovery token, stops retained AMDVI and checkpoints
the BSP. Standalone PREFLIGHT remains validation only.

Callback0 takes the existing checked no-sleep restoration path. Peripheral
BME stays off while kernel PCI, IRQ fabric, FCH Owned proof, HPET, AMDVI and
AP checkpoints are restored. Only after CPU-running acknowledgements and
IPI proof does the diagnostic log the flush receipt and read-only snapshots.
False receipt returns TimedOut; any unexpected resumed=true returns an
error. The receipt alone never grants restoration authority. Successful
diagnostic ENTER returns exactly KERNEL_READY=1 and no RESUMED bit.

The existing typed coordinator then restores PCI decoding with BME off,
performs checked ACPI Abort, thaws PCI and resumes drivers/windows. Errors
retain capabilities. A private image requires the distinct
`system-pmcheck no-sleep-restored\n` acknowledgement; a normal sleep-success
or preflight marker cannot accept it. The existing five-second completed
NoSleep observation remains in the frozen coordinator.

FCH snapshots use the exact existing owner and nonblocking try_lock. Named
hex values report PM74.AcpiCfg, PMBE.ResetCtl1, PM08.PciControl,
SMI.B0.SmiControl4, and watchdog control/count. They neither acknowledge
status nor write any routing/controller/watchdog state. The before snapshot
is held on the BSP stack, and both observations are logged after restoration.

`deck/test-no-sleep-write.py` exercises the actual selector with AMD eight
CPUs and retained AMDVI/EDU state. It requires zero QMP SUSPEND/wake events,
READY1, retained TLS/x87/MXCSR/vector state and fresh MSI notifications on
the same AP vector before and after each successful boundary. A test-only
callback forces expiry after initial/repeated validation: full kernel cleanup
must return TimedOut, then the fixture retains PCI/firmware state and exits
without treating the error as driver-restore authority. Default S3 regression
uses the unchanged real callback and still requires an actual QMP wake.

Native110 accepted this diagnostic on the LCD Deck. Frozen source and proof
are `results/deck-20261104/pm-no-sleep-write-1`; the exact image, init diff and
unchanged-module assertions are `results/deck-20261104/pm-no-sleep-write-110-1`.
The native evidence is `results/deck-20261104/boot110/native-full-proof-log.txt`
and `boot110/acceptance.json`. At guest52.584767s the receipt was true after
retained AMDVI restore and seven-AP IPI proof. ENTER returned NoSleep/flags1
at52.586338s; PCI restore, ACPI Abort, PCI thaw, GPU/USB/touch resume and the
exact distinct acknowledgement completed. The same local Vulkan client
produced exact pixels before/after at90.028833s, a fresh window check exited0
at106.565060s, and an external1MiB wired round trip was exact.

Both read-only snapshots were identical: AcpiCfg=0x19060117,
ResetCtl1=0x52, PciControl=0x021c0514, SmiControl4=0x01400004,
watchdogControl=0x11 and watchdogCount=0x77. The pinned AMD55772-A1 Rev3.08
register definitions describe SlpTypeControl=0, ForceSlpStateRetry=1 and
SlpTyp-to-SMI routing. This may be a deliberate firmware-mediated sleep
path; snapshots without the final transaction cannot establish its behavior,
identify the earlier hangs' cause or justify changing a gate. The watchdog
snapshots retain run=1, disable=0, reset action and fired=0; reserved bit4 is
not interpreted. The reference's CPU model differs from Van Gogh, although
its documented LPC ID/revision match; no new hardware policy follows from
this interpretation.

This diagnostic establishes the checked graph without final sleep stores.
It does not establish firmware S3 entry, RTC wake, the wake trampoline,
firmware-reset PCI state, FCH FirmwareWake handling or eDP resume. No physical
postgraph input test was performed. Standalone PREFLIGHT still grants no
restoration authority. The private fixture is retained for this demonstrated
native diagnostic use; ordinary builds retain the real sleep callback.
