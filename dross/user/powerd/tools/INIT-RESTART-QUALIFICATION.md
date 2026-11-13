# Production init restart qualification (CPU only)

`check-init-restart.py` tests immutable power proposal
`ed45229b92585cfcc6634ee1b7a44a930bdffe38`. It exports that commit's `dross/`
and `driver/` into one task-owned directory under `target/`, checks every file
against its Git blob, and builds without modifying production source.
For an integration candidate, pass `--source-commit FULL_COMMIT_SHA` to export
and verify that candidate instead. The manifest records the resolved commit.
`--cases` and `--cpus` select focused integration checks; they do not replace
the full proposal qualification above. It never
reads another checkout's build output or uses a root production/index mutation.

The unmodified production init binary runs as a child of the CPU observer, using
its actual `main`, configuration parser, `terminal::initialize`, launch and
Process-recording hooks, `startup_finished`, `terminal::step`, and
`checked_exit`. Production powerd, the supervisor service and SMC restart engine
are also compiled from the immutable proposal. The ordinary requester is the
proposal's actual `power-restartcheck` binary.

Generic QEMU boot does not supply Apple platform metadata. Instead of changing
init's predicates, the observer supplies synthetic `apple-smc-chip=33042` and
`apple-smc-board=apple,j413` bootstrap values to the child. This is fixture input,
not evidence of a kernel-discovered Apple board. No hardware collection or raw
SMC register mapping is present. Init's platform expansion remains unmodified.

The module named `apple-smc` is an explicit CPU model using the actual
`apple_smc::restart::Service` and `Engine`, with a fixed `Source`. Its `mailbox`
slot is an ordinary reporting Channel; `sram` and `gpio` are inert Notify
objects. It checks metadata → warning → restart order, exact `tser`/`arhp`
payloads, one unchanged deadline and no replay. Reporting that sequence is not
an SMC firmware acknowledgement or reset proof. The real raw SMC adapter is not
executed. The dead-power and dead-control cases substitute short-lived peers;
unsupported AGX/USB/FSD module names use inert peers. Every substitution and
source identity is recorded in the manifest and committed fixture source.

The observer grants QEMU's System authority to production init deliberately:
an unexpected child `System.exit` would end the guest before the required PASS
marker. For each retained case, the observer checks init is still alive and
collects the model ledger for 2.7 seconds, covering the requester's two-second
window and the finite readiness waits. It then logs PASS before its own
QEMU-only System.exit cleanup. The `ordinary-exit` case instead expects init's
normal System.exit, demonstrating the old nonterminal path still works. This
observation window is finite CPU qualification, not a proof of indefinite
liveness or absence of all possible future resets.

Cases run on one and four CPUs:

- Permitted graph: actual init inventory acknowledgement, three model commands,
  final-command acknowledgement and retained init/coordinator/model state.
- Readiness EOF and timeout: startup failure, Unsupported inventory reply and
  zero model commands.
- SMC dies after ready: actual retained Process check returns Busy; no model
  command. Powerd death yields PeerClosed; a missing image leaves the unused
  startup end retained and yields TimedOut. Both suppress model commands.
- Control peer dies before requesting: no transition or model command.
  This is distinct from accepted-request peer loss, which must not cancel
  terminal work and is covered by the earlier coordinator fixture.
- Explicit reboot and failed exact `require`: actual checked_exit parks; no
  child System.exit or model command.
- Unsupported AGX/USB/FSD graphs: actual parser/launch inventory refuses before
  the model. Extra requester authority fails before it can request a transition.
- Ordinary graph: unchanged production checked_exit/System.exit behavior.

These private-control paths use native channels and live processes. No `Inventory` or supervisor is manually constructed by this fixture.
The host suites from the proposal run as additional checks, followed by AArch64
builds and x86-64/RV64 cross-checks.

Run from the checkout root:

```sh
python3 dross/user/powerd/tools/check-init-restart.py \
  --work target/init-restart \
  --evidence /absolute/path/to/primary/results/unique-init-run
```

All generated binaries, kernels and bundles are marked `physical_eligible=false`
and must never enter a physical packet. This is not hardware admission, sleep,
AGX stop, DMA cessation or SMC restart qualification. Kernel panic can still
reach platform reset independently; every guest rejects kernel panic, and an
actual hardware experiment must separately exclude alternate reset branches.
After the guests exit, delete the task-owned projection/build/bundle directory;
retain logs and the manifest in primary results.

The explicit `no-request-control`, `requester-positive-spy` and
`requester-no-request-spy` CPU cases exercise the actual fixed requester. The
peer-spy pair observes one versus zero restart messages while the process and
channel stay alive; it sends no reply. The integrated no-request case keeps the
actual init/powerd graph and requires zero model commands and no transition.
The native paired bundles are described in
[RESTART-KERNEL-QUALIFICATION.md](RESTART-KERNEL-QUALIFICATION.md).
