# Kernel reset inhibition for the minimal restart trial

`apple-restart-qualification` is a separate AArch64 kernel build for one physical
qualification cohort. It removes the known kernel watchdog-reset confound while
retaining the loader's 60-second recovery timer. It does not change production
init, powerd, raw SMC commands, restart admission, or the positive request's
two-second deadline. The fixed qualification requester also has the explicit
no-request control mode described below.

In this build, System.reset and System.exit stop before queued-log flushing,
unmounting or platform reset. Platform `power::reset`, `power::off`, and the
recursive early-fault reset path retain and halt instead. The Apple watchdog
reset implementation and its MMIO writes are not compiled. Inhibition is active
before DT validation, device activation, init startup or terminal-mode detection;
a missing/invalid loader identity panics into the same retained path. There is
no runtime switch that restores normal reset behavior.

Panic diagnostics use a 256-byte stack buffer, a single framebuffer try-lock,
and no queued-log drain or screen clear. Power reset/off prints one fixed-size
inhibition message and disables interrupts on the calling CPU before halting.
Recursive early faults halt directly without trying to print again. These paths
add no unmount, channel, readiness or console-lock wait, and do not read or write
the watchdog. Diagnostics remain best effort: the existing UART byte routine has
a finite polling budget, but an inaccessible bus access cannot be given a
software wall-clock bound. On J413 the unsupported Apple UART is not accessed.
Other CPUs are not claimed stopped and retained processes/backing are not freed.

Normal AArch64 builds keep their existing PSCI/Apple watchdog behavior and carry
the distinct `DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1` diagnostic marker. RV64 and
x86 builds are unchanged; enabling this qualification feature for them is an
error. Production restart inventory, SMC engine and raw owner sources are
unchanged; the requester's ordinary positive flow is unchanged. This is not
production-kernel reset coverage.

## Build and loader identity

Run the CPU-only builder from the repository root:

```sh
python3 dross/aarch64/apple/build-restart-qualification.py \
  --source-commit FULL_COMMIT_SHA --work target/restart-qualification \
  --evidence /absolute/primary/results/unique-build
```

It exports and verifies every source Git blob and binds the resolved runtime,
ABI and service SDK dependencies to that export. Compiler dep-info is captured
for all four executables and both kernels, checked against immutable Git bytes,
and records the exact embedded-init dependency; foreign checkout paths refuse.
It checks the raw and compact
static A64 ELFs for all four actual production executables. It builds normal
and qualification kernels with the same true init bytes embedded exactly once,
records their distinct markers and feature fingerprints, and gives only the
qualification kernel the one qualification feature. The Image includes
`DROSS_APPLE_RESTART_QUALIFICATION_V1_KERNEL_RESET_INHIBITED`. The distinct Image,
bundle and `qualification.json` names record their source, feature, module and
loader hashes. The builder also produces `restart-no-request-control.bundle`
and `no-request-control.json` from the same executable bytes, Image and packaging
epoch. It checks that only init.conf differs between the paired bundles. The
builder performs no hardware action and does not grant physical admission.

Both project Apple loaders (`run.py` and `probe.py`) reject a marked Image before
port/proxy/queue/chainload access unless passed
`--restart-qualification /absolute/path/qualification.json`. Admission verifies
the exact Image/bundle/module/loader hashes, runtime zero, an explicit
`fixed-request` or `no-request-control` cohort, and that cohort's exact static
configuration and configuration hash. Swapped or mislabeled configurations
refuse before any device access. The bundle contains only init, apple-smc, powerd, the fixed
requester, init.conf and a packaging epoch; it has no entropy module, watchdog
feeder, Unix, filesystem, USB, graphics, tests or extra owner. CPU fixture Images
and broader-feature manifests are refused. An ordinary Image with a
qualification manifest is also refused.

The loader still arms exactly the existing 24 MHz, 60-second watchdog immediately
before handoff. It supplies separate qualification identity and required recovery
period properties, with runtime zero. These properties validate the cohort;
they do not enable inhibition. Generic third-party tools and old source versions
are outside this loader check, so use the source-matched project loader. The
physical root task must review and admit the candidate and observe recovery.

## No-request control

The default positive `CONF` is unchanged. The alternate static configuration adds
only `%qualification-mode=no-request-control` to the fixed requester launch.
The requester validates its sole control channel and parks before creating a
restart deadline or sending any restart IPC. It holds that same channel slot;
it does not use System.reset, System.exit, close its peer, synthesize a reply,
write/feed a watchdog, or change kernel recovery. An unknown qualification mode
also retains without issuing a request.

This is a trusted test-tool bootstrap value, bound by the exact loader manifest.
It adds no public power operation or production restart admission waiver. The
control does not ask init to seal inventory. Production inventory still rejects
requester values if a restart were attempted, and its existing host authority
check explicitly covers this value. A direct peer-spy fixture separately proves
actual requester IPC silence and liveness so an inventory refusal cannot hide
an unintended request. Its default-requester comparison must observe exactly one
real PRQ1 request, and neither peer fixture sends a reply. The actual-init control
case additionally requires no inventory/coordinator transition and zero SMC
model commands over the existing 2.7-second window. These are finite CPU checks,
not physical publication or 60-second recovery observations.

For final CPU qualification, pass `--candidate-build target/restart-qualification`
to `check-init-restart.py`; it verifies the candidate's complete source map and
loader admission, then uses its exact init/powerd/requester ELF bytes in the CPU
guests. This avoids assuming independently linked requester ELFs are identical.
The raw SMC adapter remains an explicitly labelled model in CPU guests.

The native control runs the same init/SMC/powerd/requester executable graph and
same inhibited Image as its fresh positive comparison. Ordinary read-only SMC
state polling may continue because no terminal request is consumed. Root must
separately observe the loader-armed 60-second recovery; a control reset alone
does not establish every possible reset cause or DMA-domain coverage.

## What an early reset can establish

An observed early reset during this exact cohort can be reported as a reset in
the fixed SMC restart trial with kernel watchdog fallback inhibited. If command
receipt/capture establishes publication, report that it followed the fixed SMC
request with kernel watchdog fallback inhibited. Keep the attempt, publication,
response and reset observations distinct. Missing receipts remain inconclusive.

This is a useful bounded qualification of the known software alternative; it
does not require a lossless console before the trial can proceed. It does not
prove complete reset causality: other hardware/firmware reset causes remain,
the loader timer will eventually expire, and physical re-enumeration has its own
latency. It does not establish whole-DMA reset coverage, firmware quiescence,
resource reclamation, desktop shutdown, sleep eligibility or AGX owner stop.
Readiness failure, early child death, checked-exit refusal or panic should retain
until independent recovery rather than shorten/re-arm its timer.

## CPU checks

`test-restart-qualification.py` exercises loader refusal and exact-bundle
admission without importing m1n1 or touching ports. For a verified build, run:

```sh
python3 dross/user/powerd/tools/check-restart-kernel.py \
  --build target/restart-qualification \
  --evidence /absolute/primary/results/unique-kernel-check
python3 dross/user/powerd/tools/check-init-restart.py \
  --source-commit FULL_COMMIT_SHA --kernel-mode restart-qualification \
  --work target/restart-init-check \
  --evidence /absolute/primary/results/unique-init-check
```

The first compares actual native System.reset, success/failure System.exit and
kernel panic in normal and inhibited kernels on 1/4-CPU QEMU/HVF guests, plus
an early identity-failure case before init. Panic/identity tests run before
secondary startup; native syscall cases verify all requested CPUs started.
Its kernel `audit-test` feature and synthetic J413-root negative fixture are
CPU-only and never physical packets. The production-init checks run the real
init/coordinator with the explicitly labelled CPU SMC model. Its cleanup
System.exit is inhibited; the host terminates the retained guest only after the
existing PASS observation and a separate retained-kernel receipt. Ordinary exit
is checked independently. No CPU result establishes an actual SMC response or
Apple watchdog behavior. Delete generated targets/Images/bundles after their
last consumer; preserve source identity, commands and logs in primary results.
