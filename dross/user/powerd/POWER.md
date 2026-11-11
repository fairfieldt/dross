# Shared power service

`powerd` provides common OSCP power state and a platform-independent coordinator
foundation. The first native adapter reads M2 battery/charger state through the
existing `apple-smc` owner. It has no SMC/PMGR mapping, private DMA, reset or
kernel suspend capability. Apple sleep is unsupported.

`system-pmcheck` remains the Deck's qualified private suspend fixture. Its code,
phase order, ACPI/PCI/kernel restoration checks, Wi-Fi rejoin and retained-HDA
rules are unchanged. This cohort does not migrate Deck entry into `powerd`.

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
major1, Request/Reply kinds and nonzero request IDs. Every request has exactly
one absolute monotonic `u64` deadline (finite, at most2s ahead), no attachments.
Replies start with the shared signed `i32` status; errors have no payload or
attachments. Operations are generated centrally in `protocol/schema.def`.

| Operation | Successful payload | Current behavior |
| --- | --- | --- |
| Describe0 | 16bytes: `u32 potential_fields`, `u32 supported_operations`, `u32 platform`, `u32 zero` | operations bits0/1 only; Apple platform1 |
| State1 | 64-byte snapshot below | Unavailable if no fresh valid fields/source |
| Suspend2 | No successful response yet | Denied on status; Unsupported on control |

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
service after Directory exits. It also executes the unchanged committed
`power-statecheck` against direct status and two fresh generations. Its SMC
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
