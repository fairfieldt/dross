# RTL8822C calibration adapter

`generate.py OUTPUT.c` selects unchanged GAPK, firmware IQK and DPK source
from the vendored rtw88 commit `5619b098e2fbf3a23bf13d91897056a1fe238c6d`.
The complete contiguous GAPK/DPK segments retain their state tables and local
backup/restore logic. The generated unit includes the three unchanged DPK
configuration arrays, LTE coexistence access and firmware packet constructors.
New byte-identical inputs are `coex.c`, `fw.c`, `fw.h` and `util.c`; their
checksums are appended to `linux/SHA256SUMS`.

`rfk::calibrate(io, logical, config, deadline)` requires the existing complete
radio/RFK-table initialization and H2C startup, captured logical efuse, cut3,
RFE5, two paths and channel48. The RF channel registers must already report
5GHz/20MHz/channel48, and all TX queues must be paused with TXPAUSE=FF.
The helper owns no RF transmit queue. The native state/tables are allocated
on the heap, including DPK-power state established by prior RFK-table loading.

The callback bridge bounds every register, delay, firmware packet and mailbox
operation. It admits only the IQK H2C packet and Wi-Fi calibration mailbox,
and rejects writes that would unpause any TX queue. The complete unchanged
graph preserves its Bluetooth handshake, grant handling and register backups.
Success requires captured GAPK gains, acknowledged IQK, both valid DPK paths,
zero warnings/timeouts and TXPAUSE=FF. Progress IDs101/102 mark entry/success.

Any timeout or transport failure latches an error and stops further calibration
I/O. A partial calibration is quarantined; cleanup is not claimed after a
deadline. The native caller must keep TX paused and power WLAN off using its
independent shutdown deadline. `Failure` includes the error and diagnostics.
Diagnostic bandwidth3 means the RF register's20MHz encoding; band2 means5GHz.

Host tests exercise invalid/precondition rejection, a stalled unchanged
calibration graph reaching its total deadline without opening RF queues,
firmware callback validation and no further writes after an error. Host and
native-none builds pass. Serialized calibration passed in
`results/deck-20261104/boot68/native-final-log.txt` using frozen binary da1bfdaa:
179914us, no errors, captured gains and both DPK paths valid, post-calibration
gain readback verified, queues paused and clean shutdown. Only3 beacons
were drained immediately after calibration in that RFK-only test. Normal
station RX/TX and WPA2 subsequently passed boot71, and Wi-Fi-only OETH
bidirectional SSH data passed boot72; those milestones are recorded in the
parent README/provenance. No hardware was operated by this helper's author.
