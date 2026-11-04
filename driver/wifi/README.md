# Steam Deck LCD Wi-Fi

`deck-wifi` owns the RTL8822CE (`10ec:c822`) through native `pcid`. This workspace
is isolated from `driver/Cargo.toml`. It currently provides bounded identification,
MAC power sequencing, physical/logical calibration efuse, 3081 firmware DMA
upload and a passive beacon receiver built from unchanged Linux chip routines.
H2C startup and factory/regulatory TX gain programming are physically validated.
The station management, WPA2 and Ethernet path is being integrated; it has not
yet joined an access point on hardware.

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
| `beacons` | Upload firmware, read calibration, install a64-entry RX ring, run upstream MAC/BB/AGC/RF setup and bounded DACK/trims, receive beacons for2 seconds, then stop DMA and power off. |
| `commands` | Run the passive path and send upstream GeneralInfo/PHYDM H2C startup packets; no RF transmission. Physically passed in boot61 with176 validated beacons. |
| `txpower` | Run startup commands, calculate explicit US/RFE5/two-path/20MHz/channel48 gain limits and verify all32 writes through the TXAGC rate report; all RF queues stay paused. Requires `%wifi-country=US`. Physically passed in boot65 with168 validated beacons. |
| `rsn-check` | CPU-only native entropy/allocation/timer/PBKDF2/M1–M2 test. Does not open PCI or require firmware/credentials. |
| `rfk` | Run the accepted gain plan, unchanged Linux GAPK/IQK/DPK with a20-second deadline, verify both calibrated paths, reapply/verify gain limits, then receive beacons2 seconds. All host RF queues remain paused. Requires `%wifi-country=US`. Calibration passed in boot68; sustained post-calibration RX awaits station commissioning. |
| `station` | Select a matching WPA2-CCMP AP from the private capability, calibrate, then authenticate/associate and run RSN. With `@ethernet`, serve OETH until the channel closes; without it, receive3 seconds after authorization and shut down. Active RF transmission; hardware commissioning pending. |

Example init lines after adding the binary and firmware to the image's modules:

```text
native deck-wifi %wifi-mode=probe
wait
```

For firmware upload, add `@module/rtw8822c_fw.bin=file/rtw8822c_fw.bin` and change
the mode to `firmware`. `efuse` and `firmware` keep BB/RF in reset.
`beacons` powers the radio and MAC core but leaves every TX queue paused and
empty. `probe`, `efuse`, `firmware`, `beacons`, `commands`, `txpower`, `rfk`
and `rsn-check` never submit a host over-the-air frame. `station` enables its
isolated management queue only after the complete RFK and gain checks pass.
These diagnostic modes do not require credentials. Firmware/efuse work has an eight-second deadline;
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

## Station path

RTL8822CE is a soft-MAC chip. The native driver supplies legacy station MLME,
while selected unchanged hostap2.12 RSN and CCMP routines supply the WPA2-PSK
handshake and software encryption. The host boundary checks malformed EAPOL,
MIC failures, replay, key reinstallation, unicast/group CCMP and disassociation.
It uses kernel entropy, bounded timers and private allocators that erase freed
key storage. Keys/passphrases have no debug formatter and are never logged.
Native `rsn-check` passed the entropy/allocator/timer/PBKDF2/M1–M2 check in
`results/deck-20261104/boot65/native-after-dock-log.txt`, with the controlled
port closed and no device opened.

The single-channel station implementation selects a matching WPA2-CCMP beacon,
requires supported basic OFDM rates and rejects mandatory protected management
frames. It supplies Open System authentication and association, a dedicated
management TX ring at fixed6Mbps, and complete MPDUs to the RSN engine. Only
CCMP-authenticated Ethernet data may reach the existing
[OETH capability](../../dross/unix/ethernet/PROTOCOL.md); both queues are bounded
to32 frames. Dynamic Wi-Fi/Bluetooth policy, roaming, HT/VHT, other channels,
WPA3 and thermal tracking remain separate work. Before host RF transmission,
the remaining unchanged Linux GAPK/IQK/DPK pre-TX calibration graph must run
successfully. The complete calibration graph passed boot68 in179914us with
zero warnings/poll failures, IQK completion, valid GAPK gains and both DPK paths.
Only3 beacons reached the host afterward; sustained RX and the compiled
`station` entrypoint await hardware commissioning. Calibration failure quarantines the session and powers
the WLAN function off; it cannot continue into station transmission.

Credentials use the read-only `wifi/credentials` memory capability, never argv
or init values. `scripts/pack-credentials.py OUTPUT` reads private JSON on stdin
and writes a0600 binary object in a0700 directory without printing credentials.
The `DWFI` header stores version1, secret kind, explicit US/channel48,
SSID/secret byte lengths and optional BSSID, followed by exact SSID/secret
bytes. Kind1 is an8–63-byte passphrase; kind2 is a32-byte PMK from a saved
64-hex PSK. Page-rounded final zero padding is accepted. The driver unmaps and
closes the bootstrap immediately after copying it into an erased-on-drop owner.
Keep configuration and boot images containing this module private and ignored.
