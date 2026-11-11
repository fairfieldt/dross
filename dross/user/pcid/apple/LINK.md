# J413 cold PCIe link gate

`apple-pcie-link` is a trusted, one-epoch Wi-Fi/Bluetooth group sequencer. It
does not provide a second Wi-Fi API. WFCT control and OETH data remain the
application interfaces; neither is admitted by this link gate.

The native AArch64/none entry accepts only private `hardware`, `pmgr`, `pinctrl`
and `radio` channels, plus an optional `ready` channel. It consumes the fixed
`j413-pcie-cold-link-v1` kernel capsule. The two writable Physical resources are
port0 `0x681000000` and RC PHY0 `0x680084000`, each 4 KiB with rights `0x13`
(READ|WRITE|TRANSFER). The three ECAM pages remain READ-only (`0x31`). The
client checks actual Resource and derived Memory type, base, span and rights;
all five EXEC map attempts and the three RO-page WRITE map attempts must fail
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
source clock-gating policy and one LTSSM START. The source bounds are 50 ms per
refclk acknowledgment, at least 100 ms powered/reset hold, 100 ms after PERST
deassertion, 250 ms READY and 500 ms link training, within one 2 s deadline.
The compiled C/Rust vector gate checks all action addresses/masks plus PHY
geometry/timing against pinned upstream definitions.
One sticky monotonic history spans reads, owner calls and waits. The native
RMW boundary checks that same history after the source read, immediately before
the store and after readback. Expired or regressed history cannot be rebased.
Known source-used control bits must latch and remain preserved; ACK/unknown
bits may change, and LTSSM START has no assumed readback lifetime.

Successful training permits the existing read-only inventory, guarded again
before every config word. Readiness requires both expected functions with BME
off. An unnumbered root bus produces the actual raw header and a retained
refusal; no ECAM write is available. BAR values are reported without sizing,
relocation or mapping. There is no requester-route, MSI, BME, DART, firmware,
RF, chip/OTP or DMA operation in this increment.

A possibly effective request/store marks the group retained before execution.
Loss, timeout, unexpected readback and success never imply quiescent teardown.
The carrier stays resident, holding its MMIO and group state, until the bounded
external watchdog resets the epoch. Private clients may close a lost transport;
the sole mechanism owners retain physical state independently. A physical run
requires qualified frozen owner/kernel artifacts, the caller's own hallow gpuq
lease and observed installed-m1n1 recovery before release.

CPU qualification is under `results/apple-m2/20261110-preflight/wifi-link/`;
the earlier read-only actual LinkDown observation is in `wifi-hw/native-1/`.
CPU tests and static linking do not establish physical link or radio support.
Primary register/sequence provenance is `UPSTREAM.json`, Linux/Aurora
`fc0a069587a6588426d9d9a87b6ad45389ef629d`, `pcie-apple.c`.
