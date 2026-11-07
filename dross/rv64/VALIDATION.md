# RV64 boundary extraction validation

Validated locally on macOS, 2026-11-05. Baseline: `6a91eab`, including the
networking merge already present in this worktree. Worktree:
`/Users/fairfieldt/dev/dross-rv64`; branch: `port/rv64-unmatched-bringup`.
Exact final source revision, tool versions and raw logs are recorded outside
Git in `results/rv64/bringup-20261105/`.

## RV64

```sh
cd dross
./rv64/build.sh
python3 rv64/run.py --no-build --machine virt --cpus 1 --log target/rv64-virt-1.log
python3 rv64/run.py --no-build --machine virt --cpus 4 --log target/rv64-virt-4.log
python3 rv64/run.py --no-build --machine sifive_u --cpus 1 --log target/rv64-sifive_u-1.log
python3 rv64/run.py --no-build --machine sifive_u --cpus 4 --log target/rv64-sifive_u-4.log
```

All four runs passed using the flat boot `Image` and the `sifive-u54` CPU
model. The SiFive runs used two/five total harts, including the excluded monitor
hart. The acceptance runner requires the audit and userspace markers listed in
README.md, two serial IRQ deliveries, and successful termination/halt.

Allocation failure injection covers a Sv39 mapping crossing a lowest-level
page-table boundary: failure before allocating the middle table, before the
first leaf table, and after installing a page but before allocating the next
leaf table. Each failure rolls back, retries, unmaps and restores both account
charges and physical free bytes. Existing launch audits cover all four partial
process and thread preparation failures.

The userspace suite runs 16 process/IPC iterations, checks zero remaining
child account charges, and compares global free physical bytes after warmup.
It also checks over-budget launch rollback, a terminating user load fault,
FP/FCSR/TP preservation across yields, and a wired IRQ outside its capability
range being rejected.

## x86 regression

```sh
cd dross
cargo check -p dross --target x86_64-unknown-none --features unix,audit-test
cargo test -p bootinfo -p dross-abi -p pmm
cargo build --release -p dross --target x86_64-unknown-none
```

The kernel check passed. All seven host unit tests passed. The release kernel
built successfully.

The full native QEMU harness passed with two CPUs: **116 selftests, 0 failed**,
Intel IOMMU denial of the deliberate invalid DMA accesses, USB keyboard/mouse
input, and `init: all checks passed` / `qemu: boot ok`.

That run used the debug userspace modules produced by `build.sh` and the release
kernel copied into its private `target/esp/dross.elf`. The private image's
`modules/init.conf` was empty, so external Linux driver probes were excluded.
The command was:

```sh
PREBUILT=1 SMP=2 TIMEOUT=240 ./run-qemu.sh
```

The initial all-debug harness run exceeded its 120-second limit during the
selftest workload. Its partial console log is no longer available; the successful release
console is archived. It is not counted as a pass or used to claim a performance improvement.
The x86 boot regression preceded the final import cleanup; the final x86 check
and release rebuild also passed. No Linux runtime compatibility expansion was
attempted.

## Physical Unmatched: PASS

Tested source: `7132b9eb9355dc155f82fb8ece34c559a0f073bf`.
Image SHA-256:
`f59d45066c73323d6566532866117b69c5f5fd98019efe52da257f7f219e7a6f`.
Raw logs, the serial responder, stock boot files, source manifest and failed
attempts are in `results/rv64/unmatched-20261105/` outside Git.

- HiFive Unmatched A00, PCB revision 3, 16 GiB DDR4.
- Stock SPL/U-Boot 2021.01, built 2021-04-07, retained on the microSD card.
- Fixed Dross image and the original board DTB loaded from a FAT16 USB stick
  through its new `/extlinux/extlinux.conf` entry.
- Four application harts; boot hart 1; Sv39; FDT timebase 1,000,000 Hz.
- Kernel audits and all native userspace checks passed, including the two
  UART RX notifications, owner ACK, second delivery and teardown.
- Final markers: `rv-smoke: PASS`, exit request code 0, and
  `rv64: shutdown unavailable; halted (success)`.

The exact host serial command, run from the repository root in a terminal, was:

```sh
python3 -u results/rv64/unmatched-20261105/serial-bridge.py
```

The archived responder configures `/dev/cu.usbserial-201201` at 115200 8N1,
logs raw bytes and injects one `Z` after `UART RX ready`, then a second after
the first `UART RX received`. The host ran `shortcuts run computer3poweron`;
the operator pressed the physical power button. No new firmware was flashed.
The microSD and USB payload files were copied, synced, read back with SHA-256
verification, and safely ejected before reinsertion.

### Failures that led to the hardware fix

The initial ROM capture at 57600 reported `Error 0x0000000000000005`, an SD
CMD0 initialization failure. The card was readable on Pinkerton; its stock
firmware was retained. After adding the payload and reinserting the card,
SPL/U-Boot booted successfully.

The first Dross boot passed the core checks but timed out waiting for UART test
input. With automatic input, the next run received the first byte but timed out
on the second. This exposed a PLIC completion bug hidden by the emulators:
completion of a disabled source is ignored on the real controller.

The fix retains the claim while the source is masked, then enables the source
before completing it on userspace ACK. Closing an in-flight interrupt binding
also completes the gateway before disabling it. After this change all four
QEMU configurations passed again, and the physical board passed both UART
receives and the complete suite. See the
[PLIC completion specification](https://docs.riscv.org/reference/plic/plic-completion.html).

### Firmware PCI inventory

After the native acceptance run, stock U-Boot's `pci enum` initialized the
PCIe link and switch. `pci 0` through `pci 7`, then `pci header 7.0.0`, found:

- AMD display function `07:00.0`, vendor/device `1002:68f9`, subsystem
  `1545:5450`, revision 0. Linux's
  [Radeon PCI table](https://github.com/torvalds/linux/blob/master/include/drm/drm_pciids.h)
  identifies this device as Cedar. The retail model is not independently
  confirmed; Cedar appeared in the HD 5450 and several rebranded products.
- HDMI audio function `07:00.1`, `1002:aa68`.
- Display BAR0 at `0x2000000000`, size 256 MiB; register BAR2 at `0x70300000`.
- ASMedia `1b21:2824` PCIe bridges and `1b21:1142` USB controller.

The raw transcript is `results/rv64/unmatched-20261105/gpu-identify.log`.
This is firmware enumeration, not Dross PCIe or GPU operation. Cedar is not
supported by the existing Tahiti/Van Gogh initialization paths in `gpud`.
Native display bring-up needs FU740 PCIe resources and device mappings plus
Cedar display initialization; acceleration also needs a DMA/interrupt path
and Cedar engine support. The present RV64 DMA-domain API returns NotFound.

### Native PCIe/Cedar probe

The first native graphics payload passed on this board, after U-Boot's
`pci enum`, using an in-RAM XMODEM upload rather than a new disk image.
Payload SHA-256:
`9752dc8459ece7c1874a4899e56f6c5ecf4e17655c7889fa68e429686d88b460`.
Size: 1,979,072 bytes. U-Boot's CRC32 over the full loaded image was
`adba0151`, matching the host before `booti`.

Dross independently enumerated the root port, ASMedia bridges, USB controller,
and both Radeon functions through the userspace DesignWare config backend.
The root link reported Gen1 x8. The register BAR was `0x70300000`; the VRAM
aperture was `0x2000000000`. Register reads found `CONFIG_MEMSIZE=0` and
`MC_VM_FB_LOCATION=0`: the card has not been initialized for a usable
framebuffer. The read-only probe does not establish VRAM operation or display
output. The probe closed its mappings and requested a successful system halt.

Raw transcript, source patch, and hardware manifest are in
`results/rv64/cedar-20261105/`. The hardware image predates formatting and an
additional host-only preservation test; no functional source change followed
its build. Both four-hart QEMU native suites passed with the new bootstrap
message, as did the x86 kernel check with `unix,audit-test`, 50 pcid library
tests, and 17 gpud-platform library tests. Commands:

```sh
cd dross
./rv64/build.sh rv-gpu
cargo test -p pcid --lib
cargo check -p dross --target x86_64-unknown-none --features unix,audit-test
./rv64/build.sh
python3 rv64/run.py --no-build --machine virt --cpus 4 --log target/cedar-virt.log
python3 rv64/run.py --no-build --machine sifive_u --cpus 4 --log target/cedar-sifive.log
cd ../driver
cargo test -p gpud-platform --lib
```

See [GRAPHICS.md](GRAPHICS.md) for the native probe and remaining display work.

### Native ROM capture, USB registers and JTAG reset

The expanded native graphics payload passed on physical hardware, boot hart 4,
with four application harts. Image SHA-256:
`3e14ea3ae0e6ac1c1555419c92369b8c37470e1a0d33e3ca4ec6f55217d2c58a`;
2,286,272 bytes, U-Boot CRC32 `f5dbbd42`.

- The card's own 65,536-byte ATOM ROM was read, validated and captured with
  CRC32 `341b3eef`, SHA-256
  `9db5dd9b701d76ca3e777d7727f97ba7365d77e03f701d985d20fbdbaa80ce35`.
- BIOS part number `113-R81KD-X10`; default clocks 650,000/500,000 kHz.
  ASIC_Init is revision 1.1, 76 bytes, with 8 parameter bytes. It was not run.
- PCI ROM decoding and sampled GPU state matched their pre-read values.
- xHCI `04:00.0` reported version 0100, 64 slots, four ports and 64-bit DMA
  addressing support. Command was zero and status one (halted). No DMA or
  controller start was enabled.
- The payload and full ROM capture completed with successful system halt.

`run-unmatched.py` was then validated with the complete native smoke suite,
including executable-MMIO rejection, both UART IRQ deliveries and reclamation.
That physical run also booted on hart 4. Its image SHA-256 was
`caf5550d09507551489334c91eb4e16cc08984c448bbc005c02d4dab9091862a`;
U-Boot CRC32 `8fd21e59`.

JTAG reset returned the board from the halted Dross kernel to stock SPL/U-Boot.
Both debug network listeners and flash support were omitted from the config.
The S7 monitor hart was temporarily halted for program-buffer RAM loading,
then resumed; U-Boot verified the payload with its own CRC32. OpenOCD warned
that kernel-driver detach failed, but adapter/core access and subsequent UART
capture worked. Debug system-bus memory access failed; that failed experiment
is recorded and is not used by the runner. No flash, disk or persistent U-Boot
environment was written.

Both four-hart RV64 QEMU suites passed again. The USB driver built fully for
RV64, and assembly inspection confirmed DMA release/acquire and I/O fences.
The x86 native regression passed with rebuilt userspace and a release kernel:
116 selftests, zero failures, deliberate IOMMU denial, USB keyboard/mouse and
`init: all checks passed`. The 50 pcid, 26 usbd and 21 gpud-platform library
tests and both ROM-extractor tests passed. All raw evidence and the private ROM
are in `results/rv64/cedar-20261105/`; the ROM is not included in Git.

### Native Cedar ASIC initialization and VRAM readback

`native-post-2.log` records the first execution of ASIC_Init on this card,
boot hart 1, with four application harts. Its RAM snapshot is 2,532,032 bytes,
SHA-256 `81eba333b0e2d53eee39c2fa66e68e7fb5cc0fe9a158250053094e53c9def907`,
U-Boot CRC32 `c9398a75`.

The interpreter preflight found 31 reachable command tables. With PCI bus
mastering disabled, ASIC_Init completed 12,066 bounded instructions and 1,145
register writes. The kernel clock reported 4 ms; this is an initialization
observation, not a performance benchmark. CONFIG_MEMSIZE became 2,048 MiB and
MC_VM_FB_LOCATION became `0x0f7f0f00`. A native mapping at aperture +16 MiB
passed 1,024 dword pattern writes/readback and restored the previous contents.
The process closed its resources and requested a successful system halt.
No encoder, scanout, acceleration or host DMA was started.

All 28 gpud-platform library tests passed, including field arithmetic,
parameter-frame inheritance, indirect I/O, instruction boundaries, recursion,
scratch limits and timeout cases. The actual private ROM also passed offline
preflight. The runtime is no_std and the native payload cross-build passed.
`native-post-1.log` used the previous image after a failed build; it correctly
failed the new required marker and is not initialization evidence. Subsequent
hardware commands depend on a successful build.

### Native HDMI EDID and first visible Cedar scanout

`native-edid-1.log` passed the ROM-derived HDMI DDC path, two I²C transactions,
EDID signature/checksum and successful halt. The attached sink identifies as
Dell 2007FP, preferred 1600×1200 at 162 MHz. Image SHA-256:
`8d74176175ee650f392fb6009e127cc9095eec34b07759ea36743a523cae51d7`;
2,593,472 bytes, CRC32 `09b67e4e`. The base block and manifest are archived.

`native-scanout-4.log` passed full initialization, VRAM readback, EDID, display
command execution, CRTC master enable and a moving scan counter on physical
boot hart 3 with all four application harts. Image SHA-256:
`89f04c1b558ed6db0b996da2a532a26aae247bfea7b3f35ab38c9000f32cddd1`;
2,671,296 bytes, CRC32 `23b7f4d8`. It programs CRTC0 -> DIG3 -> UNIPHY1 link B,
1600×1200 at 60 Hz, a 32-bit linear surface at local VRAM +32 MiB, GPU address
`0xf02000000`, pitch 1,600 pixels and pixel PLL dividers 2/84/7. PCI bus
mastering remains disabled. The user explicitly confirmed the visible pattern:
"yes, I see the pattern. let me check the hdmi caputre". The board is left
running that picture. OBS initially returned black; the user then confirmed
"ok I see it in obs now". The agent captured and inspected
`scanout-confirmed.png`: visible color bars, cropped by the current OBS framing
(lower gray ramp/right edge outside the captured frame). The source was left
running and OBS settings were not changed.

The first three scanout logs retain failed DIG0 attempts. The final route
uses DCE4's physical DIG binding; no wrong-route fallback remains. A separate
ATOM correctness fix narrows workspace data-pointer writes to the ABI's 16
bits. Regression cases cover wrapping, conditional clock records and bounded
scratch output. All 34 platform library tests pass. The native cross-build
passed. There is no claim of desktop integration, HDMI audio or acceleration.

Wired IRQ calls were then moved from 64/65 to 102/103 to avoid the newly merged
userspace Unix ABI range (64–101). Both rebuilt four-hart QEMU acceptance suites
passed, including UART IRQ acknowledgement and reclamation. This is a constant
renumbering, not a Linux-personality change; the visible hardware image above
predates it.

### Native compositor, terminal, serial input and reclamation

The `rv-desktop` payload passed on boot hart 4 with four application harts,
using the same Cedar scanout and the existing native compositor/client. It
verified two shared-window frames at the framebuffer, received the terminal's
first-frame acknowledgement, and displayed `echo hello` / `hello` after paced
UART input. Ctrl-D closed the compositor lifetime channel, joined both child
processes, and verified zero remaining child-account charge before successful
halt. The UART IRQ binding and mapping were closed during that teardown.

Image SHA-256:
`ea16f0fa5b7a91be04d2035531e99291eff04e1614b0e66ad30319afdb654cf1`,
3,863,232 bytes, U-Boot CRC32 `818d5623`. Raw evidence is `native-desktop-2.log`,
`desktop-terminal.png`, `native-desktop-cleanup.log`, and
`native-desktop-manifest.json` outside Git. `native-desktop-1.log` and its
residual capture retain the failed insufficient-duplication-rights attempt.
The standalone GPU acceptance image also cross-builds after the library split.

The headless desktop acceptance suite passed on both four-hart QEMU targets.
All 13 desktop-native library tests passed, and all existing x86 native desktop
binaries cross-checked. The complete native smoke suite also passed again on both four-hart QEMU
targets after a separate rebuild; the graphics and desktop retain their own image filenames.
See [DESKTOP.md](DESKTOP.md) for build/run commands and authority boundaries.

### Trusted physical DMA allocation and lifetime

Native call 104 requires a distinct coherent physical-DMA capability; IOMMU
operations retain their existing isolation contract. Kernel pins prevent page
reuse after driver death, bounded by a global quota. Explicit reclaim requires
a trusted caller to establish controller quiescence. See [DMA.md](DMA.md).

Both four-hart QEMU native and desktop suites passed the pin/rollback/quota
checks. `native-dma-desktop-2.log` records physical allocation, reduced and
derived rights denial, non-executable mapping rights, failed-output rollback,
reclamation and native terminal readiness. `desktop-pre-usb-stop.log` records
successful child/account cleanup. Exact image identity is archived in
`trusted-dma-manifest.json`. The x86 kernel cross-check and SMP2 audit boot
passed. This checkpoint does not establish controller DMA operation.

### First native xHCI DMA command

`native-usb-noop-1.log` records a valid No Op completion from the physical
ASMedia ASM1142 through coherent RAM, followed by controller halt, bus-master
disable, explicit buffer reclamation and successful system halt. The exact
image and manifest are archived. See [USB.md](USB.md) for bounds and commands.
This is controller DMA acceptance; USB device operation remains unvalidated.

### PCIe MSI receiver and shared native USB engine

`native-usb-msi-2.log` passed two No Op DMA completions, each with MSI receiver
pending state, PLIC source 56 notification and ordered ACK/redelivery. It then
halted, disabled bus mastering and reclaimed all command/event/MSI target RAM.
The first attempts retain evidence of a test bug: discarding an initial
notification without acknowledging the masked PLIC claim. Failed INTx trial
code was removed; those attempts do not establish lack of INTx support.

`native-usb-hid-1.log` then ran the existing usbd engine through an explicit
FU740 host. It enumerated boot-attached ASMedia hubs, 047d:1020 mouse and
0853:0145 keyboard, configured two HID interrupt endpoints, observed a mouse
report, halted and reclaimed its retained DMA buffers before successful system
halt. The input-only host identified the attached storage device but did not
configure it. No storage or network operation is claimed.

The reusable engine's x86 PCI/IOMMU/MSI path passed the SMP4 QEMU audit run,
including emulated keyboard `a`/`b`, mouse movement/click, IOMMU tests and
`all checks passed` (`usb-library-x86-serial.log`). All 26 USB host parser tests
passed. Both final four-hart RV64 native smoke and headless desktop suites
passed. The physical USB desktop reached terminal readiness in
`native-usb-desktop-1.log`; the user confirmed "Both work" for keyboard and mouse.
`usb-desktop-confirmed.png` shows `echo usb` / `usb` and pointer movement.
`usb-desktop-confirmed-cleanup.log` records all four USB observation flags,
controller halt/all DMA reclaimed, desktop child/surface reclamation and
successful halt after UART Ctrl-D. The same verified image is restored live
in `native-usb-desktop-live-2.log`.

### Remaining scope

The board needs its physical power button after AC restore; the original PCB
has no persistent auto-start setting. Its old SBI firmware does not provide
the shutdown operation used by this payload, so successful completion halts.
JTAG warm reset is validated; remote cold power-button control is being assembled.

USB hotplug, persistent HDMI audio service, DMA isolation and a cold PCIe host
initialization remain outside the validated scope. Firmware's ability to load
from USB is not a Dross storage-driver result.

### Native storage and board devices, 2026-11-05

Evidence is under `results/rv64/cedar-20261105/`; every hardware run preserves
its exact Image, UART transcript and OpenOCD transcript.

- `native-usb-storage-1.log`: 961 MiB USB medium, last-eight-block pattern
  write/readback and original-data restoration; halt and DMA reclamation.
- `native-sd-1.log`: 62,333,952 sectors, block-zero CRC16 75c6 and 55aa
  signature; SPI state restored. No microSD write.
- `native-board-1.log`: TMP451 local 38.6875 C and remote 38.9375 C;
  DA9063 identification and RTC read, page state restored. The RTC runs but
  reports 2000-01-01, so wall-clock time is not configured.
- `native-usb-fs-1.log`: bounded USB LBAs 2048..34815 installed with the
  disposable 16 MiB ext4 fixture, flushed/read back, then mounted through
  a separate fsd process. A separate native client read the exact marker
  file. Child account charge returned to zero, xHCI halted, all DMA was
  reclaimed and the kernel halted successfully. Image SHA256
  `6d8c831850761f3af887ffb225afca83908f1e7aadab556fce812590238c56ab`.

The storage image uses `rv64/module.py` to omit unused ELF section/debug data
while preserving program headers and load bytes. The filesystem run exercises
the compact supervisor and child executable modules on real hardware.

### Integrated native regression, 2026-11-05

Four-hart RV64 smoke checks passed on both QEMU `sifive_u` and `virt`
(`integrated-rv-{sifive,virt}-1.log`), including process/IPC/fault reclamation,
timer/IRQ redelivery, FP/FCSR/TP and physical-DMA authority checks.

The x86 SMP4 native run passed all 116 self-tests, IOMMU denial/remap and USB
keyboard/mouse checks (`integrated-x86-2.log`). The exact native-only init
configuration is `native-x86-init.conf`. The first run passed those checks but
failed because the default init configuration also requested absent Linux
test modules; that transcript is retained as `integrated-x86-1.log`.

See [GRAPHICS.md](GRAPHICS.md) for GPU copy/presentation measurements and
their limits. These checks do not establish hardware throughput.

### Ethernet addresses and throughput, 2026-11-06

DHCP renewal, IPv6 from router advertisements and 60 s two-way TCP passed on the
board; see [`rv-net-stack`](../user/rv-net-stack/README.md) and
`results/rv64-net-20261106/`. Rebinding, expiry and NAK were only tested against fake
servers. No soak was run.

### Ethernet and audio discovery, 2026-11-05

`native-net-stack-1.log` records a physical 1 Gb/s full-duplex GEM link and a
DHCP lease of 192.168.0.71/24 from 192.168.0.1, valid for 86400 seconds. The
native Netstack3 process then stopped because native RANDOM was unavailable;
no TCP success is claimed. The follow-up `native-net-stack-1-tail.log` records
four transmitted/twelve received packets, driver DMA reclamation and zero
remaining account charge before the requested failure halt. Secure entropy
must be supplied before repeating the full external TCP acceptance.

`native-audio-1.log` records HDA 1.0 GCAP 1001, ATI codec 1002aa01 revision
00100200, PCM converter 2 and digital pin 3, supporting stereo 16-bit 48 kHz.
Only getter verbs were sent. Global reset, verified bus-master disable and all
DMA reclamation passed. Image SHA256
`71e3c08b7cd0bc282beb58529c68b378923bb67cce6d92ca4c5bef56dc247231`.

`native-cta-1.log` contains the first checksum-valid CTA extension: revision 3,
Basic Audio set, no explicit short audio descriptors. The read restores the
EDID pointer, and the same run passed scanout, GPU copy/GART readback and DMA
reclamation. This establishes advertised basic LPCM capability, not audible
playback. Image SHA256
`ab3cb8194efbee71c457235dece8d1b3e0ad0b09419dc3958933cd5ddc070307`.

### Secure native entropy and external TCP, 2026-11-05

Native RANDOM now shares the existing ChaCha20 implementation with Unix.
The physical runner injects fresh host CSPRNG bytes into `/chosen/rng-seed`
through a private RAM DTB transfer. The kernel consumes and volatile-wipes the
property before creating a shared FDT view. No seed is embedded in reusable
Images, delegated to a process or included in evidence. Missing entropy returns
ShouldWait. Seeded and property-absent QEMU checks cover that distinction and
oversized output rejection; seven private-transfer/injector tests cover bounds,
permissions, suppressed output, cleanup and monitor resume on failure.

`native-net-stack-2.log` established fresh entropy, Netstack3 readiness and ARP,
but timed out connecting to the Mac's tailnet-bound listener. That Mac has
`net.inet.ip.check_interface=1`, and the destination address belongs to `utun4`
while the packets arrive on LAN. The result is consistent with strict ingress
checking. No host network policy or GEM driver change was needed: the next run
used the Linux Voyage listener bound to `100.85.35.56:34567`, reached through
explicit LAN gateway `192.168.0.251`.

`native-net-stack-3.log` passed DHCP, native GEM/OETH/Netstack3, and an isolated
connect-only Network client sending 65,573 binary bytes, half-closing, and
checking exact echoed bytes and EOF. `native-net-voyage-echo-1.log` independently
confirms the payload SHA256
`3366c837541c7faa055dd88267dc3e8ee79ecfc17d1303b7e133745b4c2bbc28`.
GEM reported TX114/RX93, zero software drops, controller/DMA reclamation,
zero remaining child-account charge and successful system halt. Image SHA256
`1ef58b9364868e602284283bfdde887ee15cccb67d6b77ef657d64c79a601c71`.
DHCP renewal, physical IPv6 and sustained network throughput are not claimed.

After entropy extraction, x86 SMP4 passed all 120 native checks plus IOMMU/USB
(`entropy-x86-qemu.log`). The standalone physical-resource derivation fix also
passed four new read-only/delegation/non-executable-MMIO checks in
`mmio-rights-x86-1.log`; none of those checks accesses a device register.

### Quiet finite HDMI PCM, 2026-11-05

`native-audio-tone-1.log` passed native HDA preparation, one 12,000-frame
48 kHz stereo clip, silent drain, HDA reset/BME-off/DMA reclamation, AFMT/DVI
restoration and successful system halt. The attached capture now advertised
1920x1080 at 148.5 MHz with a checksum-valid CTA stereo LPCM descriptor. The
clip is only 250 ms, peak at most 256/32768 (about -42 dBFS), with 10 ms fades;
there is no automatic playback loop. Image SHA256
`13401d69de80a9338403b44240a4fb6020cf1c98cb2c030adbd988804bd98aa8`.

`native-audio-tone-1.wav` captures stereo test data from USB3 Digital Audio.
Intact 512-frame buffers fit the generated left 440/right 660 Hz signal, while
buffer-boundary discontinuities and missing samples make this an unfaithful
continuous recording. The evidence establishes data transmission, not audio
quality or the location of that loss. The capture was analyzed without replay.

Following the happy-path run, source hardening makes display rollback retryable
and defers it until HDA quiescence is proved. Failed HDA stop retains display
ownership and backing rather than running rollback/Drop. Host failure-injection
tests cover those paths; no additional tone was played for those corrections.

### Separate Unix branch on real U74 cores, 2026-11-05

The coordinated finite Unix artifact at source
`afdfd8f3989f31eea645a52095c2f2118212e361` also passed on this board. This is
validation of the separate `unix-rv64` integration, not a merge into this
native platform branch. `native-unix-core-1.log` and `.verify.json` require
every fixture result independently, init success, exit zero and successful halt:

- `linux-abi: PASSED failures=0`: file/stat layouts, mmap coherence, epoll,
  descriptor passing, PTY and process architecture checks.
- `rv-signal: all checks passed`: signal frames, alternate/nested handlers,
  FP/FCSR/TP, TLS/threads, fork, restart and instruction-cache publication.
- `vm-reuse: 256 map/unmap cycles passed`.
- `ram-sparse: all checks passed`, including bounded sparse-write ENOSPC.

The 451,376-byte Image SHA256 is
`cfb1ae72956626ad84435f088f3d13f3cc4b35284996780f5cb7733586755d00`;
the 741,376-byte seedless module-bundle SHA256 is
`e83cbd28af72f86e07124b8e23a63519186f6069096142319ee24bc05f09b7d8`.
Both exact public payloads and the monitor transcript are preserved beside
the log. Fresh entropy uses the private DTB handoff and is never archived.

`run-unmatched.py --initrd BUNDLE` now validates a seedless DROSSRV1 bundle,
preserves it as `.initrd`, loads/verifies it at `0x90000000`, and uses RAM-only
`initrd_high=ffffffffffffffff` plus the standard raw-initrd `booti` command.
This run reserved `0x90000000..0x900b5000`; the kernel reported four application
harts and a 1 MHz timebase. Eight host tests cover bounds, bundle validation,
evidence collisions and monitor resume/verification failure paths. The normal
no-initrd command remains unchanged. No flash, media or persistent environment
write was involved.

### MicroSD read and write, 2026-11-06

Evidence is under `results/rv64-sd-rtc-20261106/`. HiFive Unmatched A00, 31.9 GB card
(62,333,952 blocks), SPI at 16.25 MHz: 130 MHz input, 20 MHz limit from the device tree.
At that clock the bus carries at most 1984 KiB/s before framing.

- Layout (`table-1.log`): partitions 1-3 are SPL, U-Boot and FAT16 boot at 34..2081, 2082..10273
  and 16384..282623; Linux at 286720..13918207; about 23 GiB unallocated after it.
- Firmware archive (`firmware/`): the nonzero blocks of partitions 1-3, every line CRC-checked and
  each image checked against a separate CRC pass (`fwcrc.log`). LBA 36864..282623 is all zero.
- Refusal on the card (`refusal-1.log`): writes and ranges at LBA 0, 1, 33, the last block, the first
  and last block of partitions 1-3, and the reserved range, all refused with no card traffic.
- Filesystem through fsd (`fs-boot1-2.log`, `fs-boot2-1.log`): installed a 16 MiB ext4 in a range past
  partition 4, wrote and synced `/boots.txt` and a 4 MiB file, and fsd unmounted and exited 0. A separate
  boot after a JTAG reset found the count and verified the file, uncached. The count kept advancing over
  six more boots. No cold power cycle has been tried.
- Firmware afterwards (`fwcrc-after-1.log`, `fwcrc-final-1.log`, `fwcrc-main-1.log`): all 136 CRC ranges
  identical, after writes by JTAG-loaded and network-booted kernels.

Rates, on the same source with and without the commit that adds multiblock and FIFO transfers
(`fs-pre-*`, `fs-new-*`, `bench-*`). Raw figures are two runs each. The fsd figures are one run each, a 4 MiB file:

| Path | Before, KiB/s | After, KiB/s |
| --- | --- | --- |
| fsd write and sync | 116 | 1462; 1422, network booted on a later main; 1524 on an earlier main |
| fsd read, uncached | 158 | 1699; 1684, network booted on a later main; 1721 on an earlier main |
| Raw 64 MiB, 64 KiB requests, write | | 1690, 1695 |
| Raw 64 MiB, 64 KiB requests, read | | 1777, 1778 |
| Raw single blocks, write | 124, 125 | 354, 360 |
| Raw single blocks, read | 158, 161 | 917, 917 |

Sustained reads reach 90% of the bus limit and writes 85%. The slowest raw 64 KiB write took 144 ms.
Card timeouts, CRC failures and write rejection have only run against the scripted bus in host
tests: nothing made a real card fail.
