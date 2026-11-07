# Unmatched graphics bring-up

The installed GPU is Cedar `1002:68f9`, subsystem `1545:5450`, with HDMI audio
`1002:aa68`. The native RV64 probe enumerated it at `07:00.0`, read its
registers, and accessed the first page of its high PCI memory aperture.
Cold firmware leaves `CONFIG_MEMSIZE` and `MC_VM_FB_LOCATION` at zero.
The native ATOM interpreter now initializes this card, reports 2 GiB of VRAM,
and passes CPU write/readback on a saved-and-restored page. Native scanout now drives the connected Dell 2007FP at its preferred
1600×1200 timing. The user confirmed the color-bar/gray-ramp image on the
physical display, then confirmed OBS capture. A saved capture also shows the
color bars; the current OBS framing crops the lower ramp and right edge.

## Build and run

```sh
cd dross
./rv64/build.sh rv-gpu
python3 rv64/upload.py /dev/cu.usbserial-201201 \
    target/dross-rv64-rv-gpu.Image \
    --log ../results/rv64/cedar-20261105/native-probe-next.log \
    --expect 'rv-gpu: Cedar native scanout programmed PASS'
python3 rv64/rom.py ../results/rv64/cedar-20261105/native-probe-next.log \
    ../results/rv64/cedar-20261105/cedar.rom
```

For a board that is already powered on, the tested onboard JTAG path also
resets it back into stock U-Boot and loads the payload without moving media:

```sh
python3 rv64/run-unmatched.py target/dross-rv64-rv-gpu.Image \
    --port /dev/cu.usbserial-201201 \
    --log ../results/rv64/cedar-20261105/native-rom-next.log \
    --expect 'rv-gpu: Cedar native scanout programmed PASS'
```

This needs native OpenOCD and exclusive FTDI channel A/B access. The supplied
configuration disables network listeners and defines no flash banks. The
payload is snapshotted beside the log, written to RAM using the excluded S7
monitor hart's program buffer, then verified by U-Boot's CPU CRC32 before
boot. The monitor hart is resumed after the load. Debug system-bus access
does not work on this chip. Cold power-up still needs the power button.

Start at an idle U-Boot prompt with exclusive UART access. The uploader
initializes PCIe through firmware's `pci enum`, reads the original board DTB
from microSD partition 3, transfers the image to RAM using XMODEM-CRC at
115200 baud, verifies the complete payload using U-Boot CRC32, and boots it.
It refuses to overwrite an existing transcript. No storage or persistent
firmware settings are written. The image normally takes about three minutes
to upload at this baud rate. The stock microSD firmware and DTB are required.
The ROM stage passed on the board and captured its own 64 KiB image,
`113-R81KD-X10`, CRC32 `341b3eef`. Wait for
the ROM success marker, rather than the earlier register-probe marker, so the
whole capture is logged. Extraction checks sequential offsets and CRC32 and
refuses to overwrite an existing image. Keep this card's ROM in `results/`;
do not substitute firmware from a different board.

`./rv64/build.sh` still builds `rv-smoke` and `target/dross-rv64.Image` for the
native acceptance runner. The GPU image has its own filename; the generic
acceptance runner does not test graphics hardware.

## Boundaries

The kernel grants only separate physical ranges for the FU740 DBI/iATU
registers, one configuration aperture, and firmware's PCI memory windows.
It excludes system RAM and does not grant the PCIe reset/PHY/clock registers.
The existing first bootstrap message remains unchanged. The second message
uses the named bootstrap format and identifies these ranges and the PCI-to-CPU
address translations. Non-FU740 platforms receive `platform none`.

The native `rv-gpu` process uses `pcid::designware::Host`; FU740 configuration
space is not ECAM. It borrows outbound iATU region 1 for each configuration
read and restores its previous registers before returning. Enumeration
follows the bridge bus numbers assigned by firmware, without relocating BARs.
The backend uses explicit RISC-V device fences and checks for unrolled iATU
and an active link. This is firmware handoff, not independent cold host setup.

GPU registers remain in userspace. Cedar byte offsets and its two display
controllers have a separate module in `gpud-platform`; no Southern Islands
initialization sequence is run on this older chip. This native path does not
need Linux compatibility, Rust `std`, or the userspace Unix server.

The ROM stage enables only the already assigned PCI expansion-ROM BAR. If
needed, it temporarily enables Cedar's internal ROM path using the saved
VIPH, BUS_CNTL, VGA-control and ROM_CNTL values, then restores those values
and PCI ROM decoding. The ROM read does not execute bytecode. The parser checks the legacy image checksum, PCIR vendor/device
identity, ATOM header, every populated master-table target, and bounds on
default clocks/ASIC_Init metadata.
The next stage disables PCI bus mastering, preflights every reachable ATOM
command and parameter frame, then runs this card's ASIC_Init using its own
default clock parameters. The no_std interpreter bounds call depth, decoded
bytes, instruction count, elapsed time, scratch accesses and register aperture.
Unsupported opcodes and direct PLL/MC or PCI/SYSIO operands are rejected.
Its framebuffer operand is private CPU scratch, not arbitrary system memory.
A failed initialization can leave the card partly programmed; use the tested
JTAG reset path before retrying. No accelerated engine or host DMA is started.

The physical run executed 12,066 instructions and 1,145 register writes,
reported 2,048 MiB with MC framebuffer location `0x0f7f0f00`, and verified a
4 KiB pattern at VRAM aperture offset 16 MiB before restoring the old contents.
This establishes that page's CPU accessibility, not a full memory test or
scanout. The platform library now has 34 host tests, including connector records,
EDID timing, PLL limits, scratch output and conditional clock-table searches. Inspect a private
ROM without touching hardware with:

```sh
cd driver
cargo run -p gpud-platform --example atom-inspect -- ../results/rv64/cedar-20261105/cedar.rom
```

The same payload now inspects assigned xHCI capability/operational registers
without starting the controller. The existing USB driver also builds for
RV64. Its ring ownership barriers and the native MMIO wrappers now supply
RISC-V hardware fences; the x86 instruction path retains compiler-only DMA
barriers and its existing volatile MMIO accesses. These changes do not provide
non-coherent cache maintenance, DMA authority, or an interrupt route.

## Native display path

The probe reads the ROM's Object_Header paths and connector I²C/HPD records.
For this card, HDMI `310c` uses encoder `2220` (UNIPHY1 link B), DDC `91`,
and HPD GPIO 2. Two bounded ProcessI2cChannelTransaction calls set the EDID
address to zero and read its 128-byte base block into private CPU scratch.
Signature, checksum and the first detailed timing are checked. Extension
blocks, hotplug and other output types are not implemented. A failed read
selects 1024×768 at 60 Hz, so `rv-gpu`'s final marker no longer shows that a
monitor answered; `rv-gpu: native HDMI EDID read PASS` does.

The first scanout supports progressive separate-sync timings up to 1920×1200
and a 165 MHz pixel clock, with an exact integer PLL solution inside the
card's FirmwareInfo 2.1 limits. It verifies the specific command revisions
before display writes. The tested mode is 1600×1200 at 60 Hz, 162 MHz, using
PPLL1 reference/feedback/post dividers 2/84/7 and the ROM's 600 MHz DCPLL.
DCE4 fixes the DIG frontend to its physical link: UNIPHY1 B uses DIG3, even
though the display controller is CRTC0. DIG0 produced the wrong encoder state
and a bounds error; that failed route was removed.

A 32-bit linear color-bar/gray-ramp surface occupies local VRAM starting at
32 MiB. Its scanout address is derived from MC_VM_FB_LOCATION, rather than
using the CPU PCI aperture address. The driver programs timing, source,
transmitter, viewport, identity LUT, surface, memory requests and unblank.
It confirms CRTC enable and a moving hardware counter before successful halt.
Video uses DVI-compatible TMDS through HDMI; HDMI infoframes/audio, GPU
acceleration and host DMA are not enabled. The monitor continues displaying
the pattern after CPU halt. The `rv-gpu` image remains the bring-up acceptance payload. The separate
[`rv-desktop` image](DESKTOP.md) now runs the existing compositor and native
terminal using this surface, with shared-window checks and USB/serial seat input.

## Next steps

1. Profile input, client painting, composition and VRAM writes before optimizing latency.
   Native USB keyboard/mouse input and combined DMA/desktop teardown are validated.
2. Add hotplug, additional EDID timings and display lifecycle handling.
3. Extend the validated Cedar upload path to hardware cursor and rendering.
   The current Tahiti/D700 shader path cannot be selected by changing the ID.

DMA-domain creation still returns NotFound on RV64. No identity-DMA fallback
or claim of IOMMU isolation was added. Explicit coherent physical DMA and the
DesignWare MSI receiver now support the USB host; see [DMA.md](DMA.md) and
[USB.md](USB.md). Cedar's bounded DMA ring, GART, fences and quiescent teardown
are now validated; the engine polls fences and does not claim MSI. Concurrent
GPU/USB MSI use will need shared host receiver/vector ownership rather than
two drivers claiming the same PLIC source independently.

## Other hardware

| Hardware | Current RV64 status | Work remaining |
| --- | --- | --- |
| U74 cores, RAM, Sv39, SBI timers/IPIs | Tested with four application harts | Further workloads and platform coverage |
| PLIC and SiFive UART | Native RX/ACK/teardown tested | UART remains the development console |
| FU740 PCIe and ASMedia switch | Native config reads through firmware handoff | Cold host initialization; broker/multiplex MSI vectors across devices |
| ASMedia `1b21:1142` xHCI | Native DMA/MSI, hubs, keyboard/mouse, USB block writes and ext4 marker-file read validated; shared PCI broker | Hotplug and wider device coverage |
| GEM Ethernet and PHY | Native 1 Gb/s full duplex, DHCP and external binary TCP echo through Netstack3 validated; clean DMA/account teardown | DHCP renewal, physical IPv6 and sustained throughput |
| microSD over SiFive SPI | Native capacity and block-zero read; SPI state restoration validated | Filesystem/write integration; preserve boot firmware during development |
| NVMe, Intel 600p in the M.2 slot (06:00.0) | Native polled `nvmed` on physical DMA: reads, writes, ext4 through fsd across a warm reset, clean stop and DMA reclaim. See `user/nvmed/README.md` | Not in the desktop image; MSI |
| M.2 Wi-Fi | No endpoint found in this inventory | Optional if hardware is installed; platform and device drivers |
| Cedar HDMI audio | Native HDA, HDMI mode/AFMT, finite quiet PCM and teardown validated; digital capture contains stereo test data | Capture timing/quality audit and persistent audio-service integration |
| I²C, TMP451, DA9063 PMIC/RTC | Native identity, temperature and RTC reads with state restoration validated | RTC time setting and power/reset transitions |
| GPIO, PWM | Firmware nodes present | No native consumer tested |

The physical acceptance evidence and source/image fingerprints are recorded
in [VALIDATION.md](VALIDATION.md) and `results/rv64/cedar-20261105/` outside Git.

## Acceleration boundary

Frame production uses CPU painting/composition. On this Cedar board the
compositor now stages damaged pixels in coherent system RAM and a bounded GPU
DMA upload copies them through the GART to scanout VRAM. CPU framebuffer
presentation remains the path for platforms without this backend. Shared presentation snapshots and
marks the entire client content area damaged; the 1000×700 terminal therefore
republishes 2.8 MB of pixels per client frame. This is a data-volume calculation,
not measured throughput or a diagnosis of the user's observed lag. Pointer-only
damage can be smaller. Input is serviced on a bounded 10 ms supervisor loop;
client/compositor notification waits are interruptible, not mandatory frame delays.
No end-to-end latency profile has yet separated these costs.

The existing gpud engine backend accepts Tahiti/D700 or the distinct Van Gogh
path. Cedar display bring-up does not make that command/shader backend usable.
A staged Cedar path now has bounded DMA-ring copy/fence tests with full
readback and staged damaged-region uploads. Hardware cursor, VRAM composition
and shader rendering remain subsequent work.
Linux's radeon Evergreen implementation is the engine reference; Mesa's r600
backend is the later shader/OpenGL reference. The compositor's Painter interface
already separates scene description from a concrete renderer.

References: [Evergreen DMA](https://raw.githubusercontent.com/torvalds/linux/v6.12/drivers/gpu/drm/radeon/evergreen_dma.c),
[Evergreen initialization](https://raw.githubusercontent.com/torvalds/linux/v6.12/drivers/gpu/drm/radeon/evergreen.c),
[Mesa r600](https://cgit.freedesktop.org/mesa/mesa/tree/src/gallium/drivers/r600/r600_pipe.c).
