# Scripted typing measurements

This diagnostic runs real Notepad, Scrawl and Six handlers, plus an isolated
`TextArea::lines(2, 10)` control. The field is a control comparison, not a full
Webb application measurement. Each case uses the same 800×600 requested window,
fonts, and 1, 100 or 1000 repetitions of a 45-byte paragraph. Actual geometry may
be clamped on small displays. The native Five display has room for these windows. Editors keep their default
initial insertion positions; this suite does not normalize start/middle/end
positions. The repeated-paragraph fixture is simpler than a typical document.

Ten warmup edits precede 100 measured edits, alternating insertion and Backspace.
Each edit must produce a frame and the expected text length/dirty state; every
pair restores the original text. Checks and CSV output run outside measured
intervals. Native inputs are spaced by varying 80–179 ms waits; these can end
early on backend events. There is no fixed-rate throughput or USB latency claim.

## Host

From the repository root:

```
cargo run --release --manifest-path dross/desktop/Cargo.toml -p oscar-typing-cost --example typing --target-dir target/typing-measurement > results/typing-host.txt
python3 dross/desktop/typing-cost/summarize.py results/typing-host.txt --json results/typing-host.json
```

Headless measurements include CPU rasterization and damage copies into a simulated
front buffer. They exclude native IPC, compositor work, framebuffer writes and
physical display timing. They acknowledge immediately; zero acknowledgement
counts in these logs are expected.

## Native Five

Build on the controller before taking a lease:

```
python3 dross/rv64/measure-typing.py --out target/typing-measurement --evidence results/typing-build
```

Then follow `gpuq rules` and `dross/stability/HARDWARE.md`. Inside the granted
Five lease and `unmatched-board` lock, run:

```
python3 dross/rv64/run-typing.py --image target/typing-measurement/typing.Image --out results/typing-five --port /dev/cu.usbserial-211201 --seconds 900
```

Without `--port`, the runner uses QEMU to check the scripted native path. QEMU
provides correctness evidence, not Five performance numbers. Board mode warm
resets the powered board, loads a RAM-only CPU desktop without disk modules,
waits for diagnostic completion, then sends Ctrl-D and verifies normal cleanup.
The board stays powered and halted. Release gpuq after verifying cleanup.

This is the CPU compositor, not the production OpenGL compositor. No disk,
filesystem, networked app, physical keyboard or external process participates
in the editing workload. A diagnostic parent window creates a fresh child for
each case. Additional child windows and user input are not supported during a run.

## Columns and interpretation

- `dispatch_ns`: synchronous `Ui::type_text` or `Ui::input` call.
- `handler_ns`: application event handlers, including any frames they call.
- `layout_ns`: time between frame entry and layout/reveal completion.
- `prepare_ns`: frame state synchronization, cursor/overlay and damage preparation.
- `paint_ns`: CPU rasterization of all submitted window damage.
- `publish_ns`: backend presentation call, including damaged-pixel copies and IPC.
- `first_publish_ns` / `last_publish_ns`: publication return relative to edit start.
- `settled_ns`: client quiescence after all its frames have been acknowledged.
- `frames`, `damage_pixels`, `rects`: sums across EVERY publication for the edit,
  including extra frames inside handlers. Pixels can repeat across frames.
- `acks` / `last_ack_ns`: observed not-ready → ready transitions, not display flips.
- `started_ns`: native monotonic time shared with the diagnostic compositor.

Handler/dispatch timings overlap frame phases: do not add all columns together.
Some layout occurs inside dispatch/handlers rather than `Ui::frame`. Timing hooks
are default no-ops in ordinary backends; only the diagnostic reads the clock.
Measurements include observer overhead. Native clock resolution is recorded in
raw values; do not treat sub-resolution differences as meaningful.

FrameDone can precede CPU composition. It does not prove the character was drawn.
`oscar-typing-windowd` buffers timestamps for composition and framebuffer
submission, flushing only when the diagnostic's windows have closed. It keeps
normal compositor scheduling and acknowledgement behavior. Timestamp matching in
`summarize.py` only identifies candidate frames; without a per-edit scene ID or
pixel observation it does not prove which frame contains the edit. No timestamp
here measures physical scanout or photons. An instrumented OpenGL renderer and
screen observation are still needed for a comparable visible-update benchmark.

Preserve logs, commands and hashes in `results/`; delete task-owned build output
and images after the runner and any VM have stopped. The build manifest contains
image/module hashes. Preserve the tested source in Git as well: the base HEAD
alone does not identify uncommitted diagnostic additions.

## OpenGL comparison

After building the CPU image, provide a Mesa SDK and matching RISC-V musl loader:

```
python3 dross/rv64/measure-typing-gl.py --out target/typing-measurement --evidence results/typing-gl-build --mesa /path/to/mesa-sdk --loader /path/to/ld-musl-riscv64.so.1
```

Inside the granted Five lease and board lock:

```
python3 dross/rv64/run-typing.py --image target/typing-measurement/typing.Image --initrd target/typing-measurement/gl/bundle --completion-marker 'typing-cost all checks passed' --out results/typing-gl-five --port /dev/cu.usbserial-211201 --seconds 900
```

This builds the production GL compositor, gpud and Unix server, with a minimal
read-only root containing their libraries. The runner rejects CPU fallback and
requires the AMD CEDAR renderer. Compare client builds using identical GL modules
and Mesa/loader inputs. GL runs do not emit the diagnostic CPU compositor's frame
trace; publication/acknowledgement still do not establish physical visibility.
Use a new evidence/output directory for every run; existing logs are preserved.
