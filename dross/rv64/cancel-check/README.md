# Pager cancellation controls

This native fixture separates cancelled demand paging from an invalid user
access or a failed live pager. It needs no Linux tools, filesystem or device.
Run only in an owned Voyage source tree with the shared tool environment:

```sh
cd dross
source "$HOME/claude-work/dross-tools/env.sh"
nice -n 19 ionice -c 3 python3 rv64/test-cancel.py \
  --out /storage/work/rv64-cancel-owned/result \
  --source-sha "$(git rev-parse HEAD)"
```

The runner boots QEMU U54 with 1 GiB at SMP1 and SMP4. Each boot checks both
reads and instruction fetches for four operations:

| Operation | Parent action | Required result |
| --- | --- | --- |
| Supply | Supply a page after its pager request | Return 7, exit 0, no fault |
| Cancel | Kill only after the mapped page's pager request | Exit 137, explicit cancelled page-in, no access fault |
| Failed | Fail the page supply while the child remains live | Genuine access fault, exit -1 |
| Invalid | Confirm the child unmapped the address before access | Genuine access fault, exit -1 |

Every case closes its handles and requires the child's account usage to return
to zero. The cancelled cases do not infer safety from exit 137: the parent
checks the mapping and permissions before access, waits for the actual pager
request, and never supplies its page.

Process death interrupts `Paged::load`'s `wait_uninterruptible`; ordinary signals
do not. The old address-space fault handler treated the resulting error like a
failed live page-in and reported a user access fault before the trap's normal
completion noticed the killed thread. Process VM teardown happens after its
last thread has switched away, rather than intentionally invalidating the live
mapping to cancel it.

The fix accepts only a killed caller whose faulting byte still maps the same
memory, offset and required permission. It returns through normal trap
completion, which exits the killed thread after dropping the page-in locals.
A removed/replaced mapping, denied permission or failed live pager still takes
the fault path. Audit builds retain a distinct `paging: page-in cancelled`
event. The Six helper runner's strict user-fault rejection is unchanged.

Source `48734afea41b96a589c6d417fca924e63a98ad13` passed two repetitions at
both SMP1 and SMP4: 32 cases, including all genuine-fault controls and complete
account reclamation. The old kernel reproduced read and instruction access
faults in both cancelled cases at each SMP count. The x86 and AArch64 kernels
compiled; runtime cancellation controls were run on RV64 only. Exact binaries,
commands and transcripts are retained outside the branch in
`results/rv64-cancel-triage-20261108/`. Initial fixture allocation and package
acquisition failures are retained separately and are not passing runs.

The same kernel and controller passed one physical Five run on 2026-11-08:
eight cases on four FU740 application harts, boot hart 2. Supplied reads/fetches
returned 7 and exited 0. Both killed children exited 137 with only the explicit
cancelled-page audit. Failed live page-ins and invalid mappings retained real
faults: cause 13 at PC `0x134f4` for reads and cause 12 at PC `0x11001000` for
fetches, both at address `0x11001000`. Every child account returned to zero,
init requested exit 0, and the board reached native successful halt.

The single controller invocation took 32.537318 seconds under gpuq Five ticket
63 and the nested 180-second normal board guard. The seedless RAM bundle used
fresh external FDT entropy through the release `5a557265` loader's JTAG upload
path. No guest drivers, Linux tools, persistent environment or media writes
were involved; no recovery or retry was needed. Ticket 63 was released after
verified halt. This qualifies the finite kernel controls, not Six or tool
installation on hardware. Full guard/controller sources, retained inputs,
per-case results and raw logs are in `results/rv64-cancel-five-20261108/`.
The UART transcript SHA-256 is
`c6dc15b5902ff60d1fd20c95c086e5c879a9a3b45cc6ebce68bc1f35a3868a1c`.
