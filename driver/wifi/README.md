# Steam Deck LCD Wi-Fi

`deck-wifi` owns the RTL8822CE (`10ec:c822`) through native `pcid`. This workspace
is isolated from `driver/Cargo.toml`. It currently provides bounded identification,
MAC power sequencing, physical/logical calibration efuse, 3081 firmware DMA
upload and a passive beacon receiver built from unchanged Linux chip routines.
H2C startup and factory/regulatory TX gain programming are physically validated.
Legacy station association, WPA2-PSK/CCMP and OETH now pass on hardware.
Boot71 completed authentication/association on the first attempt (AID9),
authorized the controlled port and continued receiving for3 seconds, then
shut down cleanly. Boot72 used Wi-Fi as the only OETH provider and passed an
exact8MiB SSH upload and download: both SHA256 values were
`93758ea96f6bef330216e41ea270ddb0a1a83d257a69d4b7e8439501866b16a9`,
with28.096 seconds combined transfer time. Evidence is in
`results/deck-20261104/boot71/native-latest-log.txt` and
`results/deck-20261104/boot72/{native-latest-log.txt,wifi-data-proof.json}`.
The accepted data binary is frozen as `station-2e4ddd83`. Boot76 also passed
sole-endpoint EOF with `oeth-eof-40dcf036`: the live port reported factory MAC
`90:e8:68:74:c4:8d`, delivered all8 queued frames (1141 bytes), detected peer
closure, powered the MAC off and released PCI ownership. Evidence is
`results/deck-20261104/boot76/native-latest-log.txt`.

Boot109 also accepts the current retained private owner: cold8MiB exact echo
in each direction, complete disconnect/MAC-DMA-IRQ-BME stop, exact Paused
replay, full reinitialization/fresh WPA2 association, exact Running replay and
another8MiB exact echo in each direction. The original DMA/OETH backing stayed
owned. The final power-channel EOF detached cleanly while the factory stayed
alive. This is an S0 stop/rejoin test; it does not prove system S3, WoWLAN,
retained association or TCP continuity. See [POWER.md](POWER.md) and
`results/deck-20261104/boot109/acceptance.json`. Boot111 separately accepts
the same driver without the private power endpoint: both exact data phases,
final TCP close, sole-factory EOF, MAC shutdown, driver exit0 and PCI release.
Canonical Wi-Fi ONET/desktop wiring and system S3 remain separate targets.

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
| `rfk` | Run the accepted gain plan, unchanged Linux GAPK/IQK/DPK with a20-second deadline, verify both calibrated paths, reapply/verify gain limits, then receive beacons2 seconds. All host RF queues remain paused. Requires `%wifi-country=US`. Calibration passed in boot68; normal station RX/TX passed in boots71/72. |
| `station` | Select a matching WPA2-CCMP AP from the private capability, calibrate, then authenticate/associate and run RSN. With `@ethernet`, serve OETH until the channel closes; without it, receive3 seconds after authorization and shut down. Active RF transmission; WPA2 passed boot71 and bidirectional SSH data passed boot72. |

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
the complete unchanged Linux GAPK/IQK/DPK pre-TX calibration graph runs and must
succeed. The complete calibration graph passed boot68 in179914us with
zero warnings/poll failures, IQK completion, valid GAPK gains and both DPK paths.
Only3 beacons reached the host in that RFK-only test; normal station RX/TX
and WPA2 passed boot71, then Wi-Fi-only OETH data passed boot72. Calibration failure quarantines the session and powers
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

## Desktop image

Boot111 accepts the current no-power driver using native-only Wi-Fi and wired
debug ONET. The canonical single-Wi-Fi-ONET desktop image still needs separate
acceptance. Add `--wifi-credentials /path/to/private/wifi.credentials` to the canonical
`dross/deck/build-desktop.py` command. Put `rtw8822c_fw.bin` in its existing
`--firmware` directory. The prepacked DWFI file must be private and must select
US/channel48; the builder rejects other configurations. Use `--address` and
`--gateway` reserved for the Deck Wi-Fi MAC, not the dock MAC.

This switches the single OETH port from dock USB to Wi-Fi; both USB controllers
continue supplying input. The driver advertises its MAC with link down before
calibration, then announces link up after WPA2 authorization. The builder uses
`dross/target/deck-desktop-wifi-private` with mode0700, isolated Cargo outputs,
mode0600 secret containers, and credential/EFI manifest hashes redacted. The
Ethernet build remains the default when no credential file is supplied.

## Receive and lifecycle diagnostics

Boot71's aggregate97 rejected packets is not a MIC-failure count: it includes
all descriptor errors and software policy drops, including other BSSIDs and
unsupported headers. The receive policy deliberately admits multicast/broadcast
from other BSSIDs. New counters distinguish descriptor, header, peer, CCMP format,
missing key, replay, CCMP integrity, LLC, plaintext, closed port and EAPOL drops;
they retain no packet contents, keys or packet numbers. OETH reports frame/byte
counts, backpressure drops and EOF separately. These counters are additional
diagnostics, not retroactive classification of boot71 traffic. Boot76 classified
all56 drops as peer/BSSID policy, with zero replay or integrity failures; all8
queued Ethernet frames were delivered without backpressure.

For an ordinary station without the private power handle, closing the final
OETH peer erases RSN key/timer state, pauses TX, blocks bus
mastering before freeing DMA and powers the WLAN MAC off. Pairwise rekey pauses
bounded Ethernet backlog and has a10-second deadline; group rekey and replay/
key-reinstallation handling use the upstream state machine. Hardware EOF passed
boot76; an actual AP-initiated rekey remains untested. Ordinary init
channel endpoints transfer ownership; `@+channel` retains a duplicate and can
therefore delay EOF until that duplicate is closed.


For a sole-endpoint EOF test, give a fresh channel to the driver and the
`wifi-portcheck` native fixture, using ordinary transferred endpoints:

```text
channel wifi-eof
native deck-wifi @wifi-eof=ethernet @module/rtw8822c_fw.bin=file/rtw8822c_fw.bin @module/wifi.credentials=wifi/credentials %wifi-mode=station %wifi-country=US %wifi-channel=48
native-check wifi-portcheck 0 @wifi-eof=ethernet
```

Keep any wired debug netd on a separate channel. The fixture opens no PCI device
and emits no Ethernet frames: it checks Info MAC/MTU/link ordering, waits for
authorization, drains3 seconds, then explicitly closes its sole port endpoint.
Require `OETH stopped, peer_closed=true`, key/queue cleanup, MAC power-off, PCI
release and exit0 from the driver. Kernel CHANNEL_WRITE moves attachments out
of init's handle table; SPAWN also moves the bootstrap endpoint. Ordinary init
launches therefore retain no endpoint duplicate after successful transfer.
The fixture is an explicit lifecycle test, not a runtime Wi-Fi option.

The optional private retained power owner is described in [POWER.md](POWER.md).
It disconnects and powers the radio off while keeping the original PCI/DMA/OETH
capabilities, then reinitializes and completes a fresh WPA2 association on
Resume. The private credential owner is retained only for that explicit rejoin
path. Boot109 accepts this private S0 lifecycle and new data afterward.
Canonical images do not receive the private power endpoint. Boot111 accepts
the current ordinary branch's data/EOF cleanup with `wifi-datacheck`; final
TCP close is acknowledged before the sole factory is dropped, and init requires
both driver exit0 and the distinct data acknowledgement. Coordinator
integration, canonical desktop wiring and actual system S3 remain separate work;
[SOURCEPLAN.md](SOURCEPLAN.md)
records those next boundaries.
