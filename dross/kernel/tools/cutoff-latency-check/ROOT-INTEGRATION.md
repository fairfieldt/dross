# Root integration receipt

The chain c6c00e2b..b04d0268 was cherry-picked onto Root
4ec0a28db98b2ff1d7edbbc8f8d0b416cfd12a9e without conflicts. Older runtime
commits were excluded. ABI, SIOdeny bootstrap/descriptors, consuming @! handoff,
and all-stream PCIe cold sources retain Root versions. Historical audit reports
bind their original sources/ELFs, not this integration.

Fresh evidence: results/apple-m2/20261110-preflight/cutoff-root-integration/.
The first normal ELF failed the 784-byte guard: 800 bytes including a separate
clock frame. Explicit clock inlining removes that frame; the new measured graph
requires 768 bytes. The reserve stays 784. This is stack admission evidence,
not a throughput improvement or physical latency measurement. The audit also
checks emitted ordinary TPIDR untagging before Rust and its offset_of binding.

## Later Root-owned first native cohort (not executed here)

native-low-cohort.conf is the exact accepted feaf0aa1 cohort config, SHA256
4832467b5df949b3cc2ddf89d27f3ce54f0df68e9950807a5cb21f969e830e5d.
Preserve its whole wired recovery graph, ADMAC off/AP88 low prerequisite,
syscall118 SID2 deny owner and consuming @! handoff. Rebuild every module and
normal kernel/production init from the reviewed integration. Do not use audit-test,
cutoff-fixture, smoke/destructive images, or old artifacts. Freeze the three
runner input hashes, bundle readback and ELF identities before any later launch.
External watchdog stays 60s; guest watchdog seconds and runner runtime stay 0;
noHigh, readonly storage and no-camera remain unchanged.

Existing runner shape (Root only, later):

```sh
python3 -B dross/aarch64/apple/capture-network.py \
  --ticket "$TICKET" --inputs "$TASK_INPUTS" \
  --out "$PRIMARY_RESULTS/audio/guarded-low-native-1" --runtime 0 --no-camera
```

The existing low client runs one fixed 100ms check on CPU0, then the unchanged
deny owner runs. Record network recovery, LOW and SID2 verdicts separately.
Acceptance label: PASS_NATIVE_ALREADY_LOW_TIMER_LATCH_AND_SID2_DENY_RECOVERY.
Always append URGENT_WINDOW_DELIVERY_UNOBSERVED. Missing records are nonpasses.
The runner observes at 12/24/36/48s; probe.py arms the external 60s WDT.
Historical prepare-ro-probes is receipt-pinned and cannot compose this image.

Snapshot cpu/daif are latest Gate metrics, potentially overwritten by QUERY;
they are not saved interrupted PSTATE. QUERY can consume pending expiry. This
client therefore proves neither independent pre-query completion nor guarded
window delivery. A later bounded latency client could use one epoch and at most
32 fixed 100ms checks, stop on uncertainty, record a pre-query clock and prove
low_completed <= pre_query independently, with reviewed urgent/window/pending
instrumentation. That client is not implemented. MEM_READ/WRITE allocate kernel
buffers and must not be described as wholly preallocated kernel workloads.

Native Apple routing/comparator behavior, MMIO/DSB completion, remote Gate
hold latency, GPIO/PMGR raw-page custody, electrical mute, native stack behavior,
uncovered paging/GC, SError/debug remain unknown. The synchronous terminal
path makes no Low attempt, acknowledgment, reclamation or reset. A fault/hang
can prevent Low. No physical bound, fault tolerance or native High is admitted.
