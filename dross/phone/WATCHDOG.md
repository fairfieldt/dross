# SDM845 watchdog qualification

The kernel helper `kernel/src/platform/aarch64/qcom_watchdog.rs` is wired for
bounded inventory and explicit pre-init qualification phases after exact FDT
checks. Production firmware callers require an operation-scoped guard backed by accepted
physical recovery. The helper alone does not establish a working recovery route. A synchronous secure
instruction can stall beyond a software deadline; only a qualified independent
hardware bite can bound that failure.

Primary source hashes are in `driver/qcom-mdt/WATCHDOG-UPSTREAM.json`. OnePlus
R11 commit `1f584f0fefc7a67853f95b00880847a0d4302d1c` confirms RESET/ENABLE/STATUS/
BARK/BITE offsets `04/08/0c/10/14`, enable bit 0, status counter bits 20:1 and the
default conversion constant 32765 Hz. The actual stock FDT admits the page
`0x17980000+0x1000`, pet 9360 ms, bark/bite SPI0/1. Base
`stock-boot/appended-02.dtb` has bark 11000 ms; all 24 retained OEM DTBO entries
override bark to 15000 ms (fragment 56 targeting wdog), and `stock-merged.dtb`
contains 15000 ms. These are separate artifacts, not a live register observation.
Record the tree handed to native boot and capture actual inherited registers.
Hashes/provenance: primary `wifi/watchdog-dtb-provenance.json`. Mainline
Linux 6.12 uses the same KPSS offsets and the disable/reset/program/enable sequence.
Mainline SDM845 sleep_clk is 32764 Hz; those source constants are not measurements.

The proposed qualification profile `Profile::source_millis(15000,18000)` produces
491475/589770 ticks; it is not a claim about inherited settings. The helper
reads at most eight STATUS pairs, never allocates, and never loops waiting for a
counter to stabilize. Any uncertainty after a write keeps the owner uncertain;
there is no Drop write, background pet, GIC configuration, SMC or DLOAD access.
Only the guarded operation owner may pet after confirmed progress. An IRQ or
second CPU that keeps feeding while secure world stalls defeats the guard.

Root's current native read-only inventory physically observed ENABLE 0, STATUS 0,
BARK 0x7ffff and BITE 0xfffff; independently inspected
`results/oneplus-6/port-20261111/ufs-and-watchdog-inventory-1/wdt-inventory-crop.png`. This handoff has no
inherited enabled watchdog guard. Register values do not establish a running
counter, oscillator rate or successful reset route.

Timer-only phase 1 physically passed on the same phone. Independently inspected
`results/oneplus-6/port-20261111/watchdog-timer-3/counter-crop.png` shows ENABLE 1,
initial counter 0, 32762 ticks over 1.000004792 s, computed 32761 Hz and 15783112 polls.
Pet counter 32781 had immediate sample 32782; a later bounded snapshot observed 0,
then the healthy path explicitly disarmed ENABLE 0. Authorized Android ADB
returned; `watchdog-timer-3/return.json` records the host timing. This establishes
counter progress, delayed pet visibility and healthy disarm. It does not independently establish
a hardware bite/recovery route. The qualification permits at most 256
snapshots/2 ms for reset visibility; R11 pet and mainline ping do not promise an
immediate counter decrease after RESET 1.

The controlled phase 2 run also returned automatically to normal Android with
authorized ADB, without manual intervention. The independent review in
`results/oneplus-6/port-20261111/wifi/watchdog-bite-video-review.json` confirms
successful counter/pet checks and the deliberate stall console in the original
5 fps recording. The reviewed success path masks DAIF and spins without further
pets or a software reset. The last pre-pet console is visible at video PTS 14.0 s,
the pet/stall lines at 14.2 s, the retained console at 38.0 s, and blank display
at 38.2 s. Thus the visible stall-to-blank interval is 23.8–24.2 s. This is
practical automatic recovery evidence, not a measurement of the internal reset
instant or proof of an 18 s bite: the panel can retain contents during reset.
`watchdog-bite-1/return.json` records authorized ADB 40.88 s after RAM send.
The platform coordinator accepts this as practical independent recovery for this
exact board, OxygenOS firmware and reviewed source/boot handoff. Exact hardware
bite timing remains unobserved. An EL1 masked stall does not prove that every
secure-world stall will preserve the same watchdog/reset configuration.

Literal R11 initialization with the present qcom,wakeup-enable property uses
ENABLE 3 (EN bit 0 plus UNMASKED_INT_EN bit 1), then RESET 1 after enabling.
The physically tested helper currently uses mainline's ENABLE 1 and reset-before-
enable sequence. No additional counter-clock meaning for bit 1 is inferred.

## Reset and download state

OnePlus watchdog bark triggers an immediate bite; its panic path does not promise
Android recovery. The R11 poweroff driver defaults download_mode to 1 and enables
secure DLOAD during probe. A bite can therefore select crashdump or EDL.
Normal Android restart prepares DLOAD and disables SDI, but that source path alone
does not prove the bootloader's later inherited state.

The matching 11.1.2.2 stock boot image SHA256 is
`b2399e505d3471c259ae7dfef03aa212bce2ccd2b2fc2b8a1bc2f45186ccb7a6`.
Its decompressed Image SHA256 is
`a18398441f4d7360abd7ece7c3051e39f88be0ac0b18576e1ae316b55354cac1`.
Offline recovered kallsyms and disassembly verify the following frames on the
64-bit convention; runtime availability/convention must still be checked:

|Operation|A0|A1|A2|A3|A4–A6|
|---|---|---|---|---|---|
|R11 BOOT/DLOAD availability|42000601|1|02000110|0|0|
|R11 DLOAD disable, if available|c2000110|2|0|0|0|
|R11 fixed IO fallback, if unavailable|c2000502|2|01fd3000|0|0|
|R11 SDI disable|c2000109|2|1|0|0|
|R11 secure IO read|c2000501|1|01fd3000|0|0|

The last address is from the actual stock restart node's
`tcsr-boot-misc-detect` resource, not an inferred IMEM cookie address.
Stock `set_dload_mode` is at VA `ffffff8008b43500`, atomic wrapper at
`ffffff8008546908`, SDI disable inlined at `ffffff8008b44200`, and IO read at
`ffffff80085470b0`, based on recovered Image base `ffffff8008080000`.
The wrapper applies FAST and a probed convention mask; 32-bit fallback uses
`8200xxxx`. Upstream 6.12 DLOAD fallback uses different arguments `[0x10,0]`;
do not reuse that frame on this R11 firmware. Interrupted calls resume with
returned A6; a new request must not clear an unknown in-flight operation.

R11 initializes scm_dload_supported from the signed 32-bit return of
`scm_is_call_available(BOOT,0x10)>0`; no DT property selects it. The standard INFO
availability query and both exact setter branches are verified against original
stock Image words in `wifi/stock-dload-branch-binary.json`. Selection occurs
before a write; a failed BOOT setter must not trigger a fallback attempt.
The current qualifier also aborts on availability transport rejection, a
deliberately stricter first-qualification policy than the vendor caller.

Physical discovery observed initial TCSR 0x10 (R11 FULLDUMP), despite the Android
rebootbootloader handoff. Later timer cohorts obtained availability transport 0/
result 0, selected the exact IO-write fallback, observed transport 0 and TCSR 0,
accepted SDI transport 0/result 0, and observed final TCSR 0. This establishes the
source-selected method on this firmware and its DLOAD readback, not SDI readback
or the earlier boot stage that left FULLDUMP set.

Successful secure IO read of zero can corroborate the source-defined TCSR DLOAD
state after disable. Retain and check transport status separately: stock's
`scm_io_read` returns only ret[0] and discards the status. This is not a documented
SDI getter or proof of hidden firmware state. The actual stock FDT has no
`qcom,msm-imem-download_mode` or emergency-download-mode node; do not invent
cookie offsets from its IMEM base. No qualified DLOAD/SDI getter has been found.
The exact R11 discovery is a compatible lookup followed by `of_iomap(np,0)`;
there is no numeric fallback cookie address. Its static pointer stays NULL when
the node is absent. Normal Android rebootbootloader requests DLOAD0, but clears
the two IMEM words only when that pointer is mapped. Therefore source alone
cannot establish that this phone's inherited cookies were zeroed. A sourced
read needs the actual running Android tree's exact matching node/reg, if ABL
injected it, or verified evidence from that exact kernel probe. Both
`get_dload_mode` and `oem_get_download_mode` return software state, not cookie
readback. Do not confuse the separate dload-type/restart-reason nodes with the
two download-enable cookie words.

## Finite physical qualification for the platform owner

1. Keep the known boot image, software return path, camera recording and USB
   enumeration logger ready. Begin in a verified authorized Android ADB session.
   Record source/image hashes and the exact bootloader handoff used. All device
   operations belong to the platform coordinator.
2. First native run only observes admitted watchdog registers and stock-sourced
   reset state. Use bounded volatile reads and timestamp samples. Preserve any
   inherited enabled watchdog until ownership and recovery policy are explicit.
3. A reviewed qualification permit may arm the fixed 15/18 s profile. Sample
   counter versus architected timer over a bounded interval, pet once after known
   progress, and confirm register readbacks and a positive counter decrease.
   Disarm only after that healthy operation completes. No background feeder.
4. Before relying on a secure call, qualify a deliberate local CPU stall with
   the watchdog armed and IRQ delivery unable to turn bark into a software reset.
   Do not issue PAS or perform DMA during this test. Stop all pets and retain
   independent camera/host time evidence through the hardware bite.
5. Record the programmed deadline separately from observed display and USB
   timings. Practical acceptance requires automatic return to the expected
   Android boot with authorized ADB after the deliberate masked stall. Record
   USB identities and timings, plus read-only Android boot/reset reason data if
   available. Crashdump, EDL, a stalled logo, or a manual intervention fails this
   recovery qualification. Stop further physical SMC work on failure.
6. Only accepted practical recovery under the same firmware/reset handoff permits
   using this watchdog to guard PAS. A secure call that never returns may still
   expose a secure-world configuration difference; preserve uncertain metadata
   and power ownership until actual reset, and do not claim a software bound.

Host verification (no physical hardware):

```
python3 driver/qcom-mdt/tools/check-watchdog.py \
  --fetch --reference target/phone-wifi/watchdog-reference \
  --out target/phone-wifi/watchdog-check
```

This compiles the actual pinned Linux start/ping/stop functions and executes six
semantic tests against the exact kernel helper. It verifies source behavior,
bounded reads, uncertainty ownership and arithmetic, not hardware clock/reset.

Matching raw stock binary verification:

```
python3 driver/qcom-mdt/tools/check-stock-reset.py \
  dross/target/phone-bringup/stock/boot.img
```

The recorded disassembly and original-word checks are in
`results/oneplus-6/port-20261111/wifi/stock-*-disassembly.log` and
`stock-reset-binary.json`. Stock convention probe queries availability of
`0x82000601` with 64-bit A0 `0xc2000601`; generic Linux 6.12 instead queries
`0x02000601`. Keep this firmware distinction explicit during qualification.

## Normal use

Everything above is the probe rule, for finite test images: the hardware watchdog is armed and only the operation in
flight pets, so a boot that stops making progress ends in the bite. An image someone uses is not a probe.
`build_enchilada.py --normal-use` adds `/chosen dross,deadline-guard` instead of the probe request
(`dross,native-probe-watchdog`; the kernel refuses a tree with both), and then:

- There is no guard. The hardware watchdog is read once at boot and must be off, as the bootloader leaves it: the
  OnePlus 6 read ENABLE 0 and STATUS 0 at kernel entry
  (`results/oneplus-6/port-20261111/ufs-and-watchdog-inventory-1/observations.json`), every probe boot on both phones
  has found it off before arming it (`arm_if_requested` refuses an inherited active watchdog), and XBL carries only
  EDK2's software watchdog (`results/oneplus-6t/firmware/abl-findings.md`). It is never armed or written, so nothing
  pets it and nothing in the kernel can reset the phone on a timer. The kernel keeps only the reset route
  (`prepare_reset_admitted`) and the watchdog's page, so no grant can map it.
- Each operation that a probe borrows the guard for gets a plain deadline on the boot clock instead
  (`FiniteGuard::Deadline`): power acquisitions (5 s, taken in qcom_power itself, which installs no provider), the PAS
  authentication, the ADSP start and inventory, the Apps/UFS domain handoff and the key step. (The modem, WLFW and
  WLAN starts are the user-space services' since phone/wifi-wlfw, with no guard in either image.) There is no shared window (operations run side by side), no once-per-boot rule, no
  session, and nothing to pet. USB session steps are a probe's only (NotSupported).
- A failed operation fails alone: an overrun or abandoned borrow fails that operation, and a failed power acquisition
  or retained operation quarantines its own lease and profile (the coordinator's `isolate_failures`), not every lease.
  Only the RSC itself failing, which every profile sends through, still stops all of them. Starting TrustZone-
  authenticated hardware twice is refused by its owner (qcom_secure_firmware, qcom_adsp_prepare, qcom_pas); those
  restart by handing their session and lease over (DRIVER-RESTART.md, section 3).

The way out of a hang is the PMIC's own power-key reset, which Dross never configures or touches: the live PON
registers enable power-alone reset at 10.256 s then 2 s
(`results/oneplus-6/port-20261111/buttons/resin-sources-1.md`). It has not been tried under Dross.

`phone/shell_image.py` builds its images this way; `--probe MS` builds a test image under the probe rule. Host model,
both modes: `cargo test --manifest-path driver/adreno630/Cargo.toml --test watchdog-runtime` (the `deadline-guard` case
runs five minutes of key steps, overlapping and repeated TZ-path borrows, and an overrun and an abandoned borrow that
fail alone, with the hardware words untouched); `user/qcom-platform/tools/check-kernel-power.py` (usb-close, bt-alone)
for leases with no guard. No phone has run normal use yet.
