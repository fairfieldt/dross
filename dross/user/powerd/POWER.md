# Shared power service

`powerd` provides common OSCP power state and a platform-independent coordinator
foundation. The Apple state adapter reads M2 battery and charger state through `apple-smc`.
Apple platform sleep remains unsupported.

The opt-in LCD Deck S3 check image gives `powerd` the private supervisor and
platform handles. `system-pmcheck` shares its device/firmware exchanges and
continues to run the existing preparation, preflight and retained-HDA
diagnostics.

## Private LCD Deck suspend

The check image parks storage before giving CPU0's coordinator the suspend
System resource and exclusive control endpoints. `Intent` carries a fresh
epoch and an absolute monotonic deadline. Each owner exchange clamps that
deadline to its verified bound. A private `suspend-cancel` endpoint, if
supplied, takes one little-endian 64-bit epoch. Cancellation is sampled
between acknowledged phases before entry and cannot cancel a later epoch.
A separate bounded recovery interval covers rollback or restoration.

The order is window, touch, optional Wi-Fi, GPU, internal xHCI, dock xHCI,
PCI Freeze, ACPI Prepare, ACPI Arm, kernel preflight and ENTER. After the
kernel's ready receipt, PCI Restore keeps bus mastering off while acpid
runs WakeComplete after actual S3, or Abort after a checked no-sleep return.
PCI Thaw then permits GPU, dock xHCI, internal xHCI, optional Wi-Fi, touch and
window resume. Userspace keeps the PM1 values inside the x86 owner adapter.

On confirmed pre-entry refusal or cancellation, restore PCI only if Freeze
completed, abort firmware only if acpid acknowledged preparation or
explicitly requested cleanup via its Failed state, and resume only owners
that acknowledged quiescence. A missing, malformed or late phase reply
retains the owner channels and remaining device gates until reset. Any failed
rollback or unproved entry also retains those gates. The ordinary desktop
and the OSCP Suspend operation keep their existing behavior.

### Physical qualification

Use a clean checkout of the integrated source SHA on the normal x86 image
builder. On Voyage, source `~/claude-work/dross-tools/env.sh` and add
`~/claude-work/dross-tools/gbin` to PATH. Use the target’s normal firmware and
dedicated test SSH keys. The image runner handles each device’s lease and
one-shot boot.

```sh
# In dross/ on the image builder.
cargo xtask image deck --out "$DECK_OUT" --source "$SHA" -- \
  --firmware "$DECK_FW" --host-key "$HOST_KEY" --authorized-key "$CLIENT_PUB" \
  --check --display-core --s3-cycles 3 --pm-probe
cargo xtask image indite --out "$MAC_OUT" --source "$SHA" -- \
  --firmware "$MAC_FW" --host-key "$HOST_KEY" --authorized-key "$CLIENT_PUB" --check
```

For the docked LCD Deck with BIOS F7A0133, prepare and run the finite
`deck-boot` manifest from the repository root. Use three cycles and a camera
or direct panel observation. Use the same dock and Ethernet path throughout.

```sh
printf '%s\n' '{"required":["powerd: Deck S3 cycle 3 of 3 resumed","all checks passed"]}' > "$RUN/deck-options.json"
python3 dross/stability/run_manifest.py prepare --target deck --source "$SHA" \
  --profile deck-boot --seconds 570 --artifact "$DECK_ARTIFACT" \
  --options "$RUN/deck-options.json" --out "$RUN/deck.json"
python3 dross/stability/run_prepared.py --manifest "$RUN/deck.json" --out "$RUN/deck"
```

Before the run, record the SteamOS BIOS version with `sudo dmidecode -s
bios-version` and clear the CMOS trace
with `sudo python3 dross/deck/pm-marks.py --clear` on the Deck. Archive the
native source report and log, the panel recording, and `sudo python3
dross/deck/pm-marks.py` after SteamOS returns. Require one firmware
wake-vector/READY|RESUMED return per cycle, retained AP and AMD-Vi
restoration before PCI Restore, WakeComplete before Thaw, and full
owner acknowledgements. Between cycles, confirm the internal display
repaints, touch or buttons reach the retained session, and Ethernet
returns with a fresh authenticated SSH read. Keep the prepared image
free of writable guest data mounts. A no-sleep receipt or watchdog reboot
fails the S3 check.

For the Mac Pro 6,1, use the Indite finite boot manifest and keep the full
`GEN_PMCON_3` before/after line.

```sh
printf '%s\n' '{"required":["chipset: power on after power loss","all checks passed"]}' > "$RUN/mac-options.json"
python3 dross/stability/run_manifest.py prepare --target indite --source "$SHA" \
  --profile indite-boot --seconds 180 --artifact "$MAC_ARTIFACT" \
  --options "$RUN/mac-options.json" --out "$RUN/mac.json"
python3 dross/stability/run_prepared.py --manifest "$RUN/mac.json" --out "$RUN/mac"
```

On stock Linux, verify
`lspci -nn -s 00:1f.0` reports `8086:1d41` and record
`sudo setpci -s 00:1f.0 a4.b` before the check boot. The native after byte
must equal the native before byte with bit 0 cleared. During a separate
attended check boot, cut and restore AC with the machine running the same
no-data image after the readback. Confirm it powers up without pressing
the power button, then verify normal Linux return. Record whether the
firmware had already cleared the bit and preserve the Linux boot IDs and
exact AC removal/restore observations.

## Native bootstrap

`apple-smc` accepts one optional `power` channel in addition to its existing
GPIO and readiness handles. Only `powerd` receives the other end as `smc`.
The owner performs fixed metadata/read operations, one battery transaction per
loop alongside GPIO and incremental thermal work. GPIO/power peer loss closes
that endpoint without releasing the raw owner. Its existing fatal RTKit/SMC
transport checks remain fatal; no data is fabricated after firmware failure.

`powerd` requires `smc` and at least one of `services/broker-admin`, direct
`status`, or private `control`. The optional Directory admin endpoint registers
the exact service `power`, protocol OPWR. It is trusted registration authority,
not a name-restricted application view. Direct `status` remains compatible with
the standalone `power-statecheck`; `control` is a separate supervisor endpoint.
Optional `ready` receives exact `ready` after endpoints are installed and any
Directory registration succeeds. This means service readiness, not valid
battery data. No ambient image/file lookup occurs.

Give applications a Directory view with only the `power:power` rule, or an
explicit fresh direct status connection. `client::Client::connect` obtains a
fresh endpoint through the existing Directory/Provider protocol;
`from_endpoint` accepts the direct compatibility route. Each connection has
one reader and serial requests. Independent connections may use the same IDs;
the service does not require IDs to arrive in numeric order. Aliasing one
endpoint does not create independent reply streams. Never forward registration
admin, `smc`, `control`, or raw hardware authority to applications.

`provider::Provider` checks the offer's protocol, transport rights and nonzero
stable instance, then verifies the actual kernel Channel type and READ/WRITE/
WAIT rights. It stages a status-only session before ACK and activates it only
after the setup ACK is sent. No packet or offered transport right selects
control policy. At most16 sessions, including direct/private endpoints, are
admitted; closed slots are reusable. A stalled reader has one fixed pending
reply with the caller's deadline and does not block other sessions or SMC
progress. Offers have a separate bounded setup ACK. Losing the provider drops
only staged admission; existing status connections remain independent.

The service holds its source connection for its lifetime. Its asynchronous
begin/poll adapter checks one fixed private request at a time, so Describe and
cached State remain responsive while SMC is pending. A missing, malformed or
mismatched private reply permanently marks the source unavailable rather than
retrying against a possibly queued old response. A late reply cannot resurrect
the source. The cache is queried once a second; the SMC owner's actual sampling
cadence and measurement times remain authoritative.

Client calls use one finite caller deadline across send, receive and decode.
After accepted send, timeout, reply mismatch or allocation failure retires that
client endpoint without automatic replay. A new connection requires an explicit
Directory call. Replies bind protocol, major, operation and request ID; State
also checks field shape, oldest-sample freshness and immutable nondecreasing
generations. Status/control errors close only the affected endpoint. Losing all
clients or Directory does not release the source or exit the service. There is
no owner-stop acknowledgement or global suspend/shutdown completion here.

## Common wire

Use the existing 32-byte OSCP header with generated `PROTOCOL_POWER` (OPWR),
major1, Request/Reply kinds and nonzero request IDs. Every request starts with
one absolute monotonic `u64` transport deadline (finite, at most2s ahead), no attachments.
Replies start with the shared signed `i32` status; errors have no payload or
attachments. Operations are generated centrally in `protocol/schema.def`.
Describe/State/Suspend/LidState keep their exact8-byte request bodies. Watch adds its
two fixed fields as described below.

| Operation | Successful payload | Current behavior |
| --- | --- | --- |
| Describe0 | 16bytes: `u32 potential_fields`, `u32 supported_operations`, `u32 platform`, `u32 zero` | operations bits0/1/3, mask0xb; bit4 added when private lid route exists; Apple platform1 |
| State1 | 64-byte snapshot below | Unavailable if no fresh valid fields/source |
| Suspend2 | No successful response yet | Denied on status; Unsupported on control |
| Watch3 | 88-byte observation below | Read-only bounded wait, independent on each connection |
| LidState4 | 24bytes: `u32 closed`, `u32 zero`, `u64 started_ns`, `u64 finished_ns` | Current fixed-key observation; Unsupported without route, Unavailable on source/metadata failure |

Describe's field mask is the adapter's possible set; Snapshot.valid is the
actual independently qualified set. There is no synthetic `battery_present`,
combined charging status or critical-battery shutdown policy.

Snapshot is field-by-field little endian: `u32 valid`, `u32 flags`,
`u64 started_ns`, `u64 finished_ns`, `u64 generation`, `u32 capacity_percent`,
`u32 voltage_mv`, `i32 current_ma`, `i32 temperature_mc`, `u32 full_charge_mah`,
`u32 design_charge_mah`, followed by8zero bytes. Flags use their corresponding
validity-bit positions and may be set only for valid boolean fields. Invalid
numeric fields are zero and must not be interpreted as measurements.

The private SMC contract is narrower: exact16bytes `SPQ1`,4zero bytes, nonzero
`u64 sequence`; reply is exact80bytes `SPA1`,4zero bytes, echoed sequence, then
Snapshot. It accepts no key, register, write, reboot or sleep operation.

## SMC measurements

The key contract is pinned to Linux
[macsmc-power.c](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/power/supply/macsmc-power.c),
[macsmc.c](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/mfd/macsmc.c)
and m1n1's existing qualified protocol. Units are reported directly:

| Key | Required metadata | Snapshot field |
| --- | --- | --- |
| BUIC | ui8,1byte | capacity percent,0..100 |
| B0AV | ui16,2bytes | millivolts |
| B0AC | si16,2bytes | signed milliamps; no inferred charge state |
| B0AT | ui16,2bytes | tenths kelvin minus2732, multiplied by100 → millidegrees Celsius |
| B0FC/B0DC | ui16,2bytes | full/design milliamp-hours |
| CHCE/CHCC | flag or ui8,1byte | charger present/capable |
| CHSC/BSFC | flag or ui8,1byte | system charging/full |
| CHIS | ui32,4bytes | adapter online when nonzero |

Each metadata result must carry READABLE and exact size/type. Each inline read
must return exactly the expected byte count. Missing keys, wrong formats,
capacity>100 and zero/0xffff voltage, capacity-in-mAh or absolute temperature
leave that field invalid. A raw current of zero and0% remain valid. B0RM's
firmware-dependent byte order and BCF0's changing width are intentionally absent;
we do not guess firmware generation or fabricate remaining charge/energy.

Snapshots replace the cache only when the full fixed batch ends. A refresh
starts5s after completion. A batch longer than3s is invalid; readings older
than15s from the **oldest** read, future times and generation0 are unavailable.
Fields are sampled serially over that bounded interval, not atomically by the
hardware. A failed refresh clears a field's validity rather than carrying an
old value into a new generation.

## Battery and charger watches

`client::Client::watch(wait_until, deadline)` blocks one independent status
connection until the service has a newer observation or the bounded wait ends.
The exact24-byte request body is `u64 transport_deadline`, `u64 after_revision`,
`u64 wait_until`. Both times are absolute monotonic values; wait_until must be
strictly before the finite transport deadline (at most2s ahead). The client
keeps its connection-local cursor; a fresh connection begins at0. A future
cursor is Malformed. A consumed wait timeout returns TimedOut and leaves the
connection/cursor usable. Post-send transport loss, mismatch or timeout retires
the endpoint without replay, just as for State.

The88-byte successful payload is `u64 revision`, `u64 observed_ns`,
`u32 availability`, `u32 zero`, then the unchanged64-byte Snapshot. Availability
is Available0, NotReady1, Stale2, SourceLost3 or InvalidSource4. Only Available
contains a fresh usable Snapshot; every unavailable payload has64zero bytes.
The service timestamp is capture time, and never refreshes the snapshot's
oldest measurement time. An event captured after wait_until cannot turn an
expired wait into success. No event carries an attachment or new authority.

One current observation is retained, rather than a change-history queue.
Repeated cached source replies neither advance the revision nor refresh data.
Each complete new batch does advance it, including unchanged measurements;
staleness, validity loss and source loss also advance it. Slow consumers can
skip intermediate revisions and receive the current state. `changed_fields`
compares complete observations, including lost validity; it does not claim to
reconstruct missed transitions. Client cursors and pending waits are independent,
and a waiting or stalled client cannot block another connection/source turn.
Each session holds at most one pending call/watch. An abandoned wait is retired
within its bounded transport deadline, with no hardware cancellation or stop.

New malformed, future, regressed or mutated source generations permanently make
telemetry InvalidSource. Private source loss is also terminal. The service
retains that private connection, stops querying after invalid source, and offers
no implicit reconnect. A merely aged sample reports Stale and may recover from
a later genuine generation. Clock regression or revision exhaustion closes
public sessions and retains source custody; it cannot publish fresh data.

Describe's supported-operation mask is additive. Source clients/checkers now
require the baseline operations and accept extra bits. The previously retained
statecheck ELF hardcoded mask3 and must be rebuilt before pairing with this
new powerd; its old artifact identity is not changed or silently reused.

## CPU performance window

Where the graph grants `cpu-performance` (the VAIO's `resource/cpu-performance`),
powerd reads the CPU's state once with `CPU_PERFORMANCE` and logs it, then sets
the window on each change of the adapter state its source reports
(`cpu_performance.rs`): the whole range, leaning to performance on the charger
and to economy on battery. The hardware chooses the speed inside it. Until the
adapter state is known the kernel's boot window stays. NotSupported (a CPU whose
speed the kernel doesn't govern, such as QEMU's) ends the policy; a refused
window is not retried until the source changes. The kernel owns the registers
and checks every window (`dross_abi::cpu_performance`).

## Current lid state

The optional private `lid` channel connects only `powerd` and the existing sole
`apple-smc` owner. The owner's kernel-derived chip/board must match T8112/J413.
No second SMC owner, caller-selected key, GPIO, event enable or suspend route is
introduced. The fixed query first checks MSLD metadata: exact1byte `ui8 ` or
`flag`, with READABLE set, then READ_KEY length1. Other metadata/key failures
return Unavailable with no value, never a fabricated Open. Source semantics
come from pinned Aurora
[macsmc-input.c](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/input/misc/macsmc-input.c):
MSLD is u8 and any nonzero value means closed. Public closed is canonical0/1.

The private request is exact32bytes `SLQ1`,4zero bytes, nonzero increasing
`u64 id`, `u64 deadline`,8zero bytes. The reply is exact40bytes `SLP1`,
`i32 status`, echoed `u64 id`, `u64 started_ns`, `u64 finished_ns`, `u32 raw_u8`,
4zero bytes. Error payloads are zero. The fixed intrinsic private deadline is1s
from publication, independent of the public wait. Public waits with less250ms
remaining get a consumed TimedOut before publication. An accepted public wait
may expire sooner than its private operation; only that public waiter is lost.
The service continues polling the private request through completion/deadline,
retains its endpoint on loss, never reconnects/replays, and answers only the
still-live session/request incarnation. There is no cached lid value supplied
to a later caller. Explicit source failure is terminal for this fixed route.

Lid metadata and value use at most one transaction every other SMC owner turn,
behind the existing MTP8/24 pulse and radio13 priorities. The original checked
clock/deadline guards cover the complete operation and each actual RTKit I/O.
Uncertain raw transport/correlation failure retains the raw owner. Known
SMC_NOTIFICATION0x18 frames with event0x7203 are separately discarded without
completing a command, publishing a state, or extending its deadline; unknown
shapes retain the owner. No NTAP write enables notifications. Existing battery
Snapshot64, Watch88 and private SPQ1 bytes stay unchanged. The query adds no lid
event, wake/sleep policy, automatic close action or public UI. See
`tools/lidcheck/README.md` for CPU gates and the separate physical gate.

## Restart, power-off and the power button

`reboot CHANNEL` or `poweroff CHANNEL` in init.conf names the channel whose other
end powerd holds as `system`. When the session ends, init drains graphics (an
AGX owner stays running until reset), drains the configured native filesystem
participants and any Unix mounts, waits for the configured storage controllers, and
sends one 32-byte `PSRQ` (restart) or `PSOQ`
(power-off) request. powerd sends `SRQ1` or `SOQ1` on its `smc-system` route to
the SMC owner's `restart` endpoint, which runs Linux macsmc-reboot's sequence:
MBSE metadata, then `rest`, `phra` or `offw`, `off1`. powerd takes one request
per boot and then stops sending SMC commands. If the machine is still running
2 s after an acknowledgement, or the request fails, init's ordinary
`SYSTEM_EXIT` follows. If a filesystem or controller fails to confirm
shutdown, init records the incomplete stage before forcing the power action.
If init never responds, powerd records incomplete drain at the 60 s session
deadline and forces the selected action. Linux also writes PMU boot-stage and shutdown-flag cells;
those are not written here.

With `events` on both the SMC owner and powerd, the owner enables notifications
(`NTAP=1`), keeps every notification that arrives during a command, and sends
power button (0x7201, data1 0x01 or 0x06) and lid (0x7203) events as four bytes.
On the Deck acpid sends the power button (fixed PM1 events and `PNP0C0C`
notifications) as 16-byte `DPW1` records on the same route (`acpievents` in
deck.toml); powerd reads type 1 as the button and ignores the volume keys.
The launcher, given powerd's `power-menu` route, lists Restart and Shut Down;
choosing one sends `rest` or `poff`, which selects the action and sends `done` once
on powerd's `session` route; init's `require` on that channel then ends the session.

A released power button asks the launcher first (`platform::Prompt`): powerd sends
`pwrb` on `power-menu`, and the launcher shows its Shut Down / Restart / Cancel
dialog in a system window over everything and answers `show`. The choice comes
back as `poff` or `rest`, as from the menu, or `cncl`, which ends nothing. A press
while the dialog is up asks again; the launcher keeps it open and answers `show`
again. With no `power-menu` route (a headless or test image), or no `show` within
3 s, the button selects power-off and ends the session, as it always has, so the
button is never a no-op. The hardware's own long press (`PowerHeld`, the firmware's
forced off) is unchanged. A keyboard's Power key (and a phone's, through the seat)
reaches the same dialog through the window server (`PWRK` to the launcher); on a
platform whose catalog entry provides `phone`, a short press locks the screen and
holding it for 0.8 s asks for the dialog. `tools/check-session-power.py` covers
`button` (no launcher), `button-dialog-off`, `button-dialog-restart`,
`button-dialog-cancel` and `button-silent` (a launcher that never answers), and
`desktop/ui-native/test-qemu.py --power` and `--power-lock` the dialog itself.
powerd also logs the battery percentage, charger and charging state when they change.

`aarch64/apple/build-power-test.py` builds the four-process J413 graph used on
hallow (`--action reboot|poweroff|kernel`, `--button`); run it with `run.py
--runtime N`, adding `--power-off` for a power-off.

## Suspend to idle

Closing the lid suspends; opening it or pressing the power button resumes.
Nothing is powered down by powerd itself: idle CPUs already sit in deep WFI,
and each participating driver decides what quiesce means for its device. A
driver takes part through one private channel whose end it names
`power-participant`; powerd holds the other as `participant/NAME` and calls
participants in launch order to quiesce and in reverse order to resume
(`powerd::participant`: `PMQ1`/`PMR1` requests with a deadline at most 5 s
ahead, `PMA1` replies, 0 done or -2 refused). A refusal or a missed deadline
aborts the suspend and resumes every participant already quiesced. While
suspended, the button resumes instead of powering off, and the release after
that press is ignored. Only the lid and the power button wake the machine.
`tools/check-session-power.py` covers both lid paths with a stand-in
participant. The desktop wires Wi-Fi as the first participant.

## Coordination boundary

`coordinator::Plan` holds up to16 distinct owners with separate quiesce/resume
dependency sets; missing dependencies, duplicates and cycles are rejected.
The trusted inventory must list every active hardware/DMA/firmware owner.
Unsupported participants or platform admission stop before any pause.

`Coordinator<Backend>` requires actual participant and platform operations:
checked Quiescent proofs → platform prepare → checked kernel enter result →
complete platform/isolation restore → checked Running proofs. Proofs bind
owner ID, nonzero increasing epoch and exact state to one finite deadline.
NoSleepRestored is distinct from Resumed. ACPI PM1/wake values remain private
to an eventual ACPI adapter; Apple entry/wake mechanisms remain private to its
future adapter. Admission alone never grants restore authority.

Any phase/proof/late reply failure retains the backend and stops all later
actions. Drop cannot release a retained backend. Only checked Running state can
extract/drop it; no generic rollback, forced owner kill or DMA free is offered.
The native Apple adapter implements read-only admission, **not** the privileged
Backend trait. AGX whole-owner quiescence is also unavailable: client/VM close
does not retire its static firmware epoch, and init's existing refusal remains.

## Qualification and next work

The original `tools/check-power.py` checks host ordering/failure/validity/framing,
the existing Deck regression, A64/RV64/x86 builds and direct status/control in
an HVF8 CPU guest. The broker cohort uses:

```sh
python3 dross/user/powerd/tools/check-provider.py \
  --base dross/target/apple-m2-desktop \
  --work target/apple-power-integration \
  --evidence <primary-results-directory>
```

This imports hash-verified existing kernel/init artifacts from the same
checkout; it does not rebuild a moving kernel or SDK. It builds actual powerd,
serviced and a native fixture with two separate restricted app processes. Each
app receives only its Directory view and a private test coordination channel.
The fixture proves independent concurrent request/reply streams, denied raw
SMC/control/admin access, bad-peer isolation, explicit reconnect, bounded16
admission/slot reuse, source timeout/late-reply poisoning, and continued client
service after Directory exits. It also executes the rebuilt
`power-statecheck`, which accepts additive Describe operations, against direct
status and two fresh generations. Its SMC
peer supplies fixed test data, and no process has physical power authority.

Evidence is under `results/apple-m2/20261110-preflight/power-integration/` in the
primary checkout. CPU/model gates do not accept M2 keys, battery accuracy,
power savings or sleep/wake. The guest's eventual reset is a fixture boundary,
not proof of a hardware owner's shutdown or a system sleep contract.

Remaining work:

- Native read-only key/type/value comparison against macOS on hallow, with
  charger attach/detach, freshness and missing-key observations.
- Route the qualified provider into a native desktop pack and compare concurrent
  real hallow status observations without forwarding private control/SMC.
- Common Deck telemetry adapter; migrate its private native coordinator only
  with equivalent phase/proof evidence.
- Restricted lid/power-button telemetry and battery/thermal/idle/docked policy.
  The fixed11-field battery wire is unchanged; no lid field or SMC notification
  enable write is added by the broker cohort. Charger/adapter flags remain
  independently valid measurements in the existing snapshot.
- Actual Apple entry/wake/CPU/IRQ/translation mechanism and retained-resource
  restoration. Kernel and raw SMC/PMGR owners must remain singular.
- Real quiesce/resume contracts for every DMA/firmware owner, including protected
  audio, AGX/DCP, storage, USB/network and any always-on firmware. An unproved
  participant must continue to block system sleep.

There are no new user architecture decisions required for this first cohort.

The Watch cohort uses `tools/check-events.py` with the same `--base`, `--work`
and `--evidence` contract. It imports verified existing kernel/init artifacts,
builds no kernel/SDK, reruns the existing provider/direct-statecheck CPU gate,
and runs a separate HVF8 guest with two real restricted app processes. That
guest checks concurrent waits, consumed wait timeout, actual15s oldest-sample
expiry despite repeated owner replies, peer progress, genuine new-generation
recovery, explicit transport loss/late-reply poison and invalid-generation
retention. Its source is fixed synthetic data; none of these are physical
lid/battery/SMC, suspend, power-saving or whole-owner-shutdown acceptance.
