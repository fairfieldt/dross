# Finite native window IPC check

This CPU-only controller launches the actual `oscar-windowd-gpu` in a separate
process. It does not link Mesa, Adreno or a Vulkan provider, call GPU admission,
or map the display. Bootstrap channel writes move the original GPU, firmware
and display authorities into the child; no duplicate GPU owner is created.

Two real OSCR `Window` clients in the controller obtain shared CPU memory,
update checker patterns and follow Present/FrameDone credits. A separate trusted
seat channel delivers pointer events. FrameDone establishes a server-owned
snapshot and is deliberately not treated as GPU completion.

A fixed private `compositor-report` channel supplies the distinction. The child
counts only actual completed GPU presentation closures. It reports that count
only after normal protocol termination, bounded renderer drain, object
retirement and actual CP halt / GMU slumber-reset. The controller requires two
or more completed presents, the valid fixed receipt and child exit0. It cannot
kill the child or destroy its GPU objects. Errors park the controller and retain
the child/lifetime graph until the independently qualified 15/18-second boot
guard resets the board.

This is a finite qualification of separate window-server and client processes,
not a long-lived session or touchscreen proof. Its seat events are injected;
firmware DPU scanout remains unchanged and presentation uses completed GPU
readback followed by CPU framebuffer copies. The clients have two connections
inside one CPU process; this does not claim two independent application
executables.

Build with the private Dross SDK and native `user.ld` linker script used for
`native-turnip`. The child uses its qualified Turnip archive environment; this
controller needs only the CPU C runtime. Keep exact module/config/source hashes
and hardware receipts under the primary `results/oneplus-6/port-20261111/` tree.
