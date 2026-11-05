# Private retained touch power endpoint

Optional bootstrap handle `power` gives the trusted system coordinator a
private touch gate. The same input event loop services it only between completed
I2C transfers. Without this handle, the ordinary input path remains enabled.
No public desktop Input message or new general option is introduced.

Requests are exactly16 bytes, with no attached handles:

| Bytes | Meaning |
| --- | --- |
|0..4|`TIP1`|
|4..8|LE u32 opcode:1 Pause,2 Resume|
|8..16|LE u64 nonzero, strictly increasing sequence|

Replies are exactly32 bytes:

| Bytes | Meaning |
| --- | --- |
|0..4|`TIA1`|
|4..8|echoed LE u32 opcode|
|8..16|echoed LE u64 sequence|
|16..20|LE i32 status:0 success, otherwise negative dross error|
|20..24|LE u32 state:0 Running,1 Paused,2 Failed|
|24..32|eight reserved zero bytes|

Malformed, attached, stale, zero-sequence or altered reuse requests do no device
I/O. While healthy, only the newest exact retry returns the identical cached
reply without I/O. An illegal new transition returns Busy/current state. Any
uncertain transfer, idle or transport failure enters terminal Failed. A later
asynchronous failure supersedes cached/queued success with the same echo but
Failed/nonzero status, so an old Running reply cannot authorize progress after
quarantine. Failed never attempts automatic recovery or device I/O.

A clean read-side control EOF in healthy Running with no undelivered reply
detaches only that endpoint and preserves ordinary IRQ input, MMIO/capabilities
and any priority contact release. This permits an ephemeral coordinator to exit
after receiving Resume success; there is no held hardware pause to abandon.
Paused/Failed EOF, any undelivered transition reply or other transport error
quarantines instead. Detachment never wakes a paused device or suppresses an
uncertain operation failure.

Pause is valid only from Running. It discards a partial contact frame and
prepares an up for the followed contact. That up has priority over future input:
if Seat is full, it stays retained across Pause/Resume and no new touch polling
or down can pass it until Seat accepts it. This permits WindowPause to precede
TouchPause without requiring a paused window to drain immediately. A delivered
Pause acknowledgement does not assert that a backpressured up has already been
consumed by the window.

Before and after standard I2C-HID SET_POWER(SLEEP), Pause requires the DesignWare
controller disabled with empty TX/RX FIFOs, TFE set and no activity, master/slave
activity, RX data or master-hold status. Each idle proof is bounded100ms;
existing I2C/disable operations are also bounded100ms. Only then is Paused
acknowledged. All GPIO and controller MMIO polling stops in Paused/Failed;
only cached control and retained Seat message handling remain. Capabilities,
mappings and pending release bytes stay owned by the live process.

Resume is valid only from Paused. It is the coordinator's attestation that
kernel, firmware, MMIO clocks/routing and PCI restoration/thaw are complete.
It checks retained controller type/timing and idle state before sending
SET_POWER(ON), waits60ms, verifies the same HID/report descriptors, refreshes
only advertised Features2/5, clears contact state and proves controller idle.
The exact FTS device has no Linux RESET_ON_RESUME quirk; Linux defaults to
POWER_ON and HID reset_resume contact/mode handling. There is no invented GPIO
sequence, automatic timing reprogramming, forced reset or mode feature write.
Changed/unrestored controller timing refuses and retains Failed ownership.

Coordinator order: optional WindowPause → TouchPause → GPU/USB/PCI freeze;
restore kernel/firmware/PCI+GPU/USB → TouchResume → WindowResume. Do not send
Resume while firmware/MMIO resources remain frozen. A retained Seat up may
finish delivery after WindowResume; input stays ordered behind it.

Host validation:

```sh
cd dross
cargo test -p deck-input --lib --locked --target-dir ../target/deck-input-pm
cargo build -p deck-input --bin deck-input --release --features native \
  --locked --target x86_64-unknown-none --target-dir ../target/deck-input-pm
```

Twenty-eight host tests pass, including exact wire framing/replay, malformed
requests, pre/post-transfer idle failures, failed wake, quarantine superseding
stale success, release ordering and contact/frame reset. Native release builds
pass. Boot86 subsequently accepted the Pause/Sleep/idle and Resume/wake/
descriptor/feature/idle callbacks inside the checked firmware-abort cycle.
Boot87 accepted the corrected coordinator EOF as well. Actual S3 survival
and the requested post-cycle physical input remain separate checks.

Primary references remain pinned in PROVENANCE.md: Linux
`i2c_hid_core_suspend/resume`, `mt_reset_resume` and DesignWare status/idle
handling. The firmware is responsible for restoring controller clocks/timing;
this owner checks that contract and never guesses a replacement configuration.

## Native86 lifecycle evidence

Frozen `touch-power-d1d5b502` passed Pause status0/Paused at61.895s and
Resume status0/Running at65.365s in
`results/deck-20261104/boot86/native-before-controlled-reboot.txt`. The
ephemeral coordinator exited at65.615s, then its read-side EOF quarantined
the old owner at65.619s. No post-cycle finger request was sent. This accepts
the device callbacks, not the old EOF behavior or input after that cycle.

Derived `touch-power-4b2be20f` changes only healthy Running/no-pending-reply
control EOF to detach the endpoint; it does no device I/O and preserves the
ordinary IRQ path, pending release and resources. Paused, Failed and
unacknowledged transitions still quarantine. Twenty-eight tests/native build
pass. Boot87 accepted this derived ELF
(`4b2be20fe1fca0b5573342ba8b02cab6214e8e046e1bc2042f054944ac428188`)
through Pause40.214s, Resume43.718s and clean Running EOF detach43.9696s, with
no quarantine. Evidence is
`results/deck-20261104/boot87/{native-latest-log.txt,native-pm-proof-log.txt}`.
Retained Vulkan, a second window test and exact1MiB Ethernet also passed after
abort. The requested post-cycle finger/input test is still pending at this
checkpoint; no actual S3 entry occurred.

## Native92 complete graph evidence

The same frozen `touch-power-4b2be20f` binary passed Paused at 50.3926s,
POWER_ON/60ms and descriptor/feature verification followed by Running at
54.3006s, and healthy EOF detach at 54.5541s. The coordinator completed the
full checked ACPI-abort graph and init required its success acknowledgement at
54.5516s. This run also accepted the dock keyboard's full leaf reset recovery
and an exact 1 MiB post-cycle Ethernet transfer. Evidence is
`results/deck-20261104/boot92/{native-latest-log.txt,native-pm-proof-log.txt}`
and `ethernet-after-acpi-abort.json`.

No physical finger/key request was made. Post-cycle contact/physical key
delivery and actual S3 remain unverified. Code and fixtures are unchanged from
the frozen 4b2be20f source archive; this checkpoint updates their acceptance
documentation and retains the existing 28 host-test/native-build evidence.
