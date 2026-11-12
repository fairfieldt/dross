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
a different resource and a write-only resource. These exist only in the CPU
fixture. The real `cold_control::Controller` and policy run BEGIN/CHECK over
owned ordinary RAM register arrays; there is no MMIO constructor in that
backend. No DART table/PTE or map-capable owner can be created by the fixture.
A private gate and bounded cooperative scheduling points expose the actual
engine lock during BEGIN and the actual view/engine locks during CHECK.
Each pause permits at most 1,000,000 scheduling iterations and 500 ms on the
kernel clock; the original caller deadline remains unchanged.

The userspace fixture runs the production `cold_progress::observe` function.
It uses real native SVC9/10 calls through syscall122, checks TLS preservation,
observes pending markers and unchanged coherent revisions, and publishes via
the actual bounded kernel ring helper. Separate real SVC requests prove
resource/slot/READ/epoch rejection and a spawned foreign process is rejected.
Private, authenticated opcodes0x100/0x101 hold the real handle table or kmsg
ring until the observer returns Busy. Opcode0x102 reports feature-only counts
from the actual TLS observation, native dispatch, common completion and TLS
return paths, then reads back at least three complete numeric pair records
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
