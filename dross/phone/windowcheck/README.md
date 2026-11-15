# Finite native window and touch check

The CPU supervisor launches the accelerated `oscar-windowd-gpu` in a separate
process. Original GPU, firmware and display authorities move to that child;
the supervisor never maps the display or initializes the GPU.

Two OSCR windows use shared CPU surfaces and Present/FrameDone credits. The
compositor sends a private, one-shot `CPRD` receipt only after its first actual
completed GPU presentation and display copy. The supervisor validates the
receipt and channel closure before giving a separate `qcom-touchd` process the
touch grants. FrameDone alone cannot start the touch sensor.

The worker is the phone's touchscreen driver, `qcom-touchd` (dross/user/qcom-touchd), given the touch grants the
kernel publishes (power profile 4, I2C12's registers, the attention interrupt and the five pins), a seat and a
`service/stop` channel, as init gives a service run. Its seat is this check's channel: the check passes each input on
to the window server's seat and checks the driver's seat protocol (`src/touch.rs`): a cancel first, then complete
TouchFrames from device 1. Half a second after the first lift that follows contact (or 32 s after start) the check
writes `stop`: the driver quiesces the engine and the sensor, cancels contacts still down, and must exit 0 and close
its seat. Windowd converts primary touch to pointer down/move/up and uses cancellation without activation.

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

The controller builds with the in-repo native std: `python3 dross/toolchain/build.py --arch aarch64
dross/phone/windowcheck/Cargo.toml`, and its relay and admission tests run on the host with `cargo test`. The
compositor, `oscar-windowd-gpu` with the `turnip` feature, needs the qualified private Turnip SDK: build the whole
check with `capture.py` on a machine that has it. Keep exact
module, source, archive, configuration and hardware receipts in the primary
`results/oneplus-6/port-20261111/` tree. No hardware command is run by the capture
tool.
