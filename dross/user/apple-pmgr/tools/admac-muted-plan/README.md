# Post-deny muted ADMAC policy

This no_std core now runs in the sole shared PMGR owner through its fixed
private native adapter. It has no native entry point or public app route of its
own. See [the native composition](../../MUTED.md).

PostDeny requires the accepted off leaf. Waking admits its bounded transition.
PoweredReadOnly requires the active leaf. Every other raw word stays bound to
the accepted post-deny image, including AP88 Low, SID2TCR0/TTBR0/enable4 and
error mask0. The policy checks epoch/session/source, increasing captures and
capture times within each call. It never reapplies the old off-state deny guard
after wake. All failures consume admission and retain resources without rollback.

The plan visits SIO_BUSIF, SIO, SPI_P and AUDIO_P before the leaf. The accepted
deny preimage already requires these parents active; a changed parent fails
rather than triggering recovery. One leaf store and at most4096 polls/10ms
precede two SRAM-size reads, inside the caller's deadline of at most100ms.
These sizes and phases establish no DMA idle/drain/capture/playback proof.

Run `cargo test --manifest-path dross/Cargo.toml -p admac-muted-plan` with a
task-owned target directory. Seven model tests cover every successful-path
operation failure/timeout/clock reversal, closure at every guard, all54 raw
words, binding/replay errors and stuck transitions. Production fresh-read and
shared-engine tests additionally live in `apple-pmgr`.
