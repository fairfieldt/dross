# Ladybird native port

Ladybird runs as a native Oscar application on x86_64, aarch64 and riscv64.
The source is pinned to authenticated Ladybird
[`9b0603ab09b99`](https://github.com/LadybirdBrowser/ladybird/tree/9b0603ab09b999895e0b9309391dfa7387e8d62d).
The shared app catalog builds the browser and all eight helper executables for
each architecture. Release acceptance requires the complete build, browser VM
matrix and ordinary desktop checks described below; component probes alone do
not establish a finished port.

The engine uses native Dross std, C/C++ runtime, process capabilities, IPC,
filesystem and networking services. Oscar supplies its window and browser
controls. No Linux compatibility runtime, Qt, X11 or Wayland is used. Validation
starts in CPU-only x86_64, aarch64 and riscv64 VMs. Physical hardware testing must
wait until the complete browser passes on all three architectures.

## Verified components

| Component | VM coverage | Evidence in the primary checkout |
| --- | --- | --- |
| Native JS/GC and WebAssembly | x86_64 and ARM64 JIT; RV64 portable interpreter, checked memory, collection and teardown | `results/ladybird/full-native/`, `results/ladybird-oscar-rv64-20261123/` |
| Native Core and IPC | All three: timers, threads, files, memory rights, capability transfer, process waits/statistics and restart | `results/ladybird/full-native/image-service-monitor-vm-*` |
| ImageDecoder | All three: original service, exact PNG/JXL pixels, malformed input, asynchronous decoding, EOF and restart | Same ImageDecoder process runs |
| Compositor | All three: original service, native control/client connections, contexts, bundled fonts, EOF and restart | `results/ladybird/full-native/compositor-resource-vm-*` |
| RequestServer | All three: original HTTP streaming, 256 KiB body, verified HTTPS from read-only CA Memory, rejection of wrong roots, EOF and restart | `results/ladybird/full-native/requestserver-vm-*` |
| MediaServer, AudioServer and VideoDecoderServer | All three: original WAV decoding, shared-ring PCM playback, native capture/revocation, VP9 pixels and worker restart | `results/ladybird/full-native/media-acceptance.json` |
| WebRTC | All three: native multicast, two real peers exchanging text and 64 KiB binary over ICE/DTLS/SCTP, EOF and restart, immediate listener close/rebind with surviving accepted streams | `results/ladybird/full-native/webrtc-vm-*-close` |
| Persistent HTTP cache | All three: original disk cache survives worker restart and serves the same 256 KiB response after origin shutdown | `results/ladybird/full-native/requestserver-vm-*-cache*` |
| Session storage | All three: original schema migrations, history snapshots, pinned and closed tabs, disk reopen, crash recovery and clean exit | `results/ladybird/full-native/session-acceptance.json` |
| Download adapter | All three: bounded copy to the selected File, exact bytes, cancellation and private staging | `results/ladybird/full-native/download-final-acceptance.json` |
| Skia, ICU, image/media/TLS libraries | All three: software rendering, text, codec fixtures and protocol primitives | `results/ladybird/continuation/`, `results/ladybird/full-native/protocol-probe-vm-*` |
| Large native thread stacks | All three: demand-paged 64 MiB stacks, 32 MiB live recursion and repeated teardown | `results/ladybird/full-native/large-stack-vm-*` |
| Original Web engine | All three: HTML, DOM, CSS, JavaScript, layout and exact pixels rasterized by a separate Compositor process | `results/ladybird/full-native/browser-ui-vm-*-image-final/vm/serial.log` |
| Interactive frontend | Full x86_64, aarch64 and riscv64 fixtures: HTTP/HTTPS, pointer/keyboard DOM events, tabs/history, resize, dialogs, selected-file reload/confinement, Unicode upload, exact HTTPS download, double-click selection, native Copy/Paste, link/image menus, opener callbacks, real chooser cancellation, launcher activation and clean restart | `results/ladybird/full-native/browser-ui-vm-{x86_64,aarch64,riscv64}-image-final/`; require an independent passing final run for each architecture |
| Font selection | All three: original FontService and SharedFontProvider, Japanese/Han fallback, CSS family/style matching, missing glyphs and Compositor restart | `results/ladybird/full-native/font-native-validation.json` |

RV64 has a genuine Flap portable interpreter and a target-sized guarded heap;
it does not claim a JIT. Differential execution covers 15,387 JavaScript cases
and 31,296 WebAssembly cases against the upstream ARM runtime. See
[`rv64/README.md`](rv64/README.md).

## Build, run and stop

Use the shared platform commands from `dross/`, as documented in
[Dross's build instructions](../../README.md#build-install-and-run):

```sh
cargo xtask build TARGET
cargo xtask install TARGET
cargo xtask run TARGET
cargo xtask stop TARGET
```

| VM target | Ladybird architecture |
| --- | --- |
| `x86-vm` | `x86_64` |
| `aarch64` | `aarch64` |
| `five-vm` | `riscv64` |

`install` is a no-op for these VMs. `run` leaves the ordinary desktop running
and prints its connection details; `stop` shuts it down through the OS. Use
these commands for platform validation. Launch Ladybird from the shared launcher
and check its real window and page load; a desktop readiness frame or successful
component probe does not establish that browser launch works. Deployment to an
already running system uses the shared [ship tool](../tools/ship.py).

## Page controls

Use Ctrl-F to enter a case-insensitive search. Ctrl-G moves to the next match;
Ctrl-Shift-G moves to the previous match. Both wrap through the document. Escape
ends the current search. Navigation also ends it while retaining the query for
that tab; Ctrl-G then opens the search prompt again. Ctrl-+ (or Ctrl-=), Ctrl--
and Ctrl-0 enlarge, reduce and reset the page. The same shortcuts accept the
platform's primary Super key.

These controls use the original WebView search and zoom operations. The final
browser fixture checks match scrolling, both wrap directions, search cancellation
and navigation reset, retained queries, and exact rendered CSS dimensions.

## Build diagnostics and acceptance

The catalog invokes `build.py --arch ARCH`, where `ARCH` is `x86_64`, `aarch64`
or `riscv64`. This coordinates the complete native source graph, all nine ELFs
and the resource bundle. It records commands, source/tool hashes, generated
header identities and output checksums in the primary checkout's
`results/ladybird/builds/`; `--out` selects another retained evidence directory.
A complete build fails if its inputs change during the run. A cached build is
reused only when its input identity and every output checksum still match.
Individual component builders remain available for diagnosing a failed step;
they do not replace the platform build command.

Local component work uses Rust 1.99.1 with rust-src and Zig 0.14.1, plus the
[native SDK tools](../../toolchain/README.md). `prepare.py` verifies both the
pinned archive and every file in its cached source tree. Never patch that
source cache: overlays and generated sources live separately under `target/`.

Network inputs use this checkout's shared [pinned input store](../../tools/pinned.py).
The store is `DROSS_INPUT_STORE`, or `~/.cache/dross/inputs`, addressed by SHA-256.
Existing SHA-512 source pins are still checked: `inputs-sha256.json` records
additional SHA-256 digests derived only from archives that matched those
original pins. Missing or duplicate lock entries and corrupt local archives are
rejected. Downloads and store copies are authenticated before publication into
`target/`; a cached source tree never bypasses archive authentication. Source
and store regressions run with `python3 -B -m unittest -v test_prepare test_dependencies`
from this directory. The font inventory test is `python3 -B resources/test-fonts.py`.

The automated browser fixture, `vm/test.py --arch ARCH --out RESULTS`, is a
regression harness. It launches the actual browser and all eight helpers with
production Oscar session/windowd, an isolated real filesystem, network fixtures
and native seat input. It checks HTML/CSS pixels and JavaScript interaction,
navigation/history, tabs, resize, shutdown/restart, selected-file confinement
and reload, dialogs, uploads, exact saved download bytes, native context menus,
script-created windows, chooser cancellation, find/zoom and clipboard capability
API behavior. Text input checks final values and DOM event counts after key
release, cancellation by page event handlers, editing keys, AltGr, dead keys,
multi-character layout output and IME composition. Its launcher phase uses the
production catalog, program/resource packs and file chooser, including missing
optional audio/microphone services and failed-launch cleanup. The fixture stages stripped executables and records load-segment equivalence,
matching production packaging's stripping policy; debug symbol size is not the
runtime image size.

Acceptance requires all of these on the same reviewed source:

- A complete native build for each architecture, with all nine ELFs verified and
  no source changes during the build.
- A full browser fixture pass on each architecture: `result.json` must report
  `passed: true` with no changed sources. Inspect its serial log and filesystem
  check; a successful earlier phase in a failed run is not a complete pass.
- The ordinary `cargo xtask build`, `run` and `stop` paths for all three VM
  targets, including launching Ladybird through that desktop's shared catalog.

Browser acceptance records live under `results/ladybird/full-native/`; each
architecture's run contains `result.json`, the tested input hashes and VM logs.
Retain final acceptance in `results/ladybird/full-native/acceptance.json`, linking
the complete builds, full browser fixtures and ordinary desktop runs to their
source and output hashes. The earlier `browser-ui-vm-ARCH-image-final/` matrix
predates find/zoom, explicit clipboard capability rejection and the exact text
input checks. Its early keyboard check could miss duplicate insertion, so those
records do not validate final text input. Build records and link checks are separate
from ordinary platform readiness. Input-store tests are in
`results/ladybird/full-native/pinned-input-store/`.

Run only one automated fixture per architecture at a time: SDK staging is
shared. Native builds share their prepared Rust source and Cargo target.
Generated sources, executables and VM images are disposable. Keep source in Git
and retain necessary commands, source hashes and logs in the primary checkout's
`results/`; remove task-owned build output after its last active consumer ends.

## Native boundaries

The browser owns each child Process capability. Helper lifetime IDs are opaque;
Core never mistakes them for native process IDs. Each helper starts with a new
control Channel, immutable image/resources and only its delegated services.
RequestServer and WebRTC get fresh scoped network connections. AudioServer gets
a fresh playback service view; microphone access requires an existing explicit
grant. No helper obtains ambient filesystem or device authority.

Resources are a deterministic read-only bundle made from authenticated upstream
`Base/res` and the explicit `resources/fonts.json` inventory. Both browser and VM
launcher packs use the same resolver; pinned Japanese and Simplified Chinese
fonts are resolved through the pinned input store into `target/fonts`, and
optional source-directory files cannot change the bundle. Bundled fonts retain their licenses. Native
font matching uses their glyph maps and upstream CSS style matching, with
Japanese/Han and missing-glyph checks through the real FontService on all three
architectures in `results/ladybird/full-native/font-native-validation.json`. Original resource URIs are retained
for fonts and CSS. Profile paths resolve within the browser's private
delegated Directory. The catalog lists Ladybird and all eight native helpers; the
launcher supplies its private profile, resources and selected-file capabilities.

Rendering uses Skia's CPU backend on all three architectures. The port does not
provide WebGL or GPU rendering; ANGLE headers supply upstream declarations only.
The VM gates establish CPU rendering, not physical GPU support or hardware
performance. RV64 uses the portable interpreter described above, while x86_64
and ARM64 retain upstream JIT support.

The native frontend currently provides one browser window with tabs. External
URL handlers, private windows, fullscreen, geolocation and desktop notifications
are unavailable. File selection returns one chosen file at a time, and the
system clipboard carries one UTF-8 plain-text item, up to 1 MiB.
`ClipboardItem.supports` returns false for HTML and PNG; attempts to write multiple
items or nontext representations fail with `NotSupportedError`. Oversized writes
fail with `QuotaExceededError`, and malformed UTF-8 blobs fail with `DataError`;
these failures preserve the existing clipboard. These platform limits are separate from
engine support; do not infer support from an upstream API declaration alone.

Native process supervision reports actual exit status and resource use. The
platform does not provide POSIX signal-handler crash records.
