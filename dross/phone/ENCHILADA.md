# OnePlus 6 native boot

The OnePlus 6 A6003 (`enchilada`, serial `3563e30d`) ran the native Dross
kernel and init on 2026-11-11. The C922 captured the console and successful
shutdown; authorized ADB returned automatically after 65.93 seconds.
This verifies kernel/userspace startup and framebuffer output. Later native
tests passed privileged DMA cache synchronization and Adreno firmware parsing.
Read-only tests validated the command database, UFS controller state, and the
APPS/modem shared-memory partition. The guarded UFS power test then received
22 RPMh acknowledgements and stopped both request lists, confirmed by an
independent read-only snapshot (`ufs-lease-1/`). The fixed watchdog's counter,
pet observation, and automatic recovery from an intentional stall were also
tested (`watchdog-timer-3/`, `watchdog-bite-1/`). The GPU power lease passed
after correcting the CX/clock startup order: four RPMh acknowledgements,
running access clocks, the 200 MHz root configuration, and asserted CM3 reset
(`gpu-lease-3/`). GMU firmware 1.7 completed all five HFI startup messages,
followed by proven slumber/reset (`gmu-hfi-5/`). Both GMU stream 5 and GPU
stream 0 received scoped 4 KiB translated mappings. An earlier CP test
stopped before command execution at the added generic PAS support query (`gpu-cp-2/`).
The fixed ZAP path now follows the vendor Init/MemSetup/Auth sequence directly.
With that correction, the GPU CP wrote four owned words and completed a fresh
cache-flush fence with matching NC CPU readback (`gpu-cp-3/`); GMU slumber/reset
and checker exit0 passed too. Native Mesa 26.1.6 Turnip/IR3 then rendered a
16×16 procedural vertex/fragment image. All 256 RGBA pixels matched after a
fresh device-written fence and poisoned NC readback (`gpu-raster-2/`). All
buffer retirements, CP halt, GMU slumber/reset and checker exit0 passed.
The same native driver rendered a 1080×2280 frame: all 2,462,400 BGRA
pixels matched poisoned readback, then a display-capability CPU copy presented
the image on the panel (`gpu-panel-present-1/`). This uses GPU rendering with
CPU presentation, not direct scanout. The finite native path has a qualified
32 MiB NC pool and a separate fixed 24 MiB renderer aperture.
The first public WGPU test admitted the real Turnip adapter but refused a
submission-index wait; resources stayed held until automatic recovery
(`gpu-wgpu-2/`). The native semaphore type lacked Mesa's required pending-wait
contract. After correcting it for the synchronous owner, actual WGPU rendered
its WGSL texture/depth scene and matched BGRA reference samples; all twelve BOs
retired and CP/GMU stopped cleanly (`gpu-wgpu-3/`). The actual Mesa validator,
negative control and CPU queue tests accompany that physical result.
The actual OSCR codec/Server and GPU compositor then passed a finite one-process
fixture with four window states (`gpu-compositor-1/`). Each state compared all
2,462,400 RGB pixels against the CPU reference with at most one UNORM rounding
step; alpha was not compared. The final frame appeared on the panel, and buffer
retirement plus CP/GMU shutdown passed. Separate compositor/client processes and
physical touchscreen input remained separate tests. The actual native windowd
then ran in a separate process with two shared OSCR window channels, synthetic
seat events and FrameDone credits (`gpu-windowipc-1/`). Eight actual completed
GPU presentations, visible updates to both windows, clean CP/GMU shutdown and
child/parent exit0 passed. This establishes the process/IPC compositor path;
physical touchscreen input and a persistent phone session remain unverified.

MSS power negotiation completed the QMP handshake and one ARC batch for
mx/cx/mss/xo (`mss-power-1/`). The first full firmware test returned
`AccessDenied` before backend progress (`mss-start-1/`). After fixing the
ACPI/FDT reservation mismatch, the full firmware test completed secure
ownership transfers, MBA/PBL startup, image authentication4, fresh-ready and
MBA reclaim, then exited 0 (`mss-start-2/`). Native GLINK/IPCRTR established a
peer HELLO and received modem QRTR service advertisements, but no WLFW
service (`wlfw-discovery-1/`). A source-qualified missing prerequisite is the
host firmware-file service for the modem WLAN protection domain. See
`../../driver/wcn3990/WLAN-PREREQUISITES.md`. Wi-Fi association and packet
traffic remain unverified. Failure diagnostics on the second cohort confirmed
an actual poll deadline, four service advertisements and no WLFW candidate
(`wlfw-discovery-2/`); increasing the wait is not the proposed next step.
The bounded read-only firmware service was then integrated with an exact
immutable OEM wlanmdsp input. Its first physical cohort successfully published
the service advertisement but saw no firmware request or WLFW before the fixed
deadline (`wlfw-tftp-1/`). This does not prove QRTR service selection or firmware
transfer. Remaining startup prerequisites and router behavior need source review.
The fixed domain locator subsequently received and answered one real QMI query,
but TFTP requests and WLFW remained absent (`wlfw-locator-1/`). That cohort did
not capture the requested service, so it does not prove the WLAN loader gate
was satisfied. The bounded hex-name diagnostic identified the query as
`tms/pddump_disabled` (`wlfw-locator-prefix-1/`). The exact OEM JSNs contain no
mapping for this name, so the source-matching empty reply stays unchanged. No
firmware request or WLFW45 arrived; the next unmet startup dependency remains
under investigation. Authorized ADB returned after 40.59 seconds.
A bounded service14 provider then published the source-exact unavailable OPEN
reply. The real modem requested `/boot/modem_fs1`, transaction1 from node0/port9,
and the reply was published (`wlfw-rmtfs-negative-1/`). No firmware request or
WLFW45 appeared. The cohort stopped at the existing live-custody check with
`Busy`, before its discovery deadline; authorized ADB returned after 40.73 seconds.
This proves remote storage-service use, not that it is the WLAN blocker. A real
provider still needs fixed backing and shared-buffer custody qualification;
no NV data was read or written. Android sysfs separately identifies its `sdf`
controller target as SCSI LUN5; native LUN5 GPT/capacity remain unqualified.


Complete stable read-only namespace pages identify the inherited
UFS route and unused bank3 while preserving the display's VMID3 state
(`ufs-scsi-5/`). The fixed handoff completed initial VMID0 TLBIALL/SYNC;
context installation initially refused `AccessDenied` (`ufs-scsi-6/`). Exact
SCTLR diagnostics and the source-qualified Apps ASIDPNE setting enabled the
private translated UFS context. LUN0 INQUIRY and READ CAPACITY then passed
(`ufs-scsi-8/`). Bounded READ10 validated both GPT headers and entry arrays,
their CRCs and matching partition ranges (`ufs-gpt-1/`). The disk has
30,437,376 blocks of 4096 bytes and 17 partitions. Its usable LBAs are fully
allocated; reserved GPT margins are not scratch space. The bounded read-only
system-partition service passed its block protocol, ext4 metadata inventory,
WRITE refusal and healthy list stop (`ufs-ro-1/`). Three separate processes
then ran the native UFS service, existing fsd ext4 server, and file client:
`system/build.prop` returned 4096 bytes with CRC `d4ed9429` and checker exit0
(`ufs-files-1/`). Storage writes and long-lived service operation remain
unverified.

The first touch-controller test retained the shared clock/power owner, received
four RPMh acknowledgements and read its seven fixed registers
(`touch-controller-1/`). The controller is idle, FIFO I2C firmware3 is loaded,
and DMA/GSI are inactive. The actual handed FDT contains an enabled child even
though the pre-ABL input tree does not. DFS is active, so the static clock
configuration does not prove the source frequency. No peripheral transactions,
analog votes, GPIO/RCG/DFS/reset writes or user MMIO grants occurred.
Touch reports, audio, Wi-Fi traffic, a persistent interactive desktop and suspend remain
unverified on the phone. Audio has source-qualified protocol/pin/rail plans;
its read-only metadata qualification is recorded below. No DSP execution or
playback has been tested.

Read-only follow-up verified the actual enabled Synaptics metadata and both
bank0/current-selected DFS snapshots as 19.2 MHz (`touch-telemetry-2/`).
The GPIO49/50/99 readings are valid. The GPIO88/125 addresses were taken from
the non-v2 pinctrl driver and do not describe those pins on this phone; their
previous readings establish nothing about sensor power or attention state.
The actual FDT selects `qcom,sdm845-pinctrl-v2`. In the exact matching R11
source, GPIO88 and 125 are EAST at 0x03558000 and 0x0357d000, respectively.

The first cold probe used the wrong GPIO88 tile and stopped at its VIO latch
readback (`touch-cold-1/`). A deferred SError followed on return from `PLATFORM_POWER_ACQUIRE` (then syscall 120);
no PDT or sensor identity was read. Authorized Android ADB returned after 22.45 seconds.
The source mismatch was found before a retry. Corrected source/oracles and a
read-only inventory of all five v2 pin pages passed (`touch-v2-telemetry-1/`):
GPIO49/50/88/99 CTL1, GPIO125 CTL0, all IO0 and INTR_CFG2. The interrupt/direct
routing enable bits are clear. Authorized ADB returned after 40.86 seconds.

The corrected cold boot then passed (`touch-cold-2/`). Ten actual RPMh
acknowledgements, the fixed GPIO/reset sequence and kernel-private PIO reads
produced Synaptics product `S3706B`, F01 status81 and page0 F34/F01/F12 descriptors.
The healthy profile5 lease, checker exit0 and automatic authorized ADB return
after 40.06 seconds passed. The AVDD request is the actual DT value of 3,008,000 µV.
This establishes sensor identity and transport; F12 contact decoding, a touch
input service and physical touch-to-compositor delivery remain unverified.
The same immutable kernel then passed a combined sensor/GPU boot
(`touch-gpu-coexist-1/`): cold5 completed first and retained its sensor owner;
the unchanged separate windowd/client fixture completed eight GPU presentations
and clean CP/GMU shutdown. Both native checks passed and authorized ADB returned
after 40.40 seconds. The two windows updated visibly; input remained synthetic.
The same-process cold5 owner then passed fixed syscall125 read-only discovery
using its retained initialized controller state (`touch-f12-discovery-1/`).
The live sensor reports inclusive maxima1079/2279, ten 8-byte object slots,
Ctrl8 offset0/size15, Ctrl20 offset6/size3, Data1 offset0/size80 and Data15
offset3/size2. Ctrl20 is010100. All checks passed and authorized ADB returned
after 41.46 seconds. No F01/F12 configuration or contact polling occurred.

The first reporting candidate reached the F01 control readback and refused
before the interrupt mask or seed frame (`touch-reporting-1/`). The write was
0x84 and the readback 0x04. Synaptics specification PN511-000136-01 Rev.E
section 3.2.1 specifies that this bit always reads zero. The corrected candidate
checks the exact documented readback and retains the mandatory status-clear
proof before enabling reports. The retained failed owner was not retried, and
authorized ADB returned after 40.03 seconds. The corrected fresh boot passed
configuration, an empty seed and 32 NoFrame polls (`touch-reporting-2/`), with
ADB returning after 40.45 seconds. The first human-directed eight-second test
remained healthy but observed no contacts (`touch-contact-1/`, checker2). The
user could not read its small readiness text; timing versus sensor behavior is
unresolved. Live contacts and GUI input remain unverified.

A separate fixed LUN5 metadata wrapper passed twice (`ufs-nv-lun5-1/`,
`ufs-nv-lun5-2/`) without reading NV payload or writing media. Both GPT copies
agree on 8192 4096-byte blocks, 32 entries and entry CRC 8f7d11bd. The five
partitions are ALIGN_TO_128K_2 at 6..31, modemst1 at 32..543, modemst2 at 544..1055,
fsg at 1056..1567 and fsc at 1568..1599. The second capture prints raw GUIDs
with individual CRC32s; all eleven GUID checksums were independently verified.
Unprinted name tails and unused entry bytes were not reconstructed. The ordinary
LUN0 filesystem service is unchanged. Both tests stopped their command lists
and returned authorized ADB after 40.80/41.11 seconds.

The isolated `driver/qcom-rmtfs` foundation passes twelve CPU tests, an AArch64
check and fourteen request/reply plus RAM-effect comparisons against the pinned
C handlers. The separate consuming UFSD snapshot then passed on hardware
(`ufs-nv-snapshot-1/`): 1568 fixed READ10 blocks, 242.909 ms for metadata/reads
and 256.795 ms including safe stop and volatile zero. No NV data or digest was
exported and no media was written. This one Vec-staging run does not qualify
future kernel Memory staging, sealing or private-copy costs. The isolated
RMTFS crate itself still has no provider, NV reader, kernel registration or
secure-memory assignment. Functional modem backing and Wi-Fi service 45 remain
unverified.

Fixed syscall124 qualified a separate read-only Normal-NC ADSP metadata view.
An initial strict isolation check incorrectly rejected the disjoint reserved
footer record (`adsp-inventory-1/`, `adsp-inventory-2/`). After bounding only
unselected extents by the full SMEM range, while preserving selected-partition
and overlap checks, the inventory passed (`adsp-inventory-3/`). Host0/2 is
1af000+30000 within SMEM, with 32-byte cachelines, empty low/high frontiers20/30000,
zero item headers and all five requested transport items absent. The copied
report refused writable mapping; checker exit0, normal shutdown and authorized
ADB return after 41.10 seconds passed. This is no DSP stop, power, fresh epoch or
readiness proof. The actual R11 regulator mapping also establishes that the DT
CX consumer level385 maps raw ARC level384/selector7; the pure plan now checks
that conversion without clamping. Fixed profile 6 power then passed
(`adsp-power-1/`): an actual ADSP-specific AOP generation 1 acknowledgment, two
RPMh batches for CX/XO and six BCM votes, and reverified retained power lease.
The checker and normal shutdown exited 0; ADB returned after 40.24 seconds.
The following coexistence boot (`adsp-power-coexist-1/`) passed MSS generation 1
then ADSP generation 2 on that same mailbox, with both retained receipts reverified,
three total RPMh batches, clean shutdown and ADB return after 41.26 seconds.
PAS1, DSP firmware startup and playback remain unverified.

Evidence is in `results/oneplus-6/boot-20261111/` in the primary checkout.
Port tests are recorded in `results/oneplus-6/port-20261111/`.

The branch starts from Apple M2 bring-up commit `bfafc6d4`. The tested phone
has an unlocked bootloader and OxygenOS 11.1.2.2 firmware. This is a OnePlus 6,
despite the original 6T task name. Do not substitute 6T firmware or geometry.

## Build

Run from `dross/`. Host dependencies: Rust targets `aarch64-unknown-none` and
`aarch64-unknown-none-softfloat`, Python 3, Android platform tools, and `dtc`
for compiling/checking the input trees.

Inputs used for the physical boot:

- Stock SDM845 v2.1 DTB, the third tree appended after the gzip kernel in the
  matching stock `boot.img`:
  SHA256 `2c01abd059d0a53d87f2438345a554c6b3cb7daf1a4d471a92274f5bea48805b`.
- Mainline Linux v6.12 `sdm845-oneplus-enchilada.dtb`, compiled unchanged from
  tag `v6.12` (`adc218676eef25575469234709c2d87185ca223a`). The source archive
  URL and verified hash are recorded in `linux-source.log`.
- Installed stock DTBO entry 5 matches project 17819 / hardware 22. Preserve
  the stock DTBO partition. Offline `fdtoverlay` accepted this overlay against
  the adapted tree; reservation and match-ID checks are recorded in
  `full-kernel-dtb-checks.json`.

The verified stock boot image SHA256 is
`b2399e505d3471c259ae7dfef03aa212bce2ccd2b2fc2b8a1bc2f45186ccb7a6`.
Its OTA verification and extraction checks are recorded in
`firmware-download.log`, `firmware-verify.log`, and `firmware-extract.log`.
Generated firmware copies and build output are disposable; do not commit them.

```sh
python3 phone/build_enchilada.py \
  --stock-dtb /path/to/stock-sdm845-v2.1.dtb \
  --mainline-dtb /path/to/sdm845-oneplus-enchilada.dtb \
  --out target/enchilada
```

The builder compiles init and the kernel, adapts the stock tree, makes a fresh
entropy bundle, and checks the Android boot image with `abl_sim`. It does not
contact the phone. Re-run it before every physical boot to refresh entropy.
For driver probes, add `--config /path/to/init.conf`, repeat
`--module NAME=/path/to/prepared-module` for each input, and use
`--probe-watchdog` to arm the qualified fixed finite-boot guard. Modules are
packed unchanged; prepare native executables with `rv64/module.py` and preserve
signed firmware bytes. Keep probe work within the watchdog's fixed deadline.
The tree retains stock IDs and phandles, adds mainline reservations, and maps
the verified 1080×2280 scanout at `0x9d400000`, stride 4320, without a cached
direct-map alias.

## RAM boot

Record the phone's display before rebooting. Confirm authorized ADB and use
the explicit serial. On this handset, a built-in Pinkerton USB port restored
ADB after a dock port stopped detecting the phone.

```sh
adb -s 3563e30d get-state
adb -s 3563e30d reboot bootloader
fastboot devices
python3 phone/run.py -s 3563e30d boot target/enchilada/dross-enchilada.img
```

Wait for the serial to appear in `fastboot devices` before the final command.
This loads RAM without flashing a partition. Init sleeps 15 seconds and
requests reboot; the kernel holds the console result for 30 seconds before
PSCI SMC reset. Android should then return. A fastboot `OKAY` alone does not
verify execution: inspect the recording and require a USB disconnect followed
by authorized ADB returning.

Android's lock screen is the expected state between finite tests. These images
do not install a persistent Dross system. Keep Android available as the verified
software-control and recovery path while drivers are brought up.

`phone/record_boot.py` records the C922, sends one checked RAM image, and records
the USB disconnect and authorized ADB return. Its evidence and temporary frame
directories must be new. The image needs fresh bundle entropy and the tested
reset path before this command:

```sh
python3 phone/record_boot.py --serial 3563e30d \
  --image target/enchilada/dross-enchilada.img \
  --out /path/to/primary/results/oneplus-6/port-20261111/RUN \
  --frames target/enchilada/RUN-frames
```

The C922 is locked at manual focus 40 with autofocus disabled. Preserve that
setting across captures. Raw recordings and selected console frames belong in
the primary results directory; temporary extracted frames stay under `target/`.

The phone's `boot_b` currently contains the earlier stock-kernel timed Linux
probe, while normal Android boot still works. The unsuccessful USB inventory
exporter was removed from the final source tree. Its tested reboot timer and
failed export attempts remain in Git history and the evidence logs. No
bootloader firmware or DTBO was changed by the native Dross boot.
