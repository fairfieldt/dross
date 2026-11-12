# Private cold progress observation

The trusted initial-boot owner has three explicit private diagnostic modes.
`%mode=cold-deny-progress` executes only the existing BEGIN/CHECK cold prefix;
`%mode=cold-topology-progress` adds one TOPOLOGY attempt and stops before Passive1;
`%mode=cold-passive1-progress` retains the topology and Passive1 continuations.
The ordinary cold-deny, cold-topology and cold-passive1 modes remain separate
and keep the observer disabled. Diagnostic preparation is not hardware acceptance.

Select `--cohort wifi-deny-progress` with
`dross/aarch64/apple/prepare-native-driver-cohorts.py`. This recipe differs from
`wifi-deny` only in the mode value. Its grants, mandatory Low check, read-only
external root and wired recovery commands remain identical. Default cohorts
remain unchanged. The packet manifest records the intended BEGIN/CHECK prefix,
expected successful terminal phase and marker prefix, not an observed result.

The successful terminal phase is `ColdDenyRetained`. Once the bounded prefix
returns, the development log starts its terminal line with
`apple-pcie-link: cold-deny-progress terminal phase=` and includes the actual
phase and result. Cached user stage15 (`DiagnosticTerminal`) records opcode1
(CHECK), with outcome1 for success or2 for failure. A failure may leave an
earlier phase. No terminal marker is promised if execution never reaches this
point.

The `wifi-topology-progress` cohort differs from `wifi-topology` only in its
mode value, preserving the same grants, Low check and recovery recipe. Its
manifest prefix is BEGIN/CHECK/TOPOLOGY and its successful terminal phase is
`ColdTopologyQualified`. The terminal line begins
`apple-pcie-link: cold-topology-progress terminal phase=`; cached stage15 uses
opcode5 (TOPOLOGY). Failed attempts retain their actual earlier phase, and
neither successful nor failed topology-progress dispatch invokes Passive1 or
retries TOPOLOGY. Original clock floors and the original deadline remain in
force.

The `wifi-passive1-progress` cohort differs from `wifi-passive1` only in its
mode value. Its manifest prefix is BEGIN/CHECK/TOPOLOGY/PASSIVE1 and its actual
successful user terminal phase is `ColdPassive1` (kernel phase5). The terminal
line begins `apple-pcie-link: cold-passive1-progress terminal phase=`; cached
stage15 uses opcode7 (PASSIVE1). Failed topology prevents the Passive1 attempt,
and neither continuation can retry or renew the original deadline. The recipe
adds no reset/watchdog, RAM, firmware, RF, mapping or enable control.

Native69's complete wired captures stopped reporting Wi-Fi at sequence144,
after the ordinary chip observation. The frozen caller printed its first cold
result only after all selected operations returned. That trace does not
establish BEGIN, topology or Passive1 entry or identify the early-return cause.

The diagnostic mode creates and warms a same-process observer before setting
the original hardware deadline. Its borrowed factory slot has no duplicated
handle or new rights; the runner retains that slot even on observer-startup
timeout. Thread closure/stack allocation occurs before admission. The observer
has at most 120 samples and a separate 12s observation lifetime; neither bound
changes the hardware budget. It cooperatively yields between samples and can run on another
CPU if the scheduler places it there. Each interval has at most 1,000,000
clock checks/yields; this consumes CPU, avoids PARK allocation and may resume
early on check exhaustion. Scheduling or clock regression can change the nominal
12s observation window; the loop bounds remain finite. A one-CPU or unschedulable observer cannot
guarantee evidence while the runner is in a nonpreemptible operation.

User progress is one preallocated atomic word, written by the hardware runner.
Markers distinguish finish entry, PMGR requests/returns, mapping-guard and group
entry/return, syscall requests/returns, watermark merge and user-phase return.
Kernel progress is a separate preallocated atomic word covering syscall,
controller and claim entry/return, including opcode and return outcome.
Each word is coherent; the pair is not one atomic cross-domain snapshot.
The high 32 bits are a wrapping revision, never time or freshness evidence.
Kernel publication tries at most 8 compare/exchanges; contention may drop a
marker. Sampling can skip arbitrarily many completed boundaries.

Private syscall 122 op9 (PROGRESS) reads cached progress only. Op10
(PROGRESS_LOG) authenticates identically and tries to append a fixed numeric
user/kernel pair to the existing kmsg ring. It returns Busy on log contention;
it does not drain the console. This avoids the ordinary LOG path's allocation
and possible console drain. No pointer, hardware address/value, new capability
or operation-state operand is added. The observer retries diagnostic sampling
or publication only, never a hardware operation.

Both operations require the current principal and the exact owned factory
Process/Resource/slot with READ. Authentication uses bounded nonwaiting locks,
including the actual syscall dispatch principal lookup. A valid first BEGIN
boundary can publish a separate immutable diagnostic identity without changing
actual admission. Before that identity exists a query returns only pristine 0;
a foreign identity cannot observe another owner's prebinding entry. Actual
admission still uses its original binding and one-use rules. Queries recheck
immutable identities around the atomic load, take no engine/view/controller
operation gate, allocate no memory, read no devices, check no hardware deadline,
and never advance/close/reopen the policy. Handle or scheduler contention may
return Busy. NoHigh, existing IRQ/FIQ gate semantics, and the seven F windows
remain unchanged.

These nonwaiting and allocation guarantees cover the private handlers and
cached authentication path. Host tests compile the actual `pcie_cold_deny`
function with modeled scheduler and native-request wrappers. Separately, the
private QEMU CPU fixture boots production init and executes actual AArch64 SVC,
trap, `observe_user_tls`, common completion and TLS return, the production
`cold_progress::observe` loop and native PROGRESS_LOG ring publication on one
and four CPUs. Its actual controller/policy uses ordinary RAM registers; bounded
cooperative pauses exercise queries while BEGIN holds the engine and CHECK
holds the view/engine, plus handle/ring contention and exact authentication
rejections. See `dross/aarch64/COLD-PROGRESS-CPU.md` for scope and commands.
These runs do not exercise Apple MMIO or physical enforcement. Ordinary
scheduler, TLS and reclamation paths still run on every SVC. No universal
end-to-end SVC nonwaiting, zero-allocation or latency guarantee follows. The
observer adds no explicit post-admission allocation in its polling/publication
code, but that does not establish an allocation bound for common syscall
machinery.

The cold-deny-progress path stops after BEGIN/CHECK, then emits cached
diagnostics. The separate cold-passive1-progress path still executes
BEGIN/CHECK -> TOPOLOGY -> PASSIVE1 immediately before cached diagnostics.
Both retain one original epoch/deadline and the existing bidirectional clock
floors. Progress is diagnostic only: a raw return marker
can precede watermark validation and cannot claim operation success. Failed
samples, late observations and store attempts retain their existing custody.
No guard, address/value whitelist, delay, reset sequence or failure behavior is
relaxed. Endpoint-local core/wrapper operations preserving retained upstream
isolation remains an architectural premise, not an all-requester proof.

A last marker is not a stall diagnosis. Abort, reset, CPU starvation, a busy
log ring, overwrite or transport loss can prevent observation or delivery.
The observer's cached kernel snapshot may have advanced between query and log.
Neither missing output nor an apparently completed marker proves current
hardware safety, physical enforcement, drain or requester coverage.

Build a frozen hardware packet with
`dross/aarch64/apple/build-cold-diagnostic-packet.py` from the owned checkout.
It accepts only this task's cache under `target/`, rebuilds all thirteen actors
and the true production init, and builds the normal kernel with no features.
It verifies every tracked Git blob, four workspaces' SDK resolution, compiler
dependency hashes, fourteen pinned Fuchsia source receipts, the exact recipe
and all seventeen bundle members. Base rootfs/firmware copies are separate
manual, hash-checked inputs. The CPU fixture is never a hardware packet input.

After the fresh ELF audit and CPU runs, the final manifest includes their
receipts. Run `check-cold-diagnostic-packet.py PACKET` and
`test-cold-diagnostic-packet.py PACKET` on the actual final bytes. The latter
rejects changes to prefix, kernel feature, watchdog, root, ELF/SDK identities,
member table, init embedding and Image identity, including selected mutations
whose outer hash was deliberately recomputed. Root owns physical execution.

For the smallest qualified topology successor, use
`build-topology-progress-packet.py --donor OWN_CACHE --work OWN_TARGET
--evidence PRIMARY_RESULTS --source-commit FROZEN_COMMIT` from the owned root.
The named donor is first copied and hash-checked manually. The builder reuses
its exact Image and ten unaffected actors only after comparing their tracked
compiler inputs and unchanged generators. Missing generated/public source
caches remain explicitly historical donor provenance. It rebuilds PMGR,
pinctrl and the caller because all three include PMGR's generated source pin.
The actual Image receives fresh init/caller CPU entry checks; its exact prior
ELF/Low audit is carried with Image/PT_LOAD and source-equivalence receipts.
