# Ladybird native port

This port is based on dross `180478f65` and authenticated Ladybird
[`9b0603ab09b99`](https://github.com/LadybirdBrowser/ladybird/tree/9b0603ab09b999895e0b9309391dfa7387e8d62d).
The browser frontend and full application integration are still under test.
Component results below do not establish a finished browser port.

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
| Original Web engine | All three: HTML, DOM, CSS, JavaScript, layout and exact pixels rasterized by a separate Compositor process | `results/ladybird/full-native/browser-ui-vm-*-menus-save/vm/serial.log` |
| Interactive frontend | All three: HTTP/HTTPS, pointer/keyboard DOM events, back/forward, tabs, resize, dialogs, selected-file confinement/reload, Unicode upload, exact HTTPS download, ordinary launcher activation and clean restart. Context-menu acceptance remains pending | Same browser logs; these runs fail at the later context-menu tab check |
| Font selection | All three: original FontService and SharedFontProvider, Japanese/Han fallback, CSS family/style matching, missing glyphs and Compositor restart | `results/ladybird/full-native/font-native-validation.json` |

RV64 has a genuine Flap portable interpreter and a target-sized guarded heap;
it does not claim a JIT. Differential execution covers 15,387 JavaScript cases
and 31,296 WebAssembly cases against the upstream ARM runtime. See
[`rv64/README.md`](rv64/README.md).

## Build and acceptance

Use Rust 1.99.1 with rust-src and Zig 0.14.1, plus the tools in the
[native SDK](../../toolchain/README.md). `prepare.py` verifies both the pinned
archive and its cached source tree. Never patch that authenticated cache; native
adapters and generated copies live separately under this task's `target/`.

`build.py --arch ARCH` coordinates the complete source graph and records commands,
hashes and logs in the primary checkout's `results/ladybird/builds/`. This build
entry point has completed every x86_64 build step and verified all nine ELFs.
Final acceptance requires a stable source tree throughout each complete build;
those passes remain pending. Detailed builders remain alongside their components
for diagnosis.

The full browser fixture is `vm/test.py --arch ARCH --out RESULTS`. It launches
the actual browser and helper ELFs, production Oscar session/windowd, an isolated
profile filesystem and real seat input. It checks HTML/CSS pixels, JavaScript
pointer and keyboard handling, navigation/history, resize, shutdown and restart,
selected-file confinement and reload, dialogs, upload and saved download bytes,
native context menus and ordinary launcher use.
The final runner requires all eight helper executables. Its acceptance result is
still pending. The original C++ graph compiles on all three architectures;
final browser links and interactive acceptance must also pass on each.

VM fixtures share SDK staging directories. Run only one fixture per architecture
at a time. Builds share the prepared Rust source and Cargo target. Generated
source, executables and VM images are disposable; retain source in Git and unique
commands, source hashes and logs under the primary checkout's `results/`.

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
fonts are downloaded only into `target/fonts`, and optional source-directory
files cannot change the bundle. Bundled fonts retain their licenses. Native
font matching uses their glyph maps and upstream CSS style matching, with
Japanese/Han and missing-glyph checks through the real FontService on all three
architectures in `results/ladybird/full-native/font-native-validation.json`. Original resource URIs are retained
for fonts and CSS. Profile paths resolve within the browser's private
delegated Directory. The catalog lists Ladybird and all eight native helpers; the
launcher supplies its private profile, resources and selected-file capabilities.

The renderer currently uses Skia's CPU backend. ANGLE headers are present for the
upstream API declarations; they do not provide WebGL or delegated GPU rendering.
Native process supervision reports actual exit status and resource use. The
platform does not pretend to support POSIX signal-handler crash records.
