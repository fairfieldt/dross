# Unmatched graphics bring-up

The installed GPU is Cedar `1002:68f9`, subsystem `1545:5450`, with HDMI audio
`1002:aa68`. The native RV64 probe enumerated it at `07:00.0`, read its
registers, and accessed the first page of its high PCI memory aperture.
There is no usable framebuffer yet: `CONFIG_MEMSIZE` and
`MC_VM_FB_LOCATION` both read zero after a cold firmware boot. An aperture
read returning zero does not establish that video RAM is functioning.

## Build and run

```sh
cd dross
./rv64/build.sh rv-gpu
python3 rv64/upload.py /dev/cu.usbserial-201201 \
    target/dross-rv64-rv-gpu.Image \
    --log ../results/rv64/cedar-20261105/native-probe-next.log \
    --expect 'rv-gpu: native PCIe and Cedar ROM probe PASS'
python3 rv64/rom.py ../results/rv64/cedar-20261105/native-probe-next.log \
    ../results/rv64/cedar-20261105/cedar.rom
```

For a board that is already powered on, the tested onboard JTAG path also
resets it back into stock U-Boot and loads the payload without moving media:

```sh
python3 rv64/run-unmatched.py target/dross-rv64-rv-gpu.Image \
    --port /dev/cu.usbserial-201201 \
    --log ../results/rv64/cedar-20261105/native-rom-next.log \
    --expect 'rv-gpu: native PCIe and Cedar ROM probe PASS'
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
and PCI ROM decoding. It does not enable bus mastering or run initialization
bytecode. The parser checks the legacy image checksum, PCIR vendor/device
identity, ATOM header, every populated master-table target, and bounds on
default clocks/ASIC_Init metadata. The captured bytecode is not yet executed.

The same payload now inspects assigned xHCI capability/operational registers
without starting the controller. The existing USB driver also builds for
RV64. Its ring ownership barriers and the native MMIO wrappers now supply
RISC-V hardware fences; the x86 instruction path retains compiler-only DMA
barriers and its existing volatile MMIO accesses. These changes do not provide
non-coherent cache maintenance, DMA authority, or an interrupt route.

## Next steps

1. Run the prepared ROM stage on this card, then implement bounded ATOM
   command execution and Cedar memory/clock initialization. Existing AMD ATOM
   interpreter code is a possible starting point; PCI resource access alone
   cannot replace the card's initialization tables.
2. Read the connected display's EDID, initialize its output/encoder and pixel
   clock, then configure linear VRAM scanout and show a CPU-written test image.
3. Connect that scanout to native window surfaces and bring up USB input.
4. Add acceleration separately. Cedar needs its own engine/firmware support;
   the current Tahiti/D700 engine path cannot be selected by changing the ID.

DMA-domain creation still returns NotFound on RV64. No identity-DMA fallback
or claim of IOMMU isolation was added. Any subsequent DMA support needs an
explicit FU740 coherency and device-trust design, plus interrupt routing.

## Other hardware

| Hardware | Current RV64 status | Work remaining |
| --- | --- | --- |
| U74 cores, RAM, Sv39, SBI timers/IPIs | Tested with four application harts | Further workloads and platform coverage |
| PLIC and SiFive UART | Native RX/ACK/teardown tested | UART remains the development console |
| FU740 PCIe and ASMedia switch | Native config reads through firmware handoff | Cold host initialization, interrupts, DMA policy |
| ASMedia `1b21:1142` xHCI | Native registers read; driver cross-builds | Native broker resources, interrupts and DMA |
| GEM Ethernet and PHY | Firmware node present; no native driver | Controller/PHY driver, DMA and network-service connection |
| microSD over SiFive SPI | Firmware loads files; no native storage driver | SPI/MMC support and block-service connection |
| NVMe / M.2 Wi-Fi | No endpoint found in this inventory | Optional if hardware is installed; platform and device drivers |
| Cedar HDMI audio | Function enumerated | Audio/display-clock setup and audio service |
| I²C, TMP451, DA9063 PMIC/RTC, GPIO, PWM | Firmware nodes present | Board management, temperature, power/reset and optional indicators |

The physical acceptance evidence and source/image fingerprints are recorded
in [VALIDATION.md](VALIDATION.md) and `results/rv64/cedar-20261105/` outside Git.
