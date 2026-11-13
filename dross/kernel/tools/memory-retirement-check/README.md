# Ordinary page retirement

The kernel transfers exclusively owned `Kind::Pages` backing into a preallocated
FIFO node at the existing last-reference boundary. Safe points release at most
256 frame slots per batch. A fixed tail watermark completes pending work before
return to user mode or ProcessExit publication, preserving account-credit and
immediate replacement-allocation semantics.

The queue adds no translation invalidation or device-stop authority. Existing
mapping/DMA references must already permit final release. Paged/shared/COW,
contiguous/device backing, page tables, heap segments and other masked work are
outside this change. Allocation-pressure fallback remains synchronous and opens
no interrupt window; neither batches nor global-lock waits have a native bound.

Reproduce the custody model from the checkout root:

```sh
python3 -B dross/kernel/tools/memory-retirement-check/generate-host.py \
  --out target/apple-m2/memory-retirement-host/source
cargo test --offline \
  --manifest-path target/apple-m2/memory-retirement-host/source/Cargo.toml \
  --target-dir target/apple-m2/memory-retirement-host/cargo \
  -- --test-threads=1
```

The host model imports the actual queue and account code and extracts the actual
allocation/rollback/Drop bodies. Its frame allocator, clock, heap and scheduling
hooks are stubs. Run it serially because the fixture shares process-wide state.

Run the actual four-core ARM64 guest separately, with fresh output paths:

```sh
python3 -B dross/kernel/tools/memory-retirement-check/check-cpu.py \
  --work target/apple-m2/memory-retirement-cpu \
  --out /path/to/primary/results/memory-retirement-cpu
```

This QEMU-only feature refuses Apple boards. It releases real 768 MiB objects
through handle-close and child last-map/process-exit paths, verifies exact
credits and immediate replacement, and retains 8 MiB readers on three other
CPUs. The unchanged 100 ms RAM cutoff must expire while actual release work is
pending. A separate 64 MiB backlog checks idle-loop progress.

`make-control.py` generates an isolated source-only control that completes at
the synchronous destructor boundary. It is a behavior control, not an identical
old kernel. Keep it outside production; no runtime selector exists.

Three candidate and three control runs are recorded under
`results/apple-m2/20261110-preflight/kernel-retirement/` in the primary checkout.
Observed cutoff lateness was 0.54–2.79 µs with pending candidate work and
1.06–1.47 ms after control retirement completed. Whole close/exit calls still
took about 1.44–1.54 ms for the candidate. Observer sleeps and diagnostic gaps
are recorded separately. These are guest responsiveness samples, not throughput
gains, M2 timing limits or protected-speaker admission.
