# Private ACPI preparation

This service prepares firmware state for a privileged device/CPU coordinator.
It does not flush CPU caches, write SLP_EN, suspend CPUs, stop the watchdog, or
provide a public power API. The caller must quiesce display/GPU, USB/network and
other DMA owners before PrepareS3; it must restore platform hardware before
WakeComplete. Session freezing and general device wake discovery remain separate.

The optional bootstrap `control` channel enables this path. It requires
`stage=initialize`, `wake-vector` containing the kernel's reserved, page-aligned
real-mode wake address below 1 MiB, `rtc-nmi-mask=0` or `1`, and the scoped port
capability named `ports/0x70/0x2`. Init supplies the vector as
`%wake-vector=$pm-wake-vector`. Existing firmware/table, PM1/GPE, EC, RTC-index
0x72/2 and AML OpRegion grants remain required. No control handle means normal
SCI/EC service behavior continues without any RTC access or new configuration.
The kernel's initial RTC read finishes before init starts; acpid owns the
granted 0x70/0x71 index/data pair. A real private kernel S3 return may read it
once to resynchronize wall time while this owner is paused and APs are parked;
both use the established NMI-unmasked policy. It never changes our alarm.

All integers are little endian. A request is exactly 16 bytes: `APM1`, u32
operation (1 PrepareS3, 2 ArmRecovery, 3 WakeComplete, 4 Abort), u64 nonzero
sequence. A reply is exactly 64 bytes: `APA1`, echoed u32 operation/u64 sequence,
i32 status (zero or a positive uACPI status), u32 state (0 Running, 1 Prepared,
2 Armed, 3 Failed), u64 earliest firing time in kernel monotonic nanoseconds,
u64 final PM1a sleep value, u64 final PM1b value, and 16 zero reserved bytes.

The latest exact request replays its exact reply without another transition.
A changed request with the same sequence, or an older sequence, returns
INVALID_ARGUMENT without hardware access. New invalid-state requests also fail
without a transition. These values are private development capabilities, not a
public application protocol. Invalid framing/attached handles detach the
channel and trigger checked rollback if needed. An undeliverable reply gets at
most one second of retries before the same rollback.

Prepare pauses serialized SCI delivery, drains deferred work with a five-second
operation budget, snapshots each PM1 control/enable bank and shared FACS wake
fields, installs the reserved 32-bit vector, and runs optional `_PTS(3)` and
`_SST(3)` strictly. Existing methods' errors are never treated as absence. The
FACS firmware-owned flags stay untouched; its valid OSPM 64-bit-wake request is
temporarily cleared for the kernel's real-mode vector. The exact saved vectors
and OSPM field are restored later.

Arm clears wake/events, switches uACPI's configured FADT GPE wake masks and
checks their hardware readback, then writes/readbacks SLP_TYP with SLP_EN clear.
It arms an otherwise idle RTC for +20 seconds last, preserving the tracked NMI
mask and alarm/control/date fields. Only the pre-mapped PM1 RTC enable and its
readback follow the alarm arm; no AML, GPE clearing, or sleep-control write
follows it. Returned PM1 values include SLP_EN for the privileged coordinator;
acpid never writes those values. PM1b is zero when that bank is absent.

The timestamp is conservative: RTC second granularity subtracts one second
from the relative interval. Arm requires at least another second of margin.
The coordinator must independently recheck the deadline immediately before its
final sleep write, including when receiving a cached reply. Waiting for another
request does not re-arm or extend an alarm. RTC fixed-event wake is the recovery
source for this stage; no `_PRW` discovery or additional device wake policy is
claimed. The GPE shim checks the FADT blocks installed by this service.

WakeComplete and Abort restore/cancel the RTC first, restore S0 sleep types,
run `_SST(2)`/`_WAK(3)`, restore runtime GPE masks and PM1 enables, restore FACS,
and run `_SST(1)`. Readback and deferred-work drain must all succeed before SCI
resumes and Running is acknowledged. Failed restoration stays Failed, retains
the necessary snapshots, and allows explicit Abort retry. A successful `_WAK`
is not repeated merely because a later restore step failed. Even when complete
RTC restoration fails, recovery separately tries to disable and verify AIE.
Hardware refusing both restore and disable is reported; it cannot be hidden.
Transport loss attempts the same cleanup and leaves a failed owner alive with
SCI paused rather than claiming a running platform.

Host validation uses the actual interpreter with checked-in synthetic ASL/AML,
fake PM1a/b registers, runtime/wake GPE masks, shared FACS, and the RTC helper.
It covers Prepare/Arm/WakeComplete and Prepare/Abort, strict `_PTS`/`_SST`/
`_WAK` failures, an AML operation exceeding the deadline, ignored GPE writes,
failed PM1 RTC enable, RTC readback rollback, exact replay/stale sequences,
expired alarms, and retryable cleanup. Every PM1 control write is checked for
SLP_EN being clear.

Native preparation/cancellation passed in `results/deck-20261104/boot79/`:
GPU and both USB controllers paused, Prepare reached Prepared, Arm installed
the checked RTC alarm, and Abort returned Running before the drivers resumed.
The original wired peer then passed an exact 1 MiB upload/download, and the
retained Vulkan client rendered exact pixels after the pause. No SLP_EN write
or complete system S3 cycle was tested in that run.

The LCD F7A0131 firmware additionally needs its dynamically referenced CPM
table. `boot77/native-latest-log.txt` records CPNV.M128=0x7cf7a038, a `$CPM`
header with length 0x93, and the other conditional power-table pointers zero.
The backing page 0x7cf7a000 is ACPI NVS in `boot75/steamos-iomem.txt`.
The tested grant is `region-ro/0x7cf7a000/0x1000/0x7cf7a038/0x93`:
the page maps read-only and only the exact table range is exposed to AML.
`_PTS`/`_WAK` read M128+0x67. A missing grant failed both preparation and
rollback in boot75; it was not ignored or converted to success.

```
cargo test -p acpi-runtime -p deck-power --target-dir target/deck-acpi-control --lib
cargo build -p acpid --release --target x86_64-unknown-none --target-dir target/deck-acpi-control
```

The synthetic AML was compiled by upstream ACPICA iasl 20260930 from commit
recorded with the frozen artifact, using the accompanying `control.asl`.
Ordinary tests consume the checked-in AML and do not require iasl.
