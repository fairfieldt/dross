# Five-ELF retained AGX qualification

This is a source/CPU qualification for a later Root-owned experiment, after
independent source review. It is not desktop shutdown, sleep, firmware stop,
DMA-cessation ordering, runtime reclamation or reset-domain acceptance.

The explicit architectural premise is that the existing sole SMC owner's
MBSE=`phra` command is the platform restart actuator, and every old-epoch resource
stays retained until that boundary. The pinned restart implementation first
checks MBSE metadata, sends warning `rest`, then restart `phra`; all three use the
same original deadline. The premise supports a bounded platform-restart trial
with retained AGX resources. It does not prove which masters stop, their ordering,
or when RAM can be safely reused. The earlier inhibited-kernel four-ELF contrast
is separate evidence: no-request recovery66.984s versus fixed request7.472s,
without captured SMC metadata/publication/ACK or whole-DMA coverage.

## Exact separate cohorts

All four new configurations contain exactly five native ELFs: init, apple-smc,
powerd, serving apple-agxd, power-terminalcheck. AGX gets its existing hardware
capsule and an otherwise idle factory. No renderer, application child, submitted
job, filesystem, Unix, NIC, audio or additional owner is admitted. Native startup
still creates and retains the actual firmware/Graph/RTKit/UAT/PPL/private views.

| Cohort | Request | Private actuator capability |
| --- | --- | --- |
| `agx-retained` | One seal; reports ResetHeld | Absent |
| `agx-retained-no-request-control` | None | Absent |
| `agx-reset-after-seal` | One seal, then fixed SMC request only if eligible | Sole SMC owner |
| `agx-reset-after-seal-no-request-control` | None | Sole SMC owner, unused |

The new trusted `agx-five-elf-v1` requester profile waits a fixed five seconds
after launch, before computing its one two-second request deadline. A missing
or late owner does not extend this allowance or the request. The no-request
mode retains the sole control channel and parks before any terminal IPC.
Readiness waits are independently bounded at five seconds, as in the original
SMC/powerd cohort. No ordinary drain is called. Failed readiness blocks the seal.
The existing unprofiled retained CPU prototype keeps its100ms startup behavior;
reset-after-seal refuses that unprofiled inventory.

Init validates the complete four-child Process/resource inventory, records grant
names/types/rights without duplicating consumed `@!` slots, and commits the
irreversible epoch before AGX IPC. Actual owner_service polls its private seal
before Hardware::owner_step, Broker work or retirement. AGX freezes admission and
all host progress, retaining accepted work/replies and static resources; a
matching CustodySealed receipt establishes that its serving loop was reached.
Process liveness alone supplies no such receipt. Ordinary AGX stop still refuses
without mutation.

Held Native has only its init-supervisor route and does not implement the
actuator backend trait. The separately named `sealed-smc-restart` capability
constructs the reset continuation. Init independently requires the five-ELF
qualification profile and exact added SMC handle roles. Public OPWR/AGX packets
and the terminal request bytes contain no reset selector. The original RAM-only
restart inventory and `smc-restart` route are not used as AGX waivers.

After timely, epoch-matching CustodySealed, the continuation rechecks monotonic
time and sends the existing SRQ1 request to the sole SMC owner with the exact same
epoch and remaining original deadline. Native transport checks again before
publication. No command, payload, timer or deadline is caller-selected or renewed.
Wrong/stale/late/malformed proof, unsupported graph, extra grant, failed readiness,
owner death, timeout or any uncertainty cannot reach the actuator. Once init has
committed, every outcome parks and retains; no reopening, retry, normal desktop
progress, reclamation or ordinary successful exit is permitted. A checked final
response reports only CommandAcknowledged and retains all custody.

## Source and physical observations

`terminal: matching AGX custody ... fixed SMC request eligible` is a best-effort
source-ordering diagnostic. It is neither mailbox publication nor a delivery
fence. Existing SMC diagnostics distinguish command attempt, checked publication,
matching response and decoded acknowledgement; early reset may prevent later
receipts from being captured. `log_written()` is not a bounded native fence.
No persistent RAM marker, new console protocol or synthetic physical receipt is
introduced. The m1n1 USB proxy is not a native console. The existing loss-aware
kmsg transport requires a wired/FSD graph that this cohort does not admit.
Continuous readable inherited-framebuffer capture may observe the held prefix;
its availability and the actual captured receipts must be recorded separately.

The first physical prefix must be held, with actuator capability absent. Root
can then review a matched reset positive/no-request pair with inhibited kernel
fallbacks and the unchanged independent external60s recovery watchdog. Runtime
and guest watchdog feeding remain0. Source-backed reset eligibility and any
captured SMC/AGX receipts are separate facts. Early recovery alone proves neither
AGX DMA cessation, firmware stop, resource reuse, whole-machine reset coverage,
desktop shutdown nor sleep.

## Builder, admission and CPU scope

`build-restart-qualification.py --cohort-family agx --source-commit COMMIT --work
target/NAME --evidence ABSOLUTE_RESULTS_PATH` exports immutable Git sources and
builds normal/inhibited kernels with actual init and all five native executables.
It audits static A64 ELF, local SDK/compiler dependencies and source identities.
All four new bundles/manifests share one inhibited Image, five identical ELF
hashes and packaging epoch; only init.conf differs. The default builder still
produces the original four-ELF pair. Exact cohort/configuration/module allowlists
in restart_qualification.py bind contract, architectural premise, actuator mode,
fixed startup/request budgets, source/hash receipts and loader source identity.
Extra modules, swapped labels/configurations, normal Image opt-in, mixed kernel
markers, runtime changes or broader kernel features are rejected before devices.

`check-agx-restart-qualification.py` runs exact production init/powerd/requester
bytes with explicitly labelled CPU substitutions. AGX uses the actual private
Endpoint and Broker with an idle CPU backend, without a renderer, child, VM or
job; actual owner_service/Hardware and raw SMC ELFs are compiled/audited rather
than executed. The SMC fixture runs actual Service/Engine over a labelled fixed
Source model; its synthetic completions are never hardware receipts. CPU ready
waits are80ms and hardware grants are Channel/Notify stand-ins. The five-second
requester profile and original two-second deadline are unchanged. Wrong epoch/
route cases deliberately substitute only the private proof after actual Broker
seal. These checks qualify code ordering, refusal and retention, not native AGX
startup, firmware timing, mailbox writes or platform reset.

Independent requester spy guests run the exact fixed client with a peer that
never replies: positive must publish exactly one correlated request after5s,
control must publish zero messages, and both retain their channel and Process
beyond the full response window. This checks IPC silence independently of init
inventory refusal or an unavailable owner.
