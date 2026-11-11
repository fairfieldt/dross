# Apple PCIe inventory

`apple-pcie-inventory` reads the firmware-inherited J413 port and three exact
ECAM function pages. This is a separate backend from FU740's DesignWare host.
The kernel validates the board topology before issuing four 4 KiB Physical
resources with READ, DUPLICATE and TRANSFER only. The client verifies object
type, size, base and rights, checks the derived Memory ceiling, and requires a
READ|WRITE map attempt to fail before making a READ mapping.

The probe reads configuration only while the source-defined port clock, ready,
PERST and link states allow it, and repeats that check before every config
word. It never trains the link, sizes or moves BARs, writes MSI/RID routing,
enables bus mastering, or loads firmware. PCI ID 14e4:4433 identifies the Wi-Fi
function; it does not establish a chip revision, usable OTP, RF or DMA support.
Current BAR values do not authorize mapping their guessed extents.

Pinned inputs are in `UPSTREAM.json`. The qualified boot DTB has only the
apcie_gp power-domain binding and lacks the newer SMC GPIO13 PWREN binding.
That absence is accepted for read-only inventory and exported explicitly; it
does not authorize a substitute power endpoint. Host parser tests use the
actual input DTB and a separately labeled source-extended topology fixture.

The next transport gate needs one platform-owned radio power/reset sequence,
source-qualified retained BAR windows, and an enforced DART domain before any
DMA. Wi-Fi and Bluetooth share bus1's DART stream0 (`iommu-map-mask=0xff00`), so
their DMA and power custody form one group. AP GPIO166 is active-low PERST;
SMC GPIO13 is shared active-high PWREN. Neither is delegated by this probe.
The common WFCT control and OETH data interfaces remain the application
boundary; this inventory binary adds no Wi-Fi API.

The separate cold-link carrier has since passed the physical
[chip-register gate](REGISTERS.md). The next source/CPU increment is the
[bounded EROM and OTP capture](OTP.md), with the existing profile 4 grants.
It adds no operational Wi-Fi interface or DMA authority.

`prepare-native.py` composes a RAM-only pack from an explicit frozen kernel
handoff and the verified input/network/read-only filesystem baseline. Hardware
runs require the caller's own hallow gpuq lease, a bounded watchdog, and observed
installed-m1n1 recovery. CPU parser and compile gates establish no hardware
support. Evidence is in `results/apple-m2/20261110-preflight/wifi-hw/`.
