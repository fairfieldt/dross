# Responsiveness on the VAIO: measurements

Branch `port/vaio-perf`. The goal is a desktop that feels immediate on the PCG-C1MSX (TM5800 at 867 MHz, 112 MB,
Mobility M6 on PCI, PIO disk). These tools measure first; the optimisation lanes (radeon-accel, pixels16, reclaim,
shared-toolkit, era, slim) are judged by them.

To measure a VAIO while someone is using it, use `perf.py observe` instead of a scenario:

```sh
python3 vaio/perf/perf.py observe --ssh 'ssh -i KEY root@ADDRESS' --samples 6 --interval 10
```

This only reads `/proc`; it does not open, close or focus apps, inject input, or change the
system. Each JSON line has the memory counters, aggregate CPU ticks and per-process CPU
ticks and mapped KiB. Mapped KiB may include shared pages counted in several processes:
don't sum it as physical use. `MemAvailable` is free plus the reported cache, not a
guarantee a particular allocation will fit. No command lines or environment are collected.

## 1. The damage copy's cost (`copy_cost.py`)

windowd composes each frame on the CPU into a canvas in RAM and then copies every damaged pixel into the display with
`write_volatile` (`Display::present_damage`). `oscar-copy-cost` runs that same function (`windowd::cost::copy`) for
four damage shapes: the whole 1280x600 screen, one text line (1280x16), one row (1280x1) and one cell (8x16), and the
same rows with `copy_nonoverlapping` beside it, so the memory's cost and the loop's cost separate. Targets:

| target | what it is |
|---|---|
| `vram` | the RV100/M6's video memory, 4 MiB in, through pcid, mapped as radeond maps the surface windowd draws into on the VAIO's desktop: device memory, so PCD\|PWT, uncached (the TM5800 has no MTRRs or PAT) |
| `scanout` | radeond's surface itself, taken over the scanout channel as windowd takes it (vaio-vm kit only), plus the PRESENT round trip windowd waits for after each frame |
| `display` | the firmware's framebuffer as the kernel hands it to a session: `Kind::Display`, which i586 paging maps **cacheable** |
| `memory` | ordinary RAM: the CPU's own copy speed |

On vaio-vm (KVM on voyage):

```sh
python3 vaio/perf/copy_cost.py vm      # builds on this Mac, boots on voyage, writes ~/dev/dross/results/vaio-perf-SHA-copy-cost-vm/
```

On the machine (nobody needs to be there; the camera reads the summary off the console):

```sh
python3 vaio/perf/copy_cost.py build
python3 vaio/xp.py boot target/i586/copy-cost.kernel target/i586/copy-cost.bundle --args end-hold=120 --watchdog-minutes 5
python3 vaio/screen.py snap            # within 120 s of the run's end: the six summary lines
```

The summary is one line per target and damage: windowd's loop (median ms), row copies (median ms), the loop's MB/s
and its first round (ms; Code Morphing translates code the first times it runs). `copy_cost.py parse LOG --out DIR`
makes the same tables from any log with `copy-cost:` lines.

vaio-vm results at c7245c6c2 (`results/vaio-perf-c7245c6c267c-copy-cost-vm`, the same kit booted by GRUB:
`results/vaio-perf-c7245c6c267c-copy-cost-machine-kit-qemu`), medians:

| target | whole screen 1280x600 | one text line 1280x16 | one cell 8x16 |
|---|---:|---:|---:|
| scanout / vram (uncached), windowd's loop | 90.8 ms (33 MB/s) | 2.34 ms | 0.013 ms |
| scanout / vram (uncached), row copies | 87.4 ms | 2.23 ms | 0.013 ms |
| memory, windowd's loop | 0.92 ms | 0.025 ms | 0.001 ms |
| memory, row copies | 0.17 ms | 0.005 ms | 0.000 ms |
| PRESENT round trip to radeond | 0.005 ms | | |

What these say, and what they don't: under KVM on voyage, the guest's uncached mapping stays uncached on host memory,
so each 4-byte store into the display costs about 115 ns, 100 times the cached copy, whichever loop does it. That is
the VM, not the machine: the M6 sits behind 33 MHz PCI, and only the machine's run gives its number. The cacheable
`display` mapping runs at memory speed in the VM; on the machine it would show what a cacheable mapping of video memory
gives, which is not what the desktop uses.

## 2. The trace: one input from the driver to the display, on the kernel's clock

The kernel keeps the last 8192 marks (32 bytes each, 256 KiB) in a ring (`kernel/src/trace_ring.rs`; the record and
the stages are `abi/src/trace.rs`). Any process adds one with the TRACE_MARK system call (180); the kernel stamps it
with its own clock, so a driver's, the window server's and an app's marks compare directly. Root reads the ring over
SSH as `/dev/trace` (from record N on: `/dev/trace/N`), and writes a scenario's own marks to it (lines of
`STAGE ID ARG ARG2`, stages from 20 on). It is always on, in every image: there is no flag, and nothing else changes
when nobody reads it. A mark is one system call that takes no lock and allocates nothing.

| stage | where | what it marks | ids that tie it to the next |
|---|---|---|---|
| INJECTED | `oscar-seat-inject` | the test injector is about to write a scripted input on the seat | the step's id; a pointer's place |
| INPUT | `dross_rt::seat::Seat::write`, in every seat writer (i8042d, usbd, acpid, the injector) | a driver hands an input to the seat, just before the write | the writer's count, the key's usage and release bit |
| SEAT | windowd, as it reads the seat | the window server takes the input | its own count: the serial of everything the input causes for a client; a pointer's place |
| DELIVERED | windowd's `flush_with` | the input written to a client's channel | the seat count, the client's connection |
| APP_INPUT | the client library (`window.rs` `poll`) | the app takes the input off its channel | the seat count (packet serial), its window |
| APP_PRESENT | the client library (`send_present`, `present_surface`) | the app sends a frame | the client's serial, its damage |
| PRESENT | windowd, on PresentShared / PresentSurface | the window server takes the frame | the frame it will be composed in, the connection, the client's serial |
| COMPOSE / COMPOSED | `oscar-windowd`'s render | composition into the RAM canvas starts / ends | the frame; damaged pixels |
| COPIED | `Display::present_damage`, after the copy's fence | the damage is in video memory | the frame; pixels copied; first and last damaged rows |
| SCANOUT | radeond, as it answers PRESENT | the display driver's answer, with the CRTC's current line (`CRTC_VLINE_CRNT_VLINE`) | radeond's frame; the line; the vertical total |
| MODE | radeond, at start and every 1024 frames | pixel clock, size and totals | |
| CURSOR | radeond's cursor thread, as it sets the M6's hardware cursor (`Cursor::moved`) | the pointer is on the display without a frame | the pointer's place, as SEAT's |
| LINE | the kernel (`platform/pc/irq.rs`), as a driver reopens an interrupt line | the line was shut 4 ms or more (its microseconds); the process is the driver that answered | the line |
| SCENARIO | the runner and the injector | a scenario's start (arg2 1), end (2), an app start (3) | the scenario's number |

`vaio/perf/marks.py` follows each injected input along these ids: INJECTED, the injector's next INPUT, the SEAT read
of the same key (or the same place and button), the client's APP_INPUT with that seat number, that client's next
APP_PRESENT, the PRESENT with its serial, and that frame's COMPOSE, COMPOSED and COPIED. The pointer, which windowd
draws itself, goes from SEAT to the first frame composed after it and before the next seat read; with the VAIO's
hardware cursor (vaio.toml's `cursor`; vaio-vm has none), also to the CURSOR mark at its place (`input_to_cursor`,
which the pointer budget then uses), since windowd's seat thread moves the cursor before its main loop reads the input. Glass is when the
scan reaches the frame's last damaged row, projected from SCANOUT's line and MODE's timing; where the driver reads no
line (QEMU's RV100 always reads 0) it is the copy's end, and the report says which it used. Whether the line read on
the M6 means what the projection assumes is what the camera check is for.

The stages a report gives for each kind of input: `driver_to_seat` (INPUT to SEAT: the seat's queue while windowd is
busy), `seat_to_app`, `app` (the app's work until it presents), `app_to_server`, `server_wait` (a present waiting for
the next frame), `compose`, `copy`, `to_glass`, and the totals `input_to_copied` and `input_to_glass`; for the
pointer, `seat_to_compose` in place of the app's stages.

Injected input skips the keyboard controller, the EC and the drivers: a run measures from the seat on. The stick's
own read cost on the machine is known separately (median 6 ms, i8042d).

## 3. The test injector (`oscar-seat-inject`)

One more writer on the seat in vaio.toml and vaio-vm.toml (the seat's channel has one more sender). It registers
`seat/inject` with the broker; unixd reaches it through init's view for root shells (`@unix-storage=view/unix-storage
%rules/unix-storage=seat/inject:seat-inject`, the path /dev/storage-survey takes on the phones), so only root, over
SSH, can open `/dev/seat-inject`. A script is a stream of 32-byte records (`SIJ1`, the time in microseconds from the
script's start, kind, flags, HID usage, x, y, id, arg): keys as boot-keyboard reports, the pointer at absolute places
(`Seat::tablet`), relative motion, wheel turns, and marks. The injector plays each at its time and marks it; a client
that disconnects leaves its script playing to its END. `vaio/perf/scenarios.py` writes the scripts.

## 4. Scenarios and the runner (`perf.py`)

| scenario | what it does |
|---|---|
| `idle` | nothing for 30 s (`--slow 3`: 90 s): what the desktop does by itself; no sample in the middle, so the runner's SSH stays out of it |
| `typing` | 200 characters into the Terminal at 10 a second (each key held 40 ms, Shift where needed), then Enter |
| `output` | `seq 1 3000` in the Terminal: a long output scrolling by |
| `scroll` | the wheel over the Terminal: 30 notches back and 30 forward at 12 a second |
| `drag` | the Terminal dragged by its title bar 300 right and 200 down over 1 s and back, twice, 60 moves a second |
| `pointer` | the pointer in circles of radius 150 round the screen's middle, once a second for 4 s, 60 moves a second |
| `launcher` | Super-Space opens the launcher and Escape closes it, five times, 1.5 s apart |
| `apps` | each app started with `open APP` (the launcher starts it as a click would) and closed, cold (first since boot) then warm; the Terminal warm only (the boot starts it) |
| `camera` | not in a default run: the camera check's flips (section 7) |

`clear` runs between them unmeasured. Places are the 1280x600 desktop's just after boot, with the Terminal where the
launcher first opens it (title bar at y 52, x 80 to 842); a lane that moves it changes `scenarios.TEXT` and `TITLE`.

Each run writes `~/dev/dross/results/vaio-perf-<sha>-<target>-<label>-<time>/`: `run.json` (what ran and the
`/proc/stat`, `/proc/meminfo` and `/proc/PID/stat` samples before, halfway and after each scenario), `trace.bin` (every record read),
`summary.json` and `summary.md`: per scenario and input kind, each stage's p50, p95 and max; frames, their intervals
and the refreshes missed while the input kept the display moving; compose and copy times; for the launcher the time
to the last frame of the burst each key sets off; launch times (to the new window's first frame, and to its last
present before 400 ms of quiet); CPU busy, and the ten processes that used most of it (from `/proc/PID/stat` before and
after, in 10 ms ticks) with the busy time no process was charged with; the interrupt lines shut 4 ms or more and which
driver answered; free memory before, during and after; and the draft budgets (section 6) met or not. Percentiles are
sorted[ceil(n p / 100) - 1], as the typing-latency branch's.

### An A/B for a lane, on vaio-vm

```sh
cd dross && python3 vaio/perf/perf.py ab BASE [HEAD]          # HEAD defaults to HEAD
```

It builds each commit for vaio-vm on voyage (`cargo xtask build vaio-vm --source SHA`, each with its own platform
state under `~/.local/state/dross/vaio-perf-ab/SHA/`), boots it, runs every scenario (apps: terminal, notepad,
settings), ends it, and writes `compare.md` and `compare.json` into the head's run directory: each metric's base, head,
change and ratio (the p95s in the markdown, all in the JSON). Both commits need this branch's trace and injector:
merge `port/vaio-perf` into the lane's branch and use `port/vaio-perf` (or the lane's merge base with it merged) as
BASE. One A/B at a time from a machine: a second waits for the first (two VMs on voyage would measure each other).
About 25 minutes, most of it the two builds. `--scenarios typing,drag` and `--apps all` narrow or widen it. Run
`ab BASE BASE` once to see how far two runs of the same commit differ before reading a small change as real.

A single run on a session that is already up:

```sh
cargo xtask run vaio-vm
python3 vaio/perf/perf.py run --label what                    # --scenarios, --apps, --compare OTHER_RUN_DIR
python3 vaio/perf/perf.py report RUN_DIR --compare BASE_RUN_DIR   # again, from the files
```

## 5. On the machine

Every piece is in the normal image: the ring is the kernel's, `/dev/trace` and `/dev/seat-inject` are unixd's, and the
injector is a line in vaio.toml. A VAIO image needs this branch merged into it, nothing more. Nobody needs to be at the
machine.

On Dross resident on the VAIO's disk, over SSH (the image's commit as `--source`; the run names its directory with it):

```sh
python3 vaio/perf/perf.py run --target vaio --ssh "ssh -i KEY root@ADDRESS" --source SHA --slow 3 \
    --scenarios idle --label idle                                # who uses the idle desktop's CPU, and long line shuts
python3 vaio/perf/perf.py run --target vaio --ssh "ssh -i KEY root@ADDRESS" --source SHA --slow 3 \
    --apps all --label machine                                   # everything; the apps last
```

Run `idle` a few minutes after start-up: the first minute's start-up work is not the idle desktop. The typing, output
and scroll scenarios click into the Terminal where it first opens (title bar at y 52, text at 460,330); start from the
desktop as the boot leaves it. For a resident session started with the standard platform commands:

```sh
cargo xtask build vaio && cargo xtask install vaio
cargo xtask run vaio                                           # waits for the resident trial to be confirmed
python3 vaio/perf/perf.py run --target vaio --slow 3 --apps all --label machine
cargo xtask stop vaio                                          # a shell's reboot, on the installed image
```

`--slow 3` triples the waits between scenarios, for the end marks and the idle scenario's length, not the input's
pace. The run writes `~/dev/dross/results/vaio-perf-<sha>-vaio-<label>-<time>/`; `perf.py report RUN --compare VM_RUN`
sets it beside a vaio-vm run. Where radeond reads a moving scan line from the M6 (not yet seen: the report's first line
says whether it did), glass is the scan reaching the last damaged row; otherwise the copy's end, as on vaio-vm. The
copy-cost kit (section 1) also prints what a trace mark costs there (`copy-cost summary: a trace mark N ns`).

## 7. Camera check (written, not yet run)

Whether the trace's glass is what the panel shows, with the C922 on pinkerton watching the VAIO's screen. Video only:
the camera is opened by name with no audio device (vaio/screen.py's `NAME:none`); nothing lists or opens a
microphone. `perf.py run --scenarios camera` copies `flip.sh` to the machine and starts it in the Terminal, then
injects 40 keys, 0.8 to 1.6 s apart, that turn the Terminal's text area bright (`w`: every line full of `#`, one
write) and dark (`b`: cleared) in turn. `camera.py` records the camera at 60 frames a second meanwhile, finds the
region whose brightness changes (or takes `--region X,Y,W,H`), finds each crossing of the midpoint between the dark
and bright levels, and fits

    camera time = a + b * injected time + c * (trace glass - injected time)

over the flips both see. The clocks' offset and the camera's own delay go into `a`, the clocks' drift into `b`; if the
trace's glass times are right, `c` is 1 and the residuals are about the frame quantization (5 ms RMS at 60 frames a
second). What it cannot see is an error the same for every flip. The user runs it, with Dross up on the VAIO
(`cargo xtask run vaio`) and the camera framing the panel (`python3 vaio/screen.py snap /tmp/framing.jpg`):

```sh
python3 vaio/perf/camera.py run --slow 3       # ~/dev/dross/results/vaio-perf-camera-<time>/: video, run, flips.json, camera.md
python3 vaio/perf/camera.py analyze RESULTS/video.mkv --run RESULTS/run --region X,Y,W,H   # again, by hand
```

## 8. What the trace costs

One mark is one system call that takes no lock and allocates nothing; the ring is 256 KiB of the kernel's static
memory (0.23% of the VAIO's 112 MB), the same whether anyone reads it or not. Measured on vaio-vm (KVM on voyage, the
copy-cost kit at 63400b7eb, `results/vaio-perf-63400b7eb095-dirty-copy-cost-vm`): **a mark takes 433 ns**, a clock
system call 355 ns (medians of batches of 64). How many marks a desktop makes (`results/vaio-perf-60b37f5cacf5-vaio-vm-baseline-20261212T222455Z`
and `...-63400b7eb095-vaio-vm-idle-split-...`, not counting the injector's and the runner's own):

| scenario | marks a second | CPU on vaio-vm at 433 ns a mark |
|---|---:|---:|
| idle | 1.2 (all LINE, atad's) | 0.00005% |
| typing, 10 keys a second | 189 (about 20 a keystroke, press and release) | 0.008% |
| pointer circles, 60 moves a second | 352 | 0.015% |

A keystroke's 20 marks are about 9 us beside its 4.3 ms from the seat writer to the copy's end (0.2%). On the
machine a mark costs what a system call costs on the TM5800, not yet measured: the copy-cost kit prints it
(`copy-cost summary: a trace mark N ns`). At ten times the VM's cost the busiest scenario would spend 0.15% of the CPU
on marks. The ring holds 8192 records: 23 s of the pointer scenario, the runner reads it every second or two.

## 9. Desktop trials: compare like with like

Saved 112 MiB vaio-vm trials, `results/vaio-perf-60b37f5cacf5-vaio-vm-baseline-20261212T222455Z` and
`results/vaio-perf-ac47be6a566c-vaio-vm-baseline-merged-20261213T000351Z` (`compare.md` in the latter).
These are whole-image snapshots, **not** a controlled estimate for a single change. The VM's scan line stays
zero; “shown” here means copied, not light from the panel.

| metric | baseline | merged |
|---|---:|---:|
| key press to shown, p95 ms | 4.780 | 4.579 |
| wheel to shown, p95 ms | 1.591 | 1.053 |
| dragged pointer to shown, p95 ms | 80.928 | 17.521 |
| drag frame copy, p95 ms | 60.984 | 12.735 |
| missed refreshes during drag | 232 | 72 |
| free pointer to shown, p95 ms | 0.132 | 0.139 |
| terminal warm first frame, ms | 1136.5 | 1057.4 |

The drag crossed the two-refresh target; the warm Terminal missed 500 ms in both. Do not infer that every
launch improved. Use a fresh boot of each image, the same Terminal placement, app list and power policy.
First repeat the unchanged build, then alternate base and candidate. Keep each `run.json`, trace and report.
Compare per-input sample counts and missing frames as well as percentiles: an input that never reached a frame
has no latency sample. Do not pool cold and warm launches. Suggested resident trial (operator only):

```sh
python3 vaio/perf/perf.py run --target vaio --ssh "ssh -i KEY root@ADDRESS" --source SHA --slow 3 \
    --scenarios idle,typing,output,scroll,drag,pointer,launcher,apps --apps terminal,notepad,settings --label trial1
```

Read the report's lost-record count, scan-line/proxy description, CURSOR samples, idle CPU and longest
non-disk interrupt shutdown alongside the timing table. Keep these hardware trials separate from the VM runs.
