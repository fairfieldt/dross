# Steam Deck LCD Wi-Fi

`deck-wifi` owns the RTL8822CE (`10ec:c822`) through native `pcid`. This workspace
is isolated from `driver/Cargo.toml`. It currently provides bounded identification,
MAC power sequencing, physical/logical calibration efuse, 3081 firmware DMA
upload and a passive beacon receiver built from unchanged Linux chip routines.
Station association and network traffic are not implemented yet.

The Deck captured on 2026-11-04 has Wi-Fi at `03:00.0`, BAR2 `80400000` / 64 KiB.
Do not hard-code this address: the binary finds the PCI vendor/device ID.
The serialized native read-only probe passed in
`results/deck-20261104/boot53/native-log.txt`: sys_cfg `0x0c493d3d`, cut D,
production silicon, two RF paths, D0, and unpowered MAC control `ea`.
The serialized MAC power/efuse cycle also passed in `boot54`: factory MAC
`90:e8:68:74:c4:8d`, RFE5, crystal63 and thermal29/29, followed by power-off.
The serialized firmware upload also passed in `boot55`: all 51 chunks, device
checksums, 3081 ready `c078`, hardware report `19`, matching efuse and clean
power-off. The serialized passive receiver passed in
`results/deck-20261104/boot59/native-log-late.txt`: 177 packets / 177 validated
beacons / zero rejected in two seconds on channel48, upstream calibration
diagnostics0, followed by clean power-off and exit0. The accepted test binary
was SHA256 `2ea990752ec28c6adb29e5af3fb272497e5647248d51f01e6d3b40401dea05d0`.
It used the normal Linux MAC core enable (`CR=ff`) with TX queues paused;
clearing MACTXEN (`CR=bf`) had prevented host RX despite valid PHY CRC frames.

Build and host checks, from the repository root:

```sh
cargo test --manifest-path driver/wifi/Cargo.toml --target-dir target/deck-wifi
cargo run --manifest-path driver/wifi/Cargo.toml --example inspect-firmware --target-dir target/deck-wifi -- PATH/rtw8822c_fw.bin
(cd driver/wifi && cargo build --release --features native --target x86_64-unknown-none --target-dir ../../target/deck-wifi)
```

The native binary is `target/deck-wifi/x86_64-unknown-none/release/deck-wifi`.
Launch it through init with a fresh `pci` channel; bootstrap value `wifi-mode`
selects the operation. `probe` is the default. Supply the Realtek firmware as a
read-only memory handle named `file/rtw8822c_fw.bin` (or `firmware`).

| Mode | Operation |
|---|---|
| `probe` | Read stable identification/control registers; restore PCI command. No DMA allocation, reset or RF access. |
| `efuse` | Block bus mastering, hold BB/RF reset, power MAC, read/decode calibration, power off. |
| `firmware` | Set up an isolated beacon DMA queue, upload firmware through TXRAM and DDMA, verify device checksums/ready status, read calibration, stop DMA, power off. |
| `beacons` | Upload firmware, read calibration, install a 64-entry RX ring, run upstream MAC/BB/AGC/RF setup and bounded calibration, receive beacons for 2 seconds, then stop DMA and power off. |

Example init lines after adding the binary and firmware to the image's modules:

```text
native deck-wifi %wifi-mode=probe
wait
```

For firmware upload, add `@module/rtw8822c_fw.bin=file/rtw8822c_fw.bin` and change
the mode to `firmware`. `efuse` and `firmware` keep BB/RF in reset.
`beacons` powers the radio and MAC core but leaves every TX queue paused and
empty. No mode submits an over-the-air frame.
No credentials are required. Firmware/efuse work has an eight-second deadline;
radio initialization has a separate 15-second deadline; reception takes two
seconds, and power-off has a separate two-second deadline.
A failed mutating operation leaves PCI bus mastering blocked. DMA memory remains
mapped throughout shutdown. Hardware tests must run one at a time.
Set `%wifi-channel=48` (default) to choose
a non-DFS 20 MHz channel for the passive receiver. Native module capabilities
can be page rounded: the parser derives container length and accepts only the
final zero padding, or accepts `%wifi-firmware-size=202600` explicitly.

The captured firmware is 202600 bytes, signature `8822`, version 9.9.15, H2C
format 15, features `1e7`, SHA256
`3deecb31210986d98cdbfb000391e08d602a6eee4ffc883969faa2b907ab03ba`.
Its DMEM, IMEM and EMEM segments, including their checksum suffixes, require 51
chunks. The exact file parsed on the host and uploaded successfully on the physical
Deck in `boot55`.

## Remaining station path

RTL8822CE firmware handles rate control, scanning and power-save work, but it is
not an Ethernet/full-MAC firmware. Linux's rtw88 uses mac80211 for the station
management/data path. Loading its firmware alone cannot provide an OETH link.

The passive receiver now includes native RX rings, unchanged RTL8822C
MAC/BB/AGC/RF/RFK tables, 20 MHz channel/path programming and the upstream
DACK/X2/trim routines. Passive beacon reception passed on the physical Deck.
Next finish runtime coexistence/PHY handling and add management TX/scan
completion. Before transmitting, port efuse/table/regulatory power limits and
verify the selected board/channel configuration.

For security, adapt hostap's existing `wpa_driver_ops` interface and supplicant
state machines, instead of implementing WPA key derivation/handshakes anew.
Its driver boundary includes scan results, authenticate/associate, EAPOL,
key installation and association events. A dross driver must implement the
corresponding MLME/data operations; the supplicant's SME is not a replacement
for all of mac80211. The first useful secure target is WPA2-PSK/CCMP station mode.
Use a private configuration/credential handoff, not init arguments or logs.

Once the controlled port is authorized, bridge only validated Ethernet frames
to the existing [OETH transport](../../dross/unix/ethernet/PROTOCOL.md), preserving
its bounded backpressure. Keep EAPOL and management frames inside Wi-Fi control.
Disassociation/key removal must close the controlled port before announcing a
link-down event; reassociation needs fresh sequence/replay state.

Reusable source references:

- [Linux rtw88](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/tree/drivers/net/wireless/realtek/rtw88) and local provenance in [PROVENANCE.md](PROVENANCE.md).
- [Hostap driver interface](https://w1.fi/wpa_supplicant/devel/driver_8h.html).
- [Hostap SME](https://w1.fi/wpa_supplicant/devel/sme_8c.html).
- [FreeBSD rtw88](https://github.com/freebsd/freebsd-src/blob/main/share/man/man4/rtw88.4) illustrates the alternative of importing a Linux API adapter plus a full net80211 stack; neither layer exists in dross today.
