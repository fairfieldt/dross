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
    --expect 'rv-gpu: native PCIe and Cedar register probe PASS'
```

Start at an idle U-Boot prompt with exclusive UART access. The uploader
initializes PCIe through firmware's `pci enum`, reads the original board DTB
from microSD partition 3, transfers the image to RAM using XMODEM-CRC at
115200 baud, verifies the complete payload using U-Boot CRC32, and boots it.
It refuses to overwrite an existing transcript. No storage or persistent
firmware settings are written. The image normally takes about three minutes
to upload at this baud rate. The stock microSD firmware and DTB are required.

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

## Next steps

1. Read and validate this card's own ATOM VBIOS, then implement bounded ATOM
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
| ASMedia `1b21:1142` xHCI | Enumerated | Adapt existing USB driver to RV64 platform resources, interrupts and DMA |
| GEM Ethernet and PHY | Firmware node present; no native driver | Controller/PHY driver, DMA and network-service connection |
| microSD over SiFive SPI | Firmware loads files; no native storage driver | SPI/MMC support and block-service connection |
| NVMe / M.2 Wi-Fi | No endpoint found in this inventory | Optional if hardware is installed; platform and device drivers |
| Cedar HDMI audio | Function enumerated | Audio/display-clock setup and audio service |
| I²C, TMP451, DA9063 PMIC/RTC, GPIO, PWM | Firmware nodes present | Board management, temperature, power/reset and optional indicators |

The physical acceptance evidence and source/image fingerprints are recorded
in [VALIDATION.md](VALIDATION.md) and `results/rv64/cedar-20261105/` outside Git.
