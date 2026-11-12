# Private terminal custody prototype

The default private retained path acknowledges admission/custody only and has no
SMC actuator capability. It cannot stop firmware, prove DMA quiescence, resume a
desktop, or admit the current desktop graph. A separately gated five-ELF
qualification continuation is described in [AGX-RESTART-QUALIFICATION.md](AGX-RESTART-QUALIFICATION.md).
It uses an explicit platform-restart architectural premise and never releases
old-epoch resources. The original four-ELF restart, inhibited-kernel identity,
exact loader admission and ordinary stop restrictions remain separate.

## Transaction and custody

Trusted init configuration must wire `powerd @CHANNEL=terminal-control`. Init
then injects a fresh private `retained-supervisor` channel into powerd and a
fresh `terminal-retained` channel into serving apple-agxd. Public OPWR and AGX
factory/renderer requests cannot obtain/select these routes. Configuration
cannot inject the reserved endpoint names. An absent route keeps normal service.

The bounded prototype accepts exactly apple-smc, powerd, serving apple-agxd and
power-terminalcheck, with fixed handle roles and finite readiness waits. Extra
USB/filesystem/Unix/PCI/automatic owners or arbitrary directives block sealing.
This inventory is intentionally insufficient for real desktop reset admission.
Unsupported preflight leaves AGX unchanged. Ordinary graphics shutdown still
refuses a serving AGX owner before stopping any other graphics owner.

The fixed client makes one request with a nonzero epoch and one original finite
2 s deadline. Control, init-supervisor and AGX have distinct 32-byte request and
reply magics; epoch, reserved bytes, attachments and deadline are checked. These
are fresh boot-local channels; no persistent epoch/reset-cause marker is implied.
Powerd consumes its local request before possible publication, retaining channel
custody even on refusal or transport failure. The held path cannot retry or invoke a reset backend. A distinct private SMC
capability is required for the separately gated qualification continuation. Before committing globally, init checks startup and all four retained
Process authorities, and snapshots its current bootstrap capabilities. It also
retains a named type/rights inventory of child grants; transferred `@!` grants
remain in their retained owner Process, with no stale raw slot aliases recreated.
Init records the irreversible epoch and resource inventory before sending the
first AGX seal. Postcommit failure parks init without ordinary stop/exit.

The actual AGX owner polls its private endpoint before Hardware::owner_step,
Broker::step and realm retirement. Its sole owner thread serializes the seal
against admission and submission. Broker records the epoch and closes shared
admission before any receipt; factories, children, enqueue, progress, reply
consumption and owner-release reject/freeze. Existing endpoint queues, accepted
jobs, uncertain publication, pending replies and VM resources remain owned.
Broker retains its backend, transport, peers and admission even if its Rust
frame is dropped. The outer owner frame remains parked with Preflight, firmware
Probe/Graph, RTKit, UAT, PPL roots and private allocations. This variant freezes
all host progress; firmware may continue running. No retirement/progress callback
runs after the seal. This is intentional irreversible custody, not a drain.

AGX reports `CustodySealed` only for a timely matching private epoch; init forwards
that custody receipt and powerd reports `ResetHeld`. Failure, wrong/stale/late
receipt, timeout or peer loss after init commit cannot reopen, resume, retry,
reclaim or claim ordinary shutdown success. Private owner EOF/malformed input
conservatively seals an unknown epoch without inventing an epoch or receipt.
Unexpected private attachments after publication remain in the retained Process
table rather than being reclaimed by an error path. A deadline stops waiting;
it cannot cancel publication. A precommit refusal has
not sealed AGX and does not claim a global terminal epoch.

## Evidence and remaining gates

`check-terminal-retained.py --source-commit COMMIT --work target/NAME --evidence
ABSOLUTE_RESULTS_PATH` exports and verifies immutable Git sources, builds actual
init/powerd/client/AGX, checks static A64 ELFs and SDK depinfo, and runs 1/4-CPU
actual-init guests. All Apple grants are explicitly replaced with Channel/Notify
objects and the owner uses a labelled CPU backend with uncertain VM creation.
There is no SMC restart route or hardware command model. Wrong proof and peer
loss cases explicitly substitute the private owner receipt after the actual
Broker seal. Separate owner fixtures exercise actual Endpoint EOF/malformed
failure; host service fixtures retain real model jobs, outputs and replies across
admission races, uncertain publication, completion and later quiescence.

The earlier physical paired cohort observed recovery at 66.983583 s without a
request and 7.471783 s after the fixed request, with kernel reset fallbacks
inhibited. Those observations do not qualify AGX/global reset coverage. SMC
metadata, publication and ACK were not captured. Native console delivery remains
unvalidated; the new diagnostics are best effort, with no lossless receipt or
invented RAM-marker claim. Reset enablement remains held until Root qualifies
all required participants and physical reset domains. Desktop, whole-DMA, sleep
and ordinary successful AGX shutdown remain unproved.

The lifecycle basis is `apple-agxd/src/uat/LIFECYCLE.md` at dd1eb417 and 215e3827:
realm retirement requires actual consumer/hand-off evidence, and does not retire
the static firmware owner. This protocol deliberately acknowledges only admission
closure and retained custody, never the old partial AGXSTOP contract.
