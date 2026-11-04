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
receiver enables them. A station MLME and security handshake are not yet implemented.

Firmware is a separate Realtek binary under linux-firmware's
`LICENCE.rtlwifi_firmware.txt`, not BSD source. It is supplied as a read-only
bootstrap memory object rather than committed or built into this binary.


## Unchanged radio source import

`linux/` contains byte-identical upstream `rtw8822c.c`, `rtw8822c.h`,
`rtw8822c_table.c`, `reg.h`, `bf.h`, `mac.c`, `mac.h`, `main.h` and `phy.c`
from the commit above. [SHA256SUMS](linux/SHA256SUMS) records every input.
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
No Linux API shim, scheduler, mac80211 or cryptography is linked.

`shim/entry.c` selects the upstream table interpreter/callbacks and implements
the native receiver initialization order. Cut/package/PCIe/RFE matching runs in
the unchanged upstream `check_positive` and `rtw_parse_tbl_phy_cond` routines. It performs generic MAC/FIFO setup, chip MAC
setup, BB/AGC/RF/RFK loading, crystal/path programming, full upstream RF init and
20 MHz channel setup. Dynamic DIG/CFO/adaptivity tracking, beamforming and TX power limit programming
are not implemented. `coex.rs` provides the bounded Linux antenna path/grant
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
filter or candidate option remains. Station association and network traffic
are still separate unfinished work.

The C build zero-initializes automatic variables. In particular, upstream DACK
sampling may exhaust its bounded retry count with an incompletely filled local
sample vector; zero initialization keeps that path deterministic. Hardware access
still stops at the native total deadline, and nonfatal upstream calibration
errors are counted in the diagnostic log.
