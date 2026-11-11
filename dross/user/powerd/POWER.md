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

`powerd` requires `smc` and a point-to-point `status` channel; optional `control`
is a separate supervisor endpoint. Optional `ready` receives exact `ready`
after endpoints are installed. This means service readiness, not valid battery
data. No ambient image/file/service lookup occurs. Keep each connection serial;
request IDs correlate replies and need not arrive in numeric order. An ordinary
application must receive a separate restricted status connection. Broker
provider/factory integration is a later step, not a grant to alias one reply
channel across applications. Never forward `smc` or `control` to applications.

The service holds its source connection for its lifetime. A missing, malformed
or mismatched private reply permanently marks that source unavailable rather
than retrying against a possibly queued old response. Status/control errors
close only the affected endpoint. There is no owner-stop acknowledgement or
global suspend/shutdown completion in this cohort.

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

Run `tools/check-power.py --work target/apple-power/qualification --evidence
<primary-results-directory>`. It checks host ordering/failure/validity/framing,
the existing Deck regression, A64/RV64/x86 builds and an actual powerd process
in an HVF8 CPU guest. The fixture's SMC peer uses fixed test data, and child
bootstrap contains only four channels. It checks capability rejection, split
authority, endpoint independence and actual source disconnect. CPU/model gates
do not accept M2 keys, battery accuracy, power savings or sleep/wake.

Remaining work:

- Native read-only key/type/value comparison against macOS on hallow, with
  charger attach/detach, freshness and missing-key observations.
- Broker status-provider integration and common Deck telemetry adapter; migrate
  its private native coordinator only with equivalent phase/proof evidence.
- Restricted lid/power-button events and battery/thermal/idle/docked policy.
- Actual Apple entry/wake/CPU/IRQ/translation mechanism and retained-resource
  restoration. Kernel and raw SMC/PMGR owners must remain singular.
- Real quiesce/resume contracts for every DMA/firmware owner, including protected
  audio, AGX/DCP, storage, USB/network and any always-on firmware. An unproved
  participant must continue to block system sleep.

There are no new user architecture decisions required for this first cohort.
