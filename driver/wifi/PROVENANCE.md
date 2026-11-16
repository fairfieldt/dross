# RTL8822CE native bring-up

Hardware register definitions, PCIe power sequences, efuse record layout and
3081 firmware layout are translated from the Linux rtw88 driver:

- Upstream: https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git
- Source commit: `5619b098e2fbf3a23bf13d91897056a1fe238c6d`
- Paths: `drivers/net/wireless/realtek/rtw88/{mac.c,efuse.c,fw.h,reg.h,pci.h,coex.c,rtw8822c.c,rtw8822c.h}`.
- Original copyright: 2018–2019 Realtek Corporation.
- Original SPDX: `GPL-2.0 OR BSD-3-Clause`; this translation uses the BSD-3-Clause option.

Changes: Rust translation of the PCIe-only power entries and bounded register
operations; strict checked firmware/efuse parsing; no Linux kernel API layer.
The BB/RF remain in reset during probe/efuse/firmware diagnostics; the passive
receiver enables them. Station MLME and security integration is separate from
the accepted passive milestones below.

Firmware is a separate Realtek binary under linux-firmware's
`LICENCE.rtlwifi_firmware.txt`, not BSD source. It is supplied as a read-only
bootstrap memory object rather than committed or built into this binary.


## Unchanged radio source import

`linux/` contains byte-identical upstream `rtw8822c.c`, `rtw8822c.h`,
`rtw8822c_table.c`, `reg.h`, `bf.h`, `mac.c`, `mac.h`, `main.h` and `phy.c`
from the commit above. [SHA256SUMS](linux/SHA256SUMS) records every input.
The independent TX power subgraph additionally imports unchanged `phy.h`,
`regd.c`, `regd.h`, `sar.c` and `sar.h` from the same commit. The RFK helper
additionally imports unchanged `coex.c`, `fw.c`, `fw.h` and `util.c`. The descriptor
oracle additionally imports unchanged `tx.c` and `tx.h`.
All imported files offer the BSD-3-Clause license option. No modified Linux
hardware source file is used.

`shim/generate.py` extracts complete function/array bodies, unchanged, into a
freestanding C translation unit. It retains source line directives. The build
uses 50 RTL8822C chip functions (complete DACK/X2/thermal/power/PA trim, MAC,
channel and antenna path setup), nine generic MAC/FIFO routines, the unchanged
PHY table matcher/parser and four configuration callbacks, the MAC, BB,
AGC, RF A/B and calibration initialization arrays, and upstream page/queue tables.

`shim/bridge.h` supplies the small device state used by those routines.
`shim/helpers.h` maps register access, masked access, RF direct/SIPI access,
bounded polling/delay and backup restoration to native callbacks. Immutable trim
reads reuse the exact 512-byte physical efuse image acquired before RF power-on.
The radio boundary does not emulate Linux scheduling or mac80211. Security
uses the separate unchanged hostap source described below.

`shim/entry.c` selects the upstream table interpreter/callbacks and implements
the native receiver initialization order. Cut/package/PCIe/RFE matching runs in
the unchanged upstream `check_positive` and `rtw_parse_tbl_phy_cond` routines. It performs generic MAC/FIFO setup, chip MAC
setup, BB/AGC/RF/RFK loading, crystal/path programming, full upstream RF init and
20 MHz channel setup. Dynamic DIG/CFO/adaptivity tracking and beamforming are not implemented. TX
power programming uses the independent unchanged PHY/PG/limit/SAR subgraph. `coex.rs` provides the bounded Linux antenna path/grant
settings for passive RX with snapshot/restoration; full runtime Wi-Fi/Bluetooth
coexistence policy is not implemented.
This stage never submits an over-the-air TX packet. Before BB/RF enable and after
calibration it pauses TX queues and admits only beacon/probe
response management frames. Its receive ring remains within the PCI function's
DMA domain until bus mastering is blocked and MAC power is removed.
The MAC core remains at upstream `MAC_TRX_ENABLE`: disabling MACTXEN also
prevented host RX on the physical RTL8822CE, despite valid PHY CRC counters.

The native `beacons` command passed serialized physical validation in
`results/deck-20261104/boot59/native-log-late.txt`: 177 packets / 177 beacons /
zero rejected over two seconds on channel48, with clean shutdown and exit0.
The accepted binary hash is recorded in README.md. The unused diagnostic
fallback filter phase was removed after this first-phase result; no expanded
filter or candidate option remains. Subsequent station/data acceptance is recorded below.

The C build zero-initializes automatic variables. In particular, upstream DACK
sampling may exhaust its bounded retry count with an incompletely filled local
sample vector; zero initialization keeps that path deterministic. Hardware access
still stops at the native total deadline, and nonfatal upstream calibration
errors are counted in the diagnostic log.

TX gain verification uses the RTL8822C rate-report register interface:
selector1c7c bits30:24, enable bit23, and signed7-bit report2de8.
This interface is corroborated by Realtek's published
[PHY API](https://github.com/chewitt/RTL8822CS/blob/60cd82134d63aa9436b43c42933a86d6e5a191ba/hal/phydm/rtl8822c/phydm_hal_api8822c.c).
The Rust adapter saves/restores the selector and verifies all four entries
from each packed difference write. Direct aperture reads returned0 in
`results/deck-20261104/boot63/native-checkpoint-log.txt`; that failed candidate
readback was replaced with report-based verification.

## Station security source

`../supplicant/vendor/hostap2.12` (shared with the Wi-Fi supplicant crate, `driver/supplicant`) contains selected unchanged source/header files from
the official [wpa_supplicant2.12 archive](https://w1.fi/releases/wpa_supplicant-2.12.tar.gz),
released2026-08-07. Archive SHA256:
`08e23937e16d0155e55cab2b51f51fbe10d80a1aa91c4e15442645059b737ef6`.
The selected BSD-licensed source is the RSN supplicant, PMKSA cache, WPA IE
handling, common helpers and internal AES/SHA/HMAC/PBKDF2, together with the
unchanged BSD [wlantest CCMP routines](https://w1.fi/cgit/hostap/plain/wlantest/ccmp.c?h=hostap_2_12)
from tag `hostap_2_12`. The upstream license is in `README.upstream`; every
imported input is recorded in `vendor/hostap2.12/SHA256SUMS`.

`../supplicant/vendor/nanoprintf/nanoprintf.h` is unchanged from upstream commit
`bebaecbeaf430e36a2d30d31a2fed4e098388c93`, SHA256
`e9c82abd6a9448745ba38cd1aa02fb9d71430ef13d35d9384c54fc1a9f88a86d`.
Its 0BSD license option is selected. It provides bounded integer/string
formatting for the freestanding OS adapter; stdout/key debug is disabled.
Floating-point and printf write-back formats are excluded.


## Accepted TX gain and RSN boundaries

`shim/txpower/generate.py` selects unchanged PHY power parsing, PGtype0,
limit type5, efuse index arithmetic, DPD reduction, regulatory/SAR queries and
the RTL8822C reference/difference writer. Its heap workspace records32 writes
without I/O; `txpower.rs` validates the explicit US/RFE5/two-path/channel48/20MHz
configuration before applying them. Gain indices use half-dB steps, but are
not an EIRP measurement. Boot65 verified all32 writes against the actual card
using the rate-report interface;6Mbps indices80/82 and54Mbps84/86 matched the
captured efuse calculation. All RF queues remained paused,168 beacons validated
and shutdown exited0. Evidence: `results/deck-20261104/boot65/native-after-dock-log.txt`.

`../supplicant/shim/entry.c` configures only RSN/PSK/CCMP and bridges the unchanged hostap
RSN state machine. Native OS callbacks provide kernel random bytes, clocks,
bounded timers and erased-on-free allocation. `rsn_keys.rs` supplies the driver
key lifecycle and packet-number/replay rules around unchanged hostap CCMP
functions. The host-only authenticator fixture uses those unchanged routines to
test the complete handshake and encrypted unicast/group frames; it is excluded
from the native binary. Native boot65 separately validated its platform hooks
and M1–M2 path with a public test fixture and closed controlled port.

`shim/tx/generate.py` is a host-only independent oracle from the complete
unchanged `rtw_tx_fill_tx_desc` body and upstream masks. `tx.rs` is compared
byte-for-byte against it for bounded legacy management/data frames, fixed6Mbps,
20MHz, no aggregation/hardware encryption, and hardware sequence counter0.
The native DMA-ring/MLME/OETH modules do not link the oracle or authenticator.
The management TX pause bits are corroborated by the kernel's published
[Realtek register definitions](https://kernel.googlesource.com/pub/scm/linux/kernel/git/gregkh/tty/+/7d3bf613e99abbd96ac7b90ee3694a246c975021/drivers/staging/rtlwifi/halmac/halmac_bit2.h):
TXPAUSE bit7 combines beacon/high/management stop and bit4 stops management;
bit6 stops beacons. Station transmission leaves every queue except management paused and retains
software CCMP. Pre-TX RF calibration gates the real station/data path accepted
in boots71/72 below.


## Pre-TX calibration graph

`shim/rfk/generate.py` selects the complete unchanged RTL8822C calibration
subgraph: RFK power save, GAPK, firmware IQK and DPK, including the DPK arrays,
Bluetooth handshake, indirect coexistence operations and exact IQK/RFK firmware
command constructors. A separate heap workspace holds the original calibration
state and uses actual logical efuse power-tracking mode. `rfk.rs` validates the
Deck cutD/RFE5/two-path/channel48 configuration and restricts the firmware
callbacks to the upstream IQK packet and RFK mailbox contents. The native
transport assigns packet sequence numbers centrally and follows the upstream
four-mailbox extension-before-low-word protocol.

Every register, delay and firmware callback shares an absolute deadline.
A failed callback latches an error and stops subsequent calibration I/O. Host
checks cover expired deadlines, unsafe configuration, unpaused entry, bounded
failure, exact command validation and attempted queue unpause. Success requires
IQK completion, captured gains, both DPK paths, expected band/channel/bandwidth,
no poll/calibration errors and TXPAUSEff. Every failure quarantines the session;
the native caller keeps queues paused and uses a separate power-off deadline.
The exact frozen `rfk-da1bfdaa` binary passed serialized calibration in
`results/deck-20261104/boot68/native-final-log.txt`:179914us, zero warnings/poll
failures, no Bluetooth timeout, captured GAPK gains and both DPK paths valid.
Post-calibration TX gain readback also passed and all host RF queues remained
paused. Three packets were drained immediately after calibration;
no continued host RX was seen in the remaining two-second window. Clean MAC power-off and PCI release exited0. Normal station RX/TX and WPA2
subsequently passed boot71; Wi-Fi-only OETH traffic passed boot72.


## Accepted station and data path

The separate private PM attempt boot100 reached cold authorization but timed
out accepting its first TCP peer. It did not execute Pause or Resume and does
not invalidate the ordinary station/data acceptance below. The follow-up
bounded ARP diagnostics use the Ethernet/IPv4 field order and network-byte-order
opcodes from [RFC826](https://www.rfc-editor.org/rfc/rfc826.html). They only
observe existing packets and successful channel/TX submissions; they do not
change filtering, queues, crypto, radio programming or PM sequencing. See
`POWER.md` for the diagnostic results and subsequent109 acceptance limits.

Frozen native binary `station-2e4ddd83` (SHA256
`2e4ddd835b4cabd39f347be27a6e2af42be20bd9f6915e499319e3fd73368024`)
passed Open System authentication, association AID9 and the real WPA2 four-way
handshake in `results/deck-20261104/boot71/native-latest-log.txt`. Its3-second
postauthorization interval processed112 data-type MPDUs and2 transmitted RSN
frames, followed by clean MAC shutdown/PCI release. The aggregate97 rejection
count combines untrusted descriptor and protocol-policy failures; the archive
does not support interpreting it as97 CCMP integrity failures.

The exact same binary passed bidirectional8MiB SSH transfer through OETH/netd
with USB Ethernet capabilities absent in boot72. Upload/download exited0 and
matched SHA256 `93758ea96f6bef330216e41ea270ddb0a1a83d257a69d4b7e8439501866b16a9`.
Combined elapsed time was28.095822792s; source/init wiring and runtime station
logs establish Wi-Fi as the only port. Host ARP inspection returned no cached
entry and is not claimed as MAC proof. Evidence:
`results/deck-20261104/boot72/wifi-data-proof.json` and `native-latest-log.txt`.

Additional RX drop categories distinguish MAC/header policy, replay and CCMP
integrity from upstream EAPOL rejection. OETH counters expose backpressure and
EOF without logging payloads or keys. The underlying radio/filter/descriptor
configuration is unchanged. Frozen `oeth-eof-40dcf036`
(SHA256 `40dcf0362504f8db3249ed033ae1f891989ed99b6b1ff7fc1e5558a15f419342`)
passed the explicit sole-endpoint lifecycle test in
`results/deck-20261104/boot76/native-latest-log.txt`. The fixture verified live
factory MAC `90:e8:68:74:c4:8d`, MTU1500 and down/up ordering, drained8 frames
(1141 bytes), closed its sole endpoint and exited0. The driver reported
`peer_closed=true`,8 queued and8 delivered frames, no backpressure,56 peer-policy
drops, zero integrity/replay drops, then clean MAC power-off and PCI release.
This classifies boot76 only; it does not retrospectively classify boot71.
Live AP rekey hardware acceptance remains pending. Canonical image packaging keeps the credential module and its
EFI container private, omits their hashes/lengths from manifests, and confines
credential-derived Cargo output to that private build directory.
# Retained private power references

The new private endpoint follows Linux's non-WoW disconnect/stop/reconfigure
path. It does not port WoW firmware or restore an association. The primary
reference remains Linux `5619b098e2fbf3a23bf13d91897056a1fe238c6d`:

| Source | SHA-256 |
|---|---|
| `net/mac80211/pm.c` | `5230f94f0c827082fe168441a858e5687ec11b1a6979894dad086767a862caca` |
| `net/mac80211/util.c` | `bffd2b03bcc6ee4821c5543a785a66312e7b7e8443ba7c2f9c98cab1c44aa610` |
| `net/mac80211/mlme.c` | `22b40a32df71a0612512665d1b41c956f6160c481cbe223db202df79c6e123f6` |
| `drivers/net/wireless/realtek/rtw88/pci.c` | `07ded8141cc52892df330b6185a39f64f849ad87dd5a4b174a72f4e045e43f7e` |
| `drivers/net/wireless/realtek/rtw88/wow.c` | `d7607ff5050e359b6508a9776413353ed06a5492a37cd24f22385bec4411bf8b` |
| `drivers/net/wireless/realtek/rtw88/mac.c` | `ec8a96ef305231f15af22bc94ad5708e0daf3bfb3ff470ec96757913e2be59f6` |

`__ieee80211_suspend` stops/flushes queues, disconnects non-WoW interfaces and
stops the device; resume uses `ieee80211_reconfig` to restart hardware.
`ieee80211_mgd_quiesce` supplies station-leaving deauthentication semantics.
`rtw_core_stop`/`rtw_power_off` stop HCI then power off the MAC. The RFE5 PCI PM
callbacks add no RFE6 CLKREQ quirk. `rtw_pci_setup`/`rtw_pci_reset_buf_desc`
reprogram existing ring bases/indices; the native owner reuses its allocations.

The narrow engine primitives in `rtw_wow_bb_stop`, `rtw_wow_rx_dma_stop/start`
define management FIFO empty, TXPAUSE, RX release and RXDMA_IDLE. Reusing these
register definitions for a full shutdown/reinitialize does not enable WoW.
`rtw_mac_power_switch` identifies MAC-off by CR=ea. Fresh radio/RFK/power/join
uses the already imported/translated paths described below. No Linux GPL body
is copied into the new Rust protocol/owner; `POWER.md` records the complete
boundary. Boot109 accepted that private S0 boundary; boot113 additionally accepted
the integrated ACPI-abort coordinator graph. System S3 remains unaccepted.

The station-leaving frame uses Linux's `IEEE80211_STYPE_DEAUTH=0x00c0` and
`WLAN_REASON_DEAUTH_LEAVING=3` definitions from `include/linux/ieee80211.h`.
Native108 exposed a missing descriptor-admission case after its exact cold
data proof. The109 fix changes only that admission rule: actual26-byte
`Peer::deauthentication` output must be unprotected/flags-zero, reason3, with
valid unicast station/AP addresses and matching BSSID. The descriptor bytes
still match the unchanged `rtw_tx_fill_tx_desc` oracle. Tests reject truncated
or extended frames, unsupported flags/reasons, fragments, malformed addresses
and invalid DMA bounds. No radio or encryption policy changed.

Frozen driver SHA256
`653c07618b5850bc4f1955dc3536a27b93754c6cb530687188c2340cca7641ff`
passed all46 Rust host tests and the ABI59 native release build. Guest source
archive SHA256 is
`276443aa9131cfefff3fdf74956f5bfd6a1ca26e34b0f003787fcd9a9c06ce45`.
Every other bundle module was byte-identical to105/108. Boot109 verified both
exact8MiB-per-direction TCP phases, the closed-connection barrier, full
Paused/BME-off proof, fresh WPA2 authorization and exact replay replies,
healthy Running control EOF and retained DMA/OETH/factory ownership.
`results/deck-20261104/boot109/acceptance.json` and `POWER.md` give the full
limits and host/native evidence. This is S0 stop/rejoin acceptance, not S3,
WoWLAN, retained association, TCP continuity or current canonical no-power
acceptance. No private credential or enclosing-image hash is published.

Boot111 separately accepts the ordinary no-power branch with that unchanged
driver. Fixture `wifi-datacheck` SHA256
`982a7627c99749f5b7ff0822dd1a84353cd0eefa75de5d90fda4d932efe361ed`
reuses the accepted data header/pattern/EOF and closed-barrier protocol while
making no WIP1 calls. Its final INFO/OBSERVE wait relies on netd
`Connection::refresh` mapping engine `readiness.hangup` to PEER_CLOSED;
the engine requires `TcpSocketState::Close`. This is the proof needed before
dropping the final native factory and allowing netd to close OETH. No driver,
netd, radio, crypto or host-client policy changed.

Guest source archive SHA256 is
`82b30421c7a9f667f25977a48e4004ad12076a4a1ddef8d2aea3d45c5fe41a5a`.
The new controller's readiness/ownership/failure tests pass, as do seven init
endpoint/deadlock/ACK checks and its native ABI59 build. Physical111 required
both exact8MiB-per-direction phases, host SHA/EOF, acknowledged final TCP
closure, sole-factory EOF, MAC-off, driver exit0, PCI release and the distinct
data acknowledgement. `results/deck-20261104/boot111/acceptance.json` archives
the complete boundary. Canonical single-Wi-Fi-ONET desktop wiring and actual
system S3 remain unaccepted.

Boot113 accepts the optional system coordinator with Wi-Fi in `acpi-abort`.
The native coordinator is SHA256
`1548f4895ad6d28950320e11b5e75f12363e9f42f117a1e771c09403cb1c06fe`;
the separate WIP-free `wifi-system-datacheck` witness is
`a943cc420c31684061129fc42ef4466d931b1703442261b0b5df8e0a1f3a3e95`.
It preserves the accepted driver653c, netdfa9c and boot110 module identities
except documented init/coordinator/netd replacement and Wi-Fi additions.
Source archive SHA256 is
`d326f4516f7e4a41e8ab98740a3e54ca00765fe99de0f84a90a175a2f090e71c`.
Fourteen coordinator tests, three data-controller tests, eight private init
wiring tests and both native ABI59 builds passed before the run.

Evidence in `results/deck-20261104/boot113/acceptance.json` and `host-proof/`
records host job `9789298207214cd58f911d43534ceac8`, exit0, exact SHA/EOF for
both8MiB-per-direction phases and the explicit closed-TCP barrier. Native
proofs establish Paused, firmware abort and wired USB restoration before fresh
WPA2/Running, exact complete-graph ACK, healthy control EOF, post-data ACK and
retained factory. The same Vulkan client and later window checks passed;
post-graph wired1MiB data matched. `recovery-evidence.txt` verifies stock
SteamOS return, noBootNext and unchanged BootOrder. No kernel preflight, PCI
freeze/restore, sleep entry, WoW or retained association/TCP claim is made.
