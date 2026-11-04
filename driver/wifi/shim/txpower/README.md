# RTL8822C RFE5 power adapter

`generate.py OUTPUT.c` selects complete unchanged function bodies from the
vendored Linux rtw88 source at commit `5619b098e2fbf3a23bf13d91897056a1fe238c6d`.
It selects PGtype0 and power-limit type5 arrays, PHY power table parsing and
normalization, efuse-based index calculation, DPD reduction, default SAR query,
regulatory alternatives, and the RTL8822C reference/difference writer.
The bridge records the writer's 32 masked writes without accessing hardware.

`txpower::calculate` uses explicit US/RFE5/two-path/20MHz/channel48 support.
Other configurations, conflicting programmed countries, missing factory bases,
negative arithmetic and unrepresentable TXAGC differences are rejected. The
erased country on the captured Deck is accepted only with that explicit US
configuration. The 26,032-byte full PHY workspace is allocated on the heap.
Thermal remnants stay zero before tracking; Linux's unchanged no-SAR default
returns index127. Gain-index units have factor2 and are not an EIRP measurement.

`Plan::rate` reports the base, PG offset, normalized FCC bound, thermal remnant,
SAR bound, DPD reduction and requested per-path index. `Plan::applied_index`
accounts for the shared A/B difference minimum. `Plan::writes` exposes exact
reference and packed-difference masks/values for independent readback.

`txpower::apply` requires caller-owned serialization, calibrated radio/channel
state and paused, empty TX queues. It writes the validated TXAGC register
whitelist, reads reference registers directly and verifies each difference
through the rate report at1c7c/2de8, restoring that selector afterward. It
does not pause/enable queues, set a channel, touch firmware/DMA or submit a
frame. On partial failure the caller must keep TX disabled.

Host validation against the actual boot59 efuse capture is archived privately
in `results/deck-20261104/wifi-txpower-host-plan.json`: all88 active per-path
rates respect their calculated bounds; MCS7 references80/82, 6Mbps indices80/82
and54Mbps indices84/86. No hardware power programming or transmission has been
performed by this adapter's author. Boot63 showed that directly reading the3a00
write aperture returns0; that attempt failed and is not hardware acceptance.
Serialized verification through the report selector passed in
`results/deck-20261104/boot65/native-after-dock-log.txt`: all32 writes matched,
168 packets/168 beacons/zero rejected, clean shutdown/exit0. All RF transmit
queues remained paused; this is power-register acceptance, not station TX or
an EIRP measurement.
