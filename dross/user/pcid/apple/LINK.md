# J413 cold PCIe link gate

`apple-pcie-link` is a trusted, one-epoch Wi-Fi/Bluetooth group sequencer. It
does not provide a second Wi-Fi API. WFCT control and OETH data remain the
application interfaces; neither is admitted by this link gate.

The native AArch64/none entry accepts only private `hardware`, `pmgr`, `pinctrl`
and `radio` channels, plus an optional `ready` channel. It consumes the fixed
version 4 `j413-pcie-cold-link-v4` kernel capsule. The writable Physical resources
are port0 `0x681000000`, RC PHY0 `0x680084000`, root ECAM `0x690000000`
and Wi-Fi ECAM `0x690100000`, each 4 KiB with rights `0x13`
(READ|WRITE|TRANSFER). Bluetooth ECAM and one BAR0 page at CPU physical
`0x6c1000000` remain READ-only (`0x31`). ECAM write authority is page-granular;
the fixed trusted actions are the root bus tuple, Wi-Fi BAR sizing/restoration
and the [register gate](REGISTERS.md)'s placement/window/selector/MSE stores. The
client checks actual Resource and derived Memory type, base, span and rights;
all six EXEC map attempts and both READ-only pages' WRITE map attempts must fail
before any register is read. Original resources, Memory views and mappings
remain owned by the resident carrier.

The frozen read-only inventory parser validates the actual J413 topology.
The new capsule also checks PHY0's source offset `0x84000` lies inside the actual
RC register extent `0x680000000..0x680100000`. The older qualified boot DTB
lacks SMC13 PWREN and names only apcie_gp. The capsule reports that absence
explicitly and identifies the separate pinned J413 source profile; it does not
claim the missing DT binding exists.

Cold admission requires an inherited running/clocked controller, link UP and
BUSY both clear, all 64 requester routes invalid, an actually stable/active
GPIO bank and actual SMC output mode. A live link, valid route or unsupported
controller state is a refusal. No core reset, opaque tunable or retry is used
to repair it.

The group contacts the existing PMGR owner for EnsureOn(PcieGp), the sole
fixed AP166 owner for actual PERST assertion, then the sole SMC owner for
EnsureOn(gP0d). It never maps PMGR, pinctrl or SMC registers itself. GPIO power
is observation only; an inactive/automatic/reset/uncertain bank cannot be
forced on through this path. Positive AP166 output-low readback and owner
assertion precede rail/refclk changes. Positive output-high readback is
required for deassertion.

Typed `Action` values are the entire write surface: APPCLK enable, PHY CFGACC,
two refclk requests/acknowledgments, PHY/refclk enables, port PERST release,
source clock-gating policy, one LTSSM START and the fixed root bus tuple. The source bounds are 50 ms per
refclk acknowledgment, at least 100 ms powered/reset hold, 100 ms after PERST
deassertion, 250 ms READY and 500 ms link training, within one 2 s deadline.
The compiled C/Rust vector gate checks all action addresses/masks plus PHY
geometry/timing against pinned upstream definitions.
One sticky monotonic history spans reads, owner calls and waits. The native
RMW boundary checks that same history after the source read, immediately before
the store and after readback. Expired or regressed history cannot be rebased.
Known source-used control bits must latch and remain preserved; ACK/unknown
bits may change, and LTSSM START has no assumed readback lifetime.

Successful training first reads the actual root header. Bus assignment requires
Apple `106b:100c`, class `060400`, a type-1 header, BME off and all 64 requester
routes invalid. An all-zero bus tuple becomes primary 0, secondary 1,
subordinate 1, matching the validated port DT bus-range `[1,1]`. The secondary
latency byte is preserved. An already exact tuple is observed without a store;
other inherited tuples are refused. The actual RMW read must still match the
snapshot. One dword store and exact readback use the same original monotonic
deadline as link training. COMMAND, BAR0/1, MSI configuration and all 64 raw
requester routes must remain unchanged. No endpoint is read on a failed audit.

Only a successful bus proof permits the existing read-only inventory, guarded
again before every config word. Both expected functions must have BME off.
The [BAR sizing gate](SIZING.md) then measures and restores four Wi-Fi BAR
dwords with all three COMMAND registers zero. A private same-engine receipt
then admits only the physically measured 64 KiB/16 MiB masks. The register gate
places both BARs, configures the root windows, selects ChipCommon and enables
root/Wi-Fi memory decoding with halfword COMMAND stores. It reads precisely
BAR0+0 through the sole READ-only page. Readiness follows actual supported
chip identification and the full group preservation audit. There is no
requester-route, MSI, BME, DART, firmware, RF, OTP or DMA operation.

A possibly effective request/store marks the group retained before execution.
Loss, timeout, unexpected readback and success never imply quiescent teardown.
The carrier stays resident, holding its MMIO and group state, until the bounded
external watchdog resets the epoch. Private clients may close a lost transport;
the sole mechanism owners retain physical state independently. A physical run
requires qualified frozen owner/kernel artifacts, the caller's own hallow gpuq
lease and observed installed-m1n1 recovery before release.

CPU qualification is under `results/apple-m2/20261110-preflight/wifi-link/`;
the earlier read-only actual LinkDown observation is in `wifi-hw/native-1/`.
The version 1 physical run in `wifi-link/native-1/` brought the link UP, then
stopped at the measured all-zero bridge bus tuple without reading either
endpoint. Its watchdog returned to installed m1n1 before lease release.
The version 2 physical gate in `wifi-link/bus-native-1/` assigns `0/1/1`
and reads both exact PCI identities with BME off. Version 3 sizing passed in
`wifi-transport/native-1/`: BAR0 64 KiB, BAR2 16 MiB, exact restoration and
unchanged group controls. Version 4 registers still requires a matching kernel
grant, independent review and its own physical gate. CPU tests and static
linking do not establish actual chip identity or radio support.
Primary register/sequence provenance is `UPSTREAM.json`, Linux/Aurora
`fc0a069587a6588426d9d9a87b6ad45389ef629d`, `pcie-apple.c`; standard bridge
field masks and the latency-preserving single-dword bus write are from
`include/uapi/linux/pci_regs.h` and `drivers/pci/probe.c` at the same pin.
