# Notepad model cohort and native review

`oscar-notepadcheck` is a private test binary. It runs real Notepad UI code with
Headless rendering and synthetic keys, through Save/Open prompts. Files use the
same filesystem-service adapter as the shipping app: temporary file, write,
sync, rename, directory sync. The checker destroys the saved UI and opens a fresh
app, then compares the document with per-run, per-cycle content. It never replaces
an existing scope directory. Eight cycles mix layout, editing, file sync and fresh
app creation. Two warmup cycles are excluded from the six reported measurements.
This is not a multi-app system soak, window-server test, physical HID acceptance,
or reboot persistence test. Host tests use a model store; they do not exercise fsd.

Build from this checkout with a task-owned Cargo target directory:

```
cargo build --manifest-path dross/desktop/Cargo.toml -p oscar-notepad --features app --bin oscar-notepadcheck --target x86_64-unknown-none --release
python3 dross/stability/notepad_cohort.py prepare --out target/notepad-cohort --module init=PATH --module usbd=PATH --module fsd=PATH --module oscar-notepadcheck=PATH --module NotoSans-Regular.ttf=dross/desktop/fonts/NotoSans-Regular.ttf
```

The preparer only writes init configuration and a hash manifest. Supply matching
VM modules and use the existing `stage-image.py` / UI QEMU machinery with a NEW
generated ext4 image containing `/home`. Do not attach a host device, an existing
user image, or a USB passthrough device. The preparer accepts x86_64 ELFs only;
its VM fixture flag is a guard against accidental use, not a security boundary.
`check-timeout 120000` bounds the native check; filesystem operations retain their
production 60 s deadlines. Preserve the guest log outside target before cleanup.

```
python3 dross/stability/notepad_cohort.py summarize GUEST_LOG
```

The summarizer requires exactly cycles 0–7 and one completion, rejects failure
markers, and reports raw elapsed times and post-drop checker heap. It makes no
leak verdict: service/kernel pages, handles and warm caches require separate
measurements. There is no claim of a completed guest run from preparation or a
successful cross-build. Host negative controls reject denied saves, missing files,
stale/corrupt reads, duplicate/out-of-order cycles and incomplete completion.

## Root-owned physical cohort preparation

Keep the current full-desktop builder and its source/hash qualifications and
existing deadlines. Do not add this model check to an installed native image.
Actual native deployment and all hardware controls require Root review.

Use the existing external SanDisk filesystem UUID
`5427c868-97ce-40d8-8ada-0cab94b35735`, partition 2 ext4, only after Root verifies
identity. Preserve Deck and user data. No partition, format, device-write or
internal-SSD step is part of this task. Root should allocate a new acceptance
subdirectory, narrow the app's directory capability to it, and record its full
path before any app write; never reuse a model fixture scope.

For each native cohort, record source and bundle hashes, exact commands, boot ID,
app/file paths, expected byte hashes and observed results. Keep these independent:

- Physical matrix: each actual keyboard, pointer, hub and USB2 path; normal app
  typing, navigation and chooser use. Synthetic seat events cannot fill this row.
- App persistence: type unique text in Notepad, Save via normal UI, close, launch
  a fresh app, Open and inspect it. On the next boot Open the previous file BEFORE
  any save, verify its content, then Save As a new scoped copy and read it back.
  Repeat with Scrawl. Raw block integrity is a separate check.
- Mixed sessions: interleave terminal, editor, file chooser and existing qualified
  graphics workloads; record start/end and per-action latency, failures, and owned
  process cleanup. Run the existing GPU lifetime checks without changing gates.
- Repeated boots and resource growth: label warmup and measured sessions explicitly;
  collect the same available process/handle/page/service counters at idle after
  cleanup. Record missing counters as unknown. Preserve samples rather than
  interpreting all retained cache memory as a leak.
- SSH capture: retain monotonic start/end, command, exit status, stderr and partial
  output per attempt, with boot/phase correlation and the existing 8 s timeout.
  Do not extend the timeout to make the cohort pass or infer a cause without trace.

The coordinator chooses duration/repetition for physical acceptance; this model's
8 cycles and 120 s bound are not native acceptance thresholds. The remaining full
physical matrix, reboot persistence, long sessions, system resource growth and
intermittent SSH capture timeouts remain native unknowns until those runs exist.
