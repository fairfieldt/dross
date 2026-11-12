# Private cold progress CPU qualification

Run from the repository root:

```sh
python3 dross/aarch64/test-cold-progress.py \
  --out target/cold-progress-cpu \
  --evidence /absolute/path/to/primary/results/cold-progress-cpu
```

The runner builds production `init`, the private `apple-pcie-progress-cpu`
module (`pcid/cold-progress-cpu-fixture`), and a kernel with only
`cold-progress-fixture`. It boots the complete kernel and init on QEMU virt
with one and four CPUs. HVF is the default on macOS; `--accel kvm` or
`--accel tcg` selects another installed accelerator. Each VM has a finite
30-second host timeout. There is no network listener or physical packet.

The kernel fixture asserts exact `linux,dummy-virt` compatibility and rejects
Apple compatibility immediately after FDT parsing, before board/device
initialization, and again before constructing or granting its test resources. Its
`DROSS_COLD_PROGRESS_CPU_FIXTURE_V1` marker and synthetic factory descriptor
exist only with the private feature. Physical packet kernels must use an empty
feature list and must not contain this marker or the private userspace module.
The real Apple native admission and hardware operation guards are unchanged.

The descriptor grants an exact subtype13 factory, a same-resource slot alias,
a different resource, a write-only resource and four independent case factories.
These exist only in the CPU fixture. The real `cold_control::Controller`, policy
and `cold_boundary::Controller<RamIo>` run BEGIN/CHECK -> TOPOLOGY -> PASSIVE1
over shared ordinary RAM PCI/DART registers and wrappers. No MMIO constructor,
DMA table/PTE or map-capable owner exists in that backend. The native admission
registry/carrier and real device/IRQ sources are not qualified by this model.

A private gate and bounded cooperative scheduling points expose the actual
engine lock during BEGIN and the actual view/engine locks during CHECK,
TOPOLOGY and PASSIVE1. Each pause permits at most 1,000,000 scheduling iterations
and 500 ms on the kernel clock. The production observer sees op7 while the
Passive1 caller is paused outside the IRQ gate, and reads/logs an unchanged
coherent pending snapshot. These points do not promise observer scheduling
inside a physical nonpreemptible operation.

The RAM adapter executes the existing guarded controller's prepare, all49
fixed deny stores, finish, bounded Topology parser/reread and fresh Passive1
EROM audit. The descriptor table is a private copy of the complete public
source fixture. The actual controller runs `cold_passive::run`, its closed
`PassiveStore` token/value checks, posted readbacks, bounded assertion/release
loops, waits and final wrapper rereads. The engine retains the original epoch,
absolute deadline and bidirectional watermark floors, reaching kernel phase5.
DART stores remain49 per owner throughout Topology and Passive1.

Checked time is a private model: it is anchored to the kernel clock on its
first sample, advances100 ns per sample, and synchronizes only forward at cold
callback entry. Policy and controller share that same modeled history; the
original caller deadline is never changed. This makes sequence waits and
clock-regression controls repeatable. It does not measure physical delay,
wall-clock latency or the production caller's wall-clock behavior.

The main positive case starts with CR4 already at IOCTL/reset[0x21,0] and all
three D11s at[7,1]. The exact retained trace still contains CR4 PreReset0x23,
AssertReset1, InReset0x23, ReleaseReset0, FinalIoctl0x21, then one InReset7 for
each D11: eight stores. An independent case starts all D11s out of reset and
requires each PreReset0xf, AssertReset1, InReset7 branch: fourteen stores total.
Both finish at CR4[0x21,0] and every D11[7,1]. The test compares the complete
ordered typed-store traces rather than inferring success from final values.

Two failure cases stop after an operation error following the third CR4 store
and a regressed clock after the first CR4 store. Cached incomplete/error/event
records preserve the uncertain store flags and sample clocks. A repeated
PASSIVE1 is refused with no new callback, event or store. Final RAM wrappers
and exact trace prefixes prove no later action or rollback occurred. The public
Group wrapper returns AccessDenied after sealing, while retained error fields
identify the clock/operation failure. The successful case also rejects replay,
seals custody and preserves complete cached evidence. A separate floor case
retains the engine's first Clock refusal before its Topology callback.

The existing host-coupled transport tests separately exercise the per-operation
guard and wait failure matrix. The full-SVC RAM tests execute that controller
code too, but provide no Apple MMIO, physical enforcement, all-requester or
endpoint-isolation proof. CPU failure injections are test actions, not hardware
packet steps.

The userspace fixture runs the production `cold_progress::observe` function.
It uses real native SVC9/10 calls through syscall122, checks TLS preservation,
observes pending markers and unchanged coherent revisions, and publishes via
the actual bounded kernel ring helper. Separate real SVC requests prove
resource/slot/READ/epoch rejection and a spawned foreign process is rejected.
Private, authenticated opcodes0x100/0x101 hold the real handle table or kmsg
ring until the observer returns Busy. Opcode0x102 reports feature-only counts
from the actual TLS observation, native dispatch, common completion and TLS
return paths, then reads back at least five complete numeric pair records
from the actual kmsg ring after the observer joins. That final fixture report
may allocate readback buffers; it is outside the observer/query path. These
opcodes have no production route.

The test requires concrete runtime PASS markers, successful native process
exit, init's successful checks and normal kernel shutdown. Evidence contains
source hashes captured before execution, the dirty tracked diff hash, exact
commands/features, compiler identification, binary hashes and unfiltered build
and VM logs. Failed attempts must remain available. Rebuildable binaries,
images, bundles and Cargo output stay under `--out`; delete that task-owned
directory once its final consumer exits.

This is a bounded CPU integration test, not an allocation audit, scheduler
latency guarantee, universal nonwaiting proof, Apple IRQ/FIQ gate test or
physical enforcement result. The synthetic scheduling points do not establish
that an observer can run during a nonpreemptible hardware operation, all-CPU
stall, abort or reset. Existing host tests separately cover detailed register,
failure and concurrent-publication cases.
