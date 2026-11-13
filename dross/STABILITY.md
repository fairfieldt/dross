# Oscar stability plan

Stability work makes failures contained, resources reclaimable, and failures
reproducible. Passing boot tests is the starting point. Promotion also needs
failure/retry tests, repeated workloads, and physical-device acceptance.

## Milestones

| Milestone | Deliverable | Gate |
| --- | --- | --- |
| 1. Repeatable baseline | One runner for host, codecs, native QEMU, Unix/SSH and desktop checks; exact source and image provenance | Clean source snapshot builds without old staged artifacts; missing checks, failures and timeouts fail validation |
| 2. Failure and reclamation | Allocation/quota failures, peer death, cancellation and timeout recovery for IPC, mappings and launch | Failed operations preserve ownership and valid state; retry succeeds; resources return to a documented baseline |
| 3. Concurrency and longevity | Targeted ownership races and mixed process/thread, connection and window churn | Repeated runs and an overnight soak have no unexplained growth, corruption, hangs or lost wakeups |
| 4. Continuous fuzzing | Host codecs, DNS, terminal and allocator targets, then service sequences and guest syscall programs | Failures are retained, minimized, replayed and made into regressions; coverage reaches meaningful behavior |
| 5. Containment and recovery | Explicit service-death/stall policies and bounded restart where supported | Clients observe defined failures; recovery is tested; device teardown precedes reuse |

Do these in order, introducing the first host fuzz targets once the baseline
runner is dependable. Keep a known-good image while evaluating its replacement.
Do not silently rerun failures until green. Classify intermittent failures and
retain the first failing input and logs.

## Run validation

From the repository root, with Python 3.12 or newer:

```sh
python3 dross/stability/test_runner.py
python3 dross/stability/run.py --suite host
python3 dross/stability/run.py --suite qemu
python3 dross/stability/run.py --suite full
```

`host` runs ACPI/PMM, Ethernet, desktop/chat, the app catalog (`desktop/APPS.md`) and all three C/Rust codec suites.
`qemu` adds a fresh Linux compatibility/driver build and normal plus `audit-test`
boots, each with one and four CPUs. Both QEMU suites also run the bounded churn
workload on one and four CPUs. `full` adds a fresh Unix userland/network build and
OpenSSH acceptance, then native desktop/Doom acceptance, each with one and four
CPUs. A failure stops the run; later steps are not certified.
The full suite is the milestone 1 promotion gate. Partial suites provide shorter
feedback while working on a subsystem. Physical acceptance is separate.

Requirements are the existing build tools: Rust with the freestanding, UEFI and
musl targets, Zig, a C compiler, make, QEMU/OVMF, coreutils `timeout`, and OpenSSH.
The network workspace selects its own pinned Rust toolchain. First builds fetch
pinned upstream source archives. Unix forwarding follows the existing runner's
tailnet-address binding. No hardware reboot, deployment or GPU workload is run.

Output defaults to `results/stability/<UTC timestamp>/`. Use `--out` to select a
new directory under `results/` or outside the checkout. Existing output directories
are rejected. Build/test steps have a 30-minute host deadline; normal QEMU boots
have a separate 180-second guest deadline. Timeout handling terminates the owned
process group, including QEMU, and retains partial logs.

Every run copies tracked and unignored new source files into a fresh short-path
temporary workspace. Deleted files stay deleted. Results, target directories and
vendor download caches are excluded. Original source and staging directories are
not modified. Compiler package caches may be reused; build and guest artifacts
start fresh. Review untracked source before a run: it is included intentionally.
Avoid editing source during snapshot capture.

Evidence includes:

- `result.json`: suite, revision, workspace, step commands, selected environment,
  durations, exit status and artifact hashes. Only `status: pass` certifies the
  requested suite. Error, interruption, missing evidence and timeout do not pass.
- `source.tar.gz`, `source.json`, `source.patch`, and `git-status.txt`: the actual
  source cohort, including uncommitted/untracked files; HEAD alone is insufficient.
- Tool version logs and each step's `output.log`.
- Guest logs and complete staged ESP contents captured immediately after each
  guest step, including on failure when available. Image hashes refer to those
  retained copies, not to a later rebuild.

The report names the temporary workspace. Retain it for debugging, or remove it
when finished; its source inputs and captured guest images remain in the evidence
directory. Guest test keys and disposable rootfs contents are test fixtures;
archive runs locally rather than publishing their full contents automatically.

## Initial failure and retry coverage

`user/selftest/src/recovery_tests.rs` runs in every normal selftest boot:

- 32 cycles exhaust a private backing account, reject another allocation, release
  capacity and allocate successfully again. A failed send to a closed peer retains
  its attachment; a valid channel then transfers it exactly once. A timed-out read
  is followed by a successful receive.
- Each cycle rejects a writable mapping through a read-only handle, then maps with
  valid rights and verifies a write/read. Closing handles leaves backing alive
  until unmap; unmap returns the private backing account to zero.
- Eight bad-ELF launches preserve the bootstrap endpoint and return the child's
  account to zero. Each is followed by a successful child launch, exit-status
  check, handle closure and bounded wait for zero account usage.
- Four pressure/retry cycles exhaust a running child's ancestor account using
  backing and account metadata held by its supervisor. Notification, channel,
  event-queue, memory and message admission must fail without changing its charges;
  a failed message transfer must retain its memory handle. After cleanup, a fresh
  child in the same account performs those operations successfully. Both children
  exit and the shared account returns to zero before the next cycle.

The POSIX socket rollback regression repeats invalid socketpair/pipe copyouts
128 times. Each round requires the exact account baseline within two seconds,
allowing temporary references held by a collector on another CPU to drain. It
logs any initially delayed charge and permits no residual-byte tolerance.

`kernel/src/paging.rs` under `audit-test` fails each of the four page-table
allocations for a two-page mapping crossing a PT boundary. Every failure must
leave neither page mapped and restore account usage. Retrying on the same address
space succeeds; unmap and destruction release all its charges. Existing mprotect,
heap, thread-publication, event lifetime and socket-cycle audits remain enabled.
Fault injection runs before user processes, so its global counter cannot perturb
unrelated processes. It is absent from normal kernels.

The runner requires the new recovery success markers on native boots and the
page-table marker on audit boots. A successful emulator exit without those
markers fails validation.

See [hardware acceptance](stability/HARDWARE.md) for machine reservations,
smart-switch mappings, finite boot selection, capture, and verified restoration.

The initial failure/retry checks establish the named account/backing invariants, not total physical
or kernel-heap reclamation, every allocation failure, or cross-CPU TLB safety.
See [memory ownership](MEMORY.md) for incomplete accounting and intentionally
retained resources.

## Follow-up work and cadence

### Stack table reclamation

Completed in `results/stability/stack-tables-full-20261103/`: all 18 steps and
eight runner/oracle tests passed. Empty stack PD/PT branches are deferred from
destruction, unlinked under the mapper lock, and freed only after all online CPUs
acknowledge translation invalidation. The shared roots and live neighboring
stacks remain mapped. Cold-branch audits cover five injected allocation-failure
positions, successful retry and neighbor preservation.

The same 400-worker workload now returns physical free bytes, stack-table bytes,
heap commitment and heap occupancy exactly to baseline across all 13 samples on
QEMU (one/four CPUs), indite (12 CPUs) and enlight (24 CPUs). The former physical
loss of 100–104 KiB is now zero. Hardware also passed 100 native and 28 POSIX
checks; both Macs returned to Linux with boot state restored and leases released.
All 228 retained artifact hashes and both hardware EFI hashes were verified.
The staging helper rejects the older retained-table baseline under the new gate.

### Global memory and bounded churn

The QEMU and full matrices also run `stability/soak-init.conf` on one and four
CPUs. Its supervisor starts two workers at a time in a shared 64 MiB account.
Sixteen warmup workers precede 12 measured epochs of 32 workers each. Each worker
checks mapped-memory contents through handle transfer, cross-CPU notification and
event delivery, thread join/cleanup, and an unreachable queued-capability cycle.
Every batch must leave zero charges in its shared account.

`SYSTEM_MEMORY_INFO` (53; READ on a System resource) reports physical free bytes,
kernel-heap commitment/occupancy, live stack-table frames and pending heap or
stack-table reclamation. The supervisor requires three repeated identical readings ten
milliseconds apart, with a two-second settling deadline. Each epoch must match
the warmed heap baseline exactly. Physical free bytes and stack-table bytes must
each return to baseline exactly; stack-table growth is no longer subtracted.
No physical-frame loss or heap growth is allowed. The counters are sequential observations; they do not freeze
other CPUs. The QEMU input fixture now completes and closes its report endpoints
before configured checks so its queued completion cannot change the baseline.

The runner retains all epoch counters in `memory.json` and independently checks
their order and invariants. A missing epoch, missing success marker or changed
counter fails the step. This is a bounded correctness workload, not an overnight
soak or a throughput benchmark.

Before stack-table reclamation, the standalone-repository cohort
`results/stability/churn-full-20261103/` passed
all 18 steps. The runner's eight reporting/oracle tests passed. Each churn boot
completed 400 workers including warmup, with 13 settled samples and zero heap
growth. Physical losses were exactly the retained stack-table bytes:

| Environment | CPUs | Heap occupancy change | Retained stack-table growth |
| --- | --- | --- | --- |
| QEMU TCG | 1 | 0 bytes | 100 KiB |
| QEMU TCG | 4 | 0 bytes | 104 KiB |
| indite | 12 | 0 bytes | 100 KiB |
| enlight | 24 | 0 bytes | 104 KiB |

Both physical boots also passed 100 native and 28 POSIX checks, returned to Linux,
and restored their boot state. Hardware evidence is in
`results/stability/indite-churn-20261103/` and
`results/stability/enlight-churn-20261103/`. All 228 retained QEMU artifact hashes
and both hardware EFI hashes were verified after completion. That cohort retained
real stack-table memory. The current gate rejects that result and requires all
physical backing to return after cleanup.

The initial full baseline passed on 2026-11-03: all 16 runner steps, including
normal and audit native boots, Unix/OpenSSH, and desktop/Doom acceptance on one
and four CPUs. Native boots passed 93 checks on one CPU and 98 on four, plus
28 POSIX checks each. The runner's six failure-reporting tests also passed.
Evidence is archived at repository-root `results/stability/baseline-20261103/`.
This establishes milestone 1's initial matrix and the failure/retry coverage
above. Broader milestone 2 injection, total-memory measurements, and physical
acceptance remain open.

The expanded admission and socket-rollback cohort also passed all 16 steps in
`results/stability/recovery-full-20261103/`: 94 native checks on one CPU, 99 on
four, and 28 POSIX checks per native boot. Finite physical acceptance passed the
same recovery markers, all 99 native checks and 28 POSIX checks on indite (12 CPUs)
and enlight (24 CPUs). Their evidence directories are
`results/stability/indite-recovery-20261103/` and
`results/stability/enlight-recovery-20261103/`. These runs cover kernel/IPC/POSIX
recovery and real-NIC log capture; GPU workloads and disk persistence are separate
acceptance tasks. See the hardware runbook for the initial failed assertion and
its bounded exact-reclamation correction.

### Overnight prerequisites

The next cohort adds audit-only failures at three event-subscription preparation
boundaries and one rearm boundary. Failed registration publishes neither observer,
slot nor packet; retry delivers once, including readiness already present during
failed rearm. Four partial ELF preparation boundaries release the child account
and allow preparation again without executing a synthetic image. Four thread
preparation failures exercise owned user stacks, kernel stacks, XSAVE and scheduler
reservation rollback. Retrying completes preparation and rejects publication into
a stopped process; normal native publication/join tests check successful execution.
These are named preparation boundaries, not a claim of fallible allocation at
every `Arc::new` or global graceful-OOM support.

Native boots now execute 24 seeded schedules each for close/send, event rearm/signal
and exit/wait. They exercise both operation orders and barrier-released cross-CPU
operations. The log records the fixed seed, iteration, operation and schedule
before execution, then completion. Tests check attachment ownership, zero private
backing charges, exactly one event, and retained exit status. Simultaneous kernel
interleavings still depend on scheduling; the forced before/after orders do not.

`stability/watch.py` stops a timed-out QEMU and captures CPU identities, registers,
interrupt counters and VM state before termination. The native wrapper uses it at
its guest deadline; Unix/SSH and Doom capture before their failure cleanup. The
outer runner also attempts capture at its own deadline. Logs retain the active
race schedule or churn epoch/seed. Bare-metal recovery currently retains netlog
and memory samples; it cannot capture a hung kernel's CPU stacks or a service's
outstanding-request inventory. Those diagnostics remain follow-up containment work.

The churn program also accepts a bounded `duration-ms` bootstrap value, up to one
day. Timed mode repeats the same 32-worker epochs for the entire duration, with a
one-second pause between epochs, and keeps the four exact reclamation gates.
`check-timeout MS` gives init an explicit supervisor deadline for subsequent
checks; overnight images allow ten minutes of completion grace. Short mode retains
its original 12-epoch gate.

`stability/hardware.py` supervises a timed single-boot run on indite or enlight, retaining
per-epoch samples, progress, lease heartbeats, exact inputs and restoration state.
It fails missing/out-of-order samples, any counter change, lost progress or an
early completion. Normal completion reboots to Linux; cancellation or a stalled
guest preserves evidence before using the verified smart switch. It removes only
its own EFI entry/files and releases its lease after restoration. See the runbook
for launching, observing and stopping it.

The first overnight lane covers native process/thread, IPC and memory longevity,
with real-NIC log capture and boot-time native/POSIX/USB enumeration checks.
It does not certify sustained network connections, USB transfers, storage
persistence, audio playback or GPU execution. Add separate overnight device lanes
for those paths; storage uses disposable images and explicit persistence
expectations. Continuous host fuzzing and deeper service-stall diagnostics also
remain in the plan.

### Overnight promotion evidence (2026-11-03)

`results/stability/overnight-gate-v3-full-20261103/` passed all 18 steps;
its source archive and all 228 retained artifact hashes were verified. The 13
reporting/supervision tests passed, including diagnostic-write failure cleanup,
rejection of incomplete/failed staging cohorts, and the expected POSIX unwind
fixture. The staging helper also preserves finite-image compatibility with older
validated init programs and archives its own source/hash with newly staged images.

The first full candidate remains failed: its four-CPU Unix/SSH test exceeded the
45-second upload deadline while approaching the RAM-file limit. Captured registers
showed a large memory copy; exact-capacity growth on every small write repeatedly
copied the file while holding the filesystem lock. Geometric growth, bounded by
the existing per-file limit, fixed the targeted and fresh full Unix/SSH checks on
one/four CPUs. Four-CPU 8 MiB uploads measured 0.45 MiB/s before and 1.54/1.47 MiB/s
in the focused/full checks afterward. These are QEMU TCG results, not physical
Mac throughput. Hash checks, exact 8 MiB ENOSPC behavior and SSH recovery passed.
The intervening compiler-rejected candidate also remains archived as failed.

Physical pilot evidence is separate from full-suite promotion. Indite's corrected
30-second pilot passed 103 native and 28 POSIX checks, 896 measured workers and
29 identical global memory samples; it restored Linux and released lease 213.
The first pilot remains failed because its supervisor misclassified the deliberate
POSIX unwind panic; the detector correction has a regression test. An explicit
STOP pilot then preserved three samples, power-cycled through the verified switch,
restored Linux/boot state and released lease 214. Its workload status remains
`interrupted`; `recovery-pilot.json` certifies only the injected recovery scenario.

The first single-boot run on indite was stopped at the user's request so its
screen, keyboard and mouse could be used for the GUI toolkit demo. Its 473 retained
samples (472 measured epochs / 15,104 workers) all match baseline exactly. It is
marked `interrupted`, with no observed kernel failure; Linux/boot state were
restored, owned EFI files removed and lease 216 released. Logs and measurements
remain in `results/stability/indite-overnight-v3-20261103/` with the request and
disposition recorded separately.

The full eight-hour run was restarted on enlight (24 CPUs), using the same
promoted guest source cohort, in
`results/stability/enlight-overnight-v3-20261103/`. Before relocation, an explicit
STOP pilot verified the user-confirmed `computer1poweroff`/`computer1poweron` pair,
exact memory samples, Linux return and boot/file cleanup; lease 209 was released.
The overnight run uses lease 210. Its live `status.json` is the authority for
startup/progress; only final `acceptance.json` can certify completion.
An earlier image packaged before the failed full candidate completed was never
used for overnight testing and is explicitly marked not promoted. Both staging
and the controller now reject failed or incomplete full cohorts for timed boots.

Run host checks for each change, QEMU/failure suites nightly, and the full suite
plus coordinated physical acceptance before promoting a baseline. Automation
scheduling and hardware boots are not installed by the runner. Record hardware
identity, exact image, commands, correctness checks and applicable sustained GPU
clocks under the project's existing validation rules.

Track unexplained failures, reproducible regressions fixed, resource growth and
recovery outcomes. Record observed results separately from proposed gates; a new
runner or a passing short suite is not evidence of an overnight soak.
