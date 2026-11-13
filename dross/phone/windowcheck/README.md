# Finite native window and touch check

The CPU supervisor launches the accelerated `oscar-windowd-gpu` in a separate
process. Original GPU, firmware and display authorities move to that child;
the supervisor never maps the display or initializes the GPU.

Two OSCR windows use shared CPU surfaces and Present/FrameDone credits. The
compositor sends a private, one-shot `CPRD` receipt only after its first actual
completed GPU presentation and display copy. The supervisor validates the
receipt and channel closure before giving a separate `qcom-touchd` process the
Cold5 authority. FrameDone alone cannot start the touch sensor.

The worker publishes a complete seed, then complete contact snapshots for up
to thirty seconds, ending half a second after a lift that follows contact.
Completed touch polls pet the probe watchdog for up to 60 s after arming
(`kernel/src/platform/aarch64/qcom_watchdog_runtime.rs`). NoFrame sends nothing; an empty snapshot means lift. Records carry a
fixed version, epoch, sequence and timestamp. The supervisor alone writes the
trusted OSCR seat. Windowd converts primary touch to pointer down/move/up and
uses cancellation without activation when the worker ends or fails.

Boundary frames are never coalesced or silently dropped. Decode, worker,
window-protocol and seat-backpressure failures converge on a bounded prioritized
cancel attempt and GUI lifetime closure. A rejected terminal cancel remains
pending for that attempt. Missing clean shutdown evidence retains the owner
graph until the independent boot watchdog resets the board.

Success requires a real completed-presentation startup receipt, complete worker
seed/terminal stream and exit0, FrameDone credits, final `CPGM` proof after real
GPU drain/CP halt/GMU stop, and compositor exit0. An idle automatic test proves
this process integration; real contact coordinates and GUI interaction have
separate hardware receipts. Presentation remains GPU readback followed by a CPU
copy to the firmware framebuffer.

Build with `capture.py` using the qualified private Turnip SDK. Keep exact
module, source, archive, configuration and hardware receipts in the primary
`results/oneplus-6/port-20261111/` tree. No hardware command is run by the capture
tool.
