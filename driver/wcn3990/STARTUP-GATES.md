# Observed modem startup gates

The prefix cohort observed only `tms/pddump_disabled`, not
`kernel/elf_loader`. Its19 bytes are
`746d732f706464756d705f64697361626c6564`; SHA256 is
`442ac7a6988f22a87369756dd8f7ad3d7bfc2666bb2f62890c046c41af75d827`.
The diagnostic's first8 digest bytes, big-endian, are
`4911957861938963112`. The earlier camera transcription containing
`...61930963112` was wrong; searches using it are not evidence of absence.

The unchanged OEM `modem.b16` contains this literal at file offset
`0xbf4e73` (VA `0xc13b4e73`). `check-oem-locator.py` checks the actual
corresponding Hexagon code in the SHA-pinned `modem.b12`:

| Operation | OEM virtual address | Behavior |
| --- | --- | --- |
| Policy registration | `0xc04bbdd8` | Defaults dump-enabled byte to1; registers this literal and callback through the existing locator worker. |
| Empty domain list | `0xc04c6fac` | Invokes callback with result0; releases the domain-list holder. |
| Policy callback | `0xc04bbdc8` | Stores `result != 1` in the dump-enabled byte, then frees its context. No loader signal or wait. |
| WLAN loader callback | `0xc064ad3c` | Separate callback signals loader success/failure; this cohort did not request its `kernel/elf_loader` metadata. |

None of the seven official JSON maps contains the observed policy service.
`SERVREG-OEM.json` pins all seven inputs. The actual pinned PD-mapper handler
and full libqrtr QMI codec return success/empty domains for this exact txn1
query, byte-for-byte equal to the registered Dross handler. Keep that reply
unchanged; inventing a WLAN domain for this name would disable dumps rather
than prove loader readiness.

`fixtures/tftp_boot_tests.rs` also exercises the actual registered executor
with policy query→empty reply→ElfLoader query→reply→fixed server-check WRQ,
using queued FIFO bytes and zero notification calls. Both replies complete;
the WRQ remains refused, no firmware bytes are read, and no endpoint is made
ready. The kernel separately refreshes and polls RX every bounded1ms interval
regardless of IRQ notification delivery. This model excludes a simple
empty-reply or notification-gating bug; it does not prove the remote consumed
the actual physical reply or reached its next initialization phase.

## Radio power ordering

R11 ICNSS source is pinned to
`OnePlusOSS/android_kernel_oneplus_sdm845@1f584f0fefc7a67853f95b00880847a0d4302d1c`,
`drivers/soc/qcom/icnss.c`, SHA256
`06fa48ac57265cded6dfb1f05273e8d3a40fc4fde189dcb066f2a801a42bdec6`.
Normal probe acquires regulator/clock handles, allocates MSA, subscribes to
service45 and SSR/PDR events. It does not directly power the radio or boot a
WLAN remote process. Its server-arrival body connects to45, registers its
indication callback, powers the radio, then sends indication registration,
MSA_INFO, permissions, MSA_READY and capabilities. `check-icnss-order.py`
executes that exact C body with instrumented boundaries:12 success/failure
paths enforce that ordering. Failures before connection/callback registration
produce no radio-power operation.

This establishes the normal APPS driver's ordering, not the inherited state
of firmware-managed rails. There is no source-supported cold ICNSS power
trigger to add speculatively before the first45 advertisement. MSS profile3
continues to prove only its own QMP/ARC ownership, not WCN radio power.

## EFS/RMTFS candidate

The OEM code contains a remote-client service-query/wait loop at
`0xc05c8264`, a six-path open loop at `0xc05c8994`, and QMI message1 OPEN
at `0xc05c95a0`. The path table at `0xc13f4c68` is exactly:

- `/boot/modem_fs1`
- `/boot/modem_fs2`
- `/boot/modem_fsg`
- `/boot/modem_fsc`
- `/boot/modem_fsg_oem_1`
- `/boot/modem_fsg_oem_2`

The nearby constant service-object prefix at `0xc2c06ea0` is
`[6,1,14,3079]`. The accessor veneer at `0xc05c8384` remains unresolved by
this oracle. These facts do not yet establish that the currently running
remote is blocked on RMTFS, nor that RMTFS is the only unmet dependency.
No physical request for these paths has been observed.

The [pinned upstream RMTFS handler](https://github.com/linux-msm/rmtfs/blob/b30a3eb38f9af283f18dbd3c7755653efc52c094/rmtfs.c)
publishes service14/version1/instance0 before optional remoteproc start.
Its OPEN failure when storage is unavailable is a real QMI INTERNAL error
with no caller_id. `check-rmtfs-open.py` executes that unchanged handler and
full QMI codec for all six fixed paths plus an unknown path with the storage
boundary instrumented to return unavailable. It makes no partition, allocator,
shared-memory or hardware access. `RMTFS-UPSTREAM.json` pins the inputs.

A future14/v1 discovery or storage provider needs separate root review and
an actual remote request/service gate. Root subsequently approved the temporary bounded negative-response evidence
provider described in [RMTFS-NEGATIVE.md](RMTFS-NEGATIVE.md). It reports only
unavailable backing, never a successful OPEN. No NV read, RAM shadow, buffer
allocation, caller_id or physical address is implemented or authorized by these
source checks. Existing6s discovery and actual45 readiness requirements remain
unchanged. A physical OPEN would establish only that a client reached/used14;
it would not by itself establish WLAN-blocking causality.

Evidence and exact commands are in primary
`results/oneplus-6/port-20261111/wifi/policy-source-qualification.json`,
`pddump-efs-oem-proof.json`, `policy-all-maps-source-final.log`,
`policy-two-query-executor-final.log`,
`icnss-server-before-power-source-final.log`, and
`rmtfs-denied-open-source-4.log`. Physical evidence remains in
`results/oneplus-6/port-20261111/wlfw-locator-prefix-1/`.
