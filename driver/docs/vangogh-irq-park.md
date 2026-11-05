# Van Gogh retained IRQ worker

The Van Gogh adapter keeps one IRQ worker alive across retained suspend and
resume. Acknowledged park excludes that CPU consumer before hardware shutdown;
an exact epoch permit restarts it after hardware restoration. The existing
GUI idle gate, device shutdown and PCI/IOMMU ownership checks remain separate.

## Ownership and ordering

After the server excludes requests and drains client work, the adapter drains
all ring fences under its existing 500 ms deadline. It then requests park
before the first SDMA, GFX or PSP stop. The owner waits up to 100 ms for a
matching epoch ACK. Missing ACK or a sticky worker error refuses the transition
while hardware, thread, context, IRQ handles, domain and backing remain live.
The server retains its request/cleanup gate for reset recovery.

The worker checks requests around its normal 50 ms event wait and after the
complete imported IH processor returns. It publishes park only after callback
processing and locks finish. While parked it accesses protocol atomics and
sleeps; it does not access device/ring/IH backing, consume notifications or
invoke callbacks. Suspend performs no thread join, thread-list synchronization
or replacement-thread creation.

GMC, IH, PSP, interrupt sources, SMU, GFX and SDMA restore while the worker is
parked. Existing polling waits do not require that consumer. The owner then
permits exactly the parked epoch and requires its Running ACK within 100 ms,
before the existing IB and MSI validation. An error cannot be cleared by
resume. A late ACK cannot revive a failed transition. A Running-ACK timeout
after permit can leave a late-running worker on restored hardware; the gate
and backing still remain retained.

Epoch errors, failed event waits, negative handler results and sixteen
explicit VMC/UTCL2/DF/CP/SDMA0 fault sources latch the first error. Unlisted
interrupts retain their normal behavior, including SDMA_FROZEN 245. Van Gogh
requires the configured IH1/IH2 sizes to be zero; their self-vectors are
rejected before the vendor callback can enqueue unsupported detached work.
Other ASICs retain their existing dispatch behavior.

This ACK proves CPU consumer exclusion, not DMA drain, IRQ health, posted-write
completion or permission to dismantle an IOMMU domain. The Linux IH restart
loop is unchanged and can stall in a callback, lock or MMIO operation. A stalled
worker cannot ACK; the owner's deadline provides refusal when it can run,
not cancellation or a hard real-time bound on hardware access. The retained
failure wait is intentionally indefinite. Final device close still joins once
and has no new total-time bound; a failed join retains backing.

## Native evidence

The functional source checkpoint is `db1ec818e4cc454bd921e2163f9e17aa1106313d`.
It changes only `shim/core/vangogh.c`, `shim/core/ring.c` and the private
`shim/include/vangogh_irq.h`. The IRQ protocol adds no register operation,
firmware message, clock policy, reset, selector operation or runtime option.
The checkpoint also carries frozen 123's GFX diagnostic into its parent
baseline: one existing GRBM result per idle iteration, plus the pre-GFX and
idle-refusal SMUIO snapshots. Those snapshots are observations, not a wake or
exclusion guarantee. The frozen musl GPUD is SHA-256
`c6417564f0253343147da7bef7d5eefcd5c3d5533fa68a78323cdc99fb6c9f8c`.
Source, compiler inputs, compiled-path checks and CPU fixtures are in
`results/deck-20261104/gpu-irq-park-2`.

Boot 136 acknowledged Parked(1) at 50.693426 s before its first IP stop, then
refused the unchanged GFX idle gate after 8,319 existing GRBM reads, first and
last `0xa0003028`. It did not reach PCI, kernel entry or resume. This shows that
the IRQ CPU consumer need not be running for that aggregate busy state to
persist. It does not identify its cause. Evidence is in
`results/deck-20261104/boot136/{IRQ-park-proof.json,native-failure-log.txt}`.

Boot 138 used the same GPUD, kernel and payloads as 136, removing only the
framebuffer Hold invocation from init. It completed this D0/NoWrite control:

| Observed milestone | Guest time (s) |
|---|---:|
| Parked(1) | 50.698690 |
| GPU suspend completed | 50.746295 |
| Kernel NoWrite restored, flags 1 | 52.651174 |
| Running(1) | 53.758566 |
| GPU resume completed | 53.761955 |
| Exact platform ACK | 60.687450 |
| Same Vulkan client, exact pixels | 90.061817 |
| Fresh window check | 106.608773 |

An independent 1 MiB Ethernet round trip matched SHA-256 in both directions.
The machine returned to SteamOS without a forced reset. Evidence is in
`results/deck-20261104/boot138/{acceptance.json,IRQ-park-proof.json,native-full-proof-log.txt,ethernet-after.json}`;
the exact image and init-only difference are in
`results/deck-20261104/gpu-irq-park-nohold-image-138-1`.

This accepts the park/resume protocol and retained rendering in that NoHold
D0 control. It does not establish a cause for intermittent GUI refusals or
accept Hold/Release, PCI D3, physical S3, FACS wake, post-transition physical
input or a clock-policy improvement. Removing the Hold invocation also
changes helper execution, mapping lifetime and timing, so the comparison does
not isolate framebuffer traffic. A rebuild with different ABI/RT inputs needs
its own ELF identity and native acceptance.

Boot 141 supplied that acceptance for the primary `64dd123` rebuild, SHA-256
`b6d0be3c3783a4871b7e6576fea27747083dc92435f816f5b3d5269b5d6ebf9b`.
Only GPUD changed from the exact 138 image. All driver/C inputs matched the
earlier freeze; three ABI/RT source inputs and build context differed. It
acknowledged Parked(1) at 50.697777 s, completed GPU suspend at 50.745817 s,
acknowledged Running(1) at 53.756516 s and completed resume at 53.759926 s.
The NoWrite boundary with `flags=1`, exact restored ACK, retained Vulkan pixels,
fresh windows and independent 1 MiB wired transfers all passed. SteamOS
returned without a forced reset. Evidence is in
`results/deck-20261104/boot141/{acceptance.json,IRQ-park-proof.json,native-full-proof-log.txt,ethernet-after.json}`;
the matched package/source comparison is in
`results/deck-20261104/gpu-irq-primary-image-141-1`. The same NoHold D0
qualifications apply: this accepts the integrated IRQ protocol and retained
recovery, without identifying the GUI-busy cause or a DPM benefit.

## CPU and compiled-path checks

The frozen ASAN/UBSAN fixture includes the actual worker and adapter lifecycle,
exact dispatch/fence bodies, unchanged Linux IH loop and IV decoder, and the
installed RLC table. Controlled hardware fakes exercise eight same-thread
cycles, absence of backing/notification access while parked, request races,
blocked locks/callbacks, IH floods, sticky faults, every restore-stage failure,
late/missing ACKs, invalid epochs and non-Van-Gogh dispatch. An independent
32,772-vector fixture checks the unchanged GUI predicate and installed read
route. These CPU checks do not simulate full cold hardware initialization.

The archive's `cpu-tests.sh` and `cpu-regression123.sh` reproduce the fixtures
in the existing kbuild directory `/tmp/deck-rlc-idle-order-1`. Both use finite
shell timeouts and sanitizers. `verify.py` checks archived source and artifact
hashes; `COMPILED-PATH.md` records native call order. Do not run the canonical
musl script against another agent's build directory: use an independent Cargo
target and output path for integration.

## Linux callback contract

At imported Linux 7.3-rc7 commit `24a19b953e2a`, ordinary non-S0ix suspend calls
IP suspend callbacks without a generic post-callback `is_idle` or
`wait_for_idle` check. GC10's callback runs queue unmaps and CP halt, but some
helper failures only log and CP halt polling can time out while the callback
still returns zero. Its success is not a complete hardware drain certificate.
The native post-`hw_fini` GUI gate is an additional requirement and stays
unchanged. Its presence in the vendor function table alone does not show that
Linux invokes it during ordinary suspend.

Linux also suspends its DRM display state and applies its configured gating
lifecycle. Native retained cycles keep the firmware DCN/GOP stream, and the
native gating permission mask is zero. Kernel framebuffer Hold excludes
configured CPU pixel stores; it does not stop scanout or independently prove
GFX-domain wake ownership. These differences are observations to investigate,
not permission to enable gating, skip a guard or write VRAM as a workaround.

Exact source ranges, hashes, native phase comparisons and the qualified Stock
reference are in `results/deck-20261104/gpu-linux-suspend-contract-audit-1`.
The physical Stock devices/deep capture used Valve Linux 6.11.11, not the
imported 7.3-rc7 source. Its positive callbacks and D0 endpoints do not prove
D0 throughout, physical S3 or a cause for the native throughput gap.
