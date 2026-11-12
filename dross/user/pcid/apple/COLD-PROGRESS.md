# Private cold progress observation

This source/CPU candidate adds `%mode=cold-passive1-progress` to the trusted
initial-boot owner. The existing cold-deny, cold-topology and cold-passive1
modes remain separate. No cohort recipe is changed and no hardware packet is
prepared. Independent source review precedes any native selection.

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
cached authentication path. CPU tests compile the actual `pcie_cold_deny`
function with modeled scheduler and native-request wrappers; they do not execute
the full SVC/trap/return path or actual native PROGRESS_LOG ring publication.
AArch64 `observe_user_tls` and common syscall return/completion still use the
ordinary scheduler, TLS and reclamation paths. No end-to-end SVC nonwaiting,
zero-allocation or latency guarantee follows. The observer adds no explicit
post-admission allocation in its polling/publication code, but that does not
establish an allocation bound for the common syscall machinery.

The hardware path still executes BEGIN/CHECK -> TOPOLOGY -> PASSIVE1 immediately
before cached diagnostics, in one original epoch/deadline with the existing
bidirectional clock floors. Progress is diagnostic only: a raw return marker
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
