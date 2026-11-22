# Porting WebKit to Dross/Oscar

Written 2026-11-15 against main at 7211de4b. Paths are relative to the repository root.
This is a plan, architecture and development document, not a report of work done: nothing in it has been built yet.
Where it relies on a fact about upstream WebKit that was not checked in a pinned tree, it says so, and section 9 lists
the checks to run first.

Integrated 2026-11-22 against main at 4f2c36719: every Dross fact here was re-read against that source, and four
places were corrected where main has moved or the original count was wrong -- the address space on RV64 and the number
of font files (section 2), the launcher code that owns a supervised app's processes (sections 2 and 4.1), and the name
of the browser desktop test (section 7). Nothing else changed.
[MAINTENANCE.md](MAINTENANCE.md), written 2026-11-18 against main at 4f2c36719, reads this plan and supersedes one of
its assumptions: WPE ships a stable series about every six months, so budget two series upgrades a year rather than
the yearly cadence sections 5 and 10 assume.

## 1. Summary

A WebKit port to Dross is feasible with what the tree already has, and it is a large program of work, not a task.
The two things that made the Servo browser possible are the two things WebKit needs most, and both exist:

- a native C/C++ toolchain for `{x86_64,aarch64,riscv64}-unknown-dross` (Zig 0.14.1 as the compiler, Zig's libc++,
  `toolchain/c-runtime`, emulated TLS, `-fno-exceptions -fno-rtti`), already building SpiderMonkey with its JIT, ICU,
  SQLite, zlib and all of Mesa (`desktop/browser/tools/build-native.py`, `toolchain/mesa/`);
- an engine-agnostic browser shell (`desktop/browser/shell`, "no Servo dependency"), a launcher mode for supervised
  apps that own processes (`oscar-native-supervisor`), GL through Zink on the platform's Vulkan driver module
  (`toolchain/native-gl`), the resource service for fonts and CA roots, and a profile directory on fsd.

What is missing is specific to WebKit's shape:

1. **A platform layer for a non-Unix, non-GLib port.** WebKit's Linux ports (GTK, WPE) are built on GLib, libsoup and
   EGL. The port to copy is the PlayStation port, with the Windows port as second reference: C API, no GLib,
   `USE(CURL)`, CoordinatedGraphics. Dross adds its own IPC (channels and Memory objects instead of Unix sockets and
   memfd), process launch, shared memory, file system, run loop plumbing, fonts and GL context.
2. **BSD sockets and POSIX files in the C runtime.** `toolchain/c-runtime` has no sockets and a narrow file API. libcurl
   and WebKit's NetworkProcess need `socket/connect/send/recv/poll/getaddrinfo` and `open/stat/opendir/rename`. Servo
   solved this in Rust (patched `mio`/`socket2`); WebKit needs it in C. This is reusable by every other C program.
3. **Executable memory for JavaScriptCore's JIT under W^X.** JSC on Linux uses one RWX pool. Dross refuses
   write+execute. The plan is dual mapping (one Memory object mapped RW at one address and RX at another), which the
   kernel permits; the first milestone runs with the JIT off (LLInt only).
4. **Ten or so C libraries built for the native target**: ICU4C, libpng, libjpeg-turbo, libwebp, libxml2, HarfBuzz,
   FreeType, Skia (bundled in WebKit), woff2+brotli, libcurl, and a TLS/crypto library (LibreSSL or OpenSSL).
5. **A build that is an order of magnitude bigger than SpiderMonkey's.** A full WebKit build is hours per architecture
   on a large machine and needs more RAM and disk than this VM has.

Recommendation: do it as a new upstream-style port, `PORT=Dross`, kept as patches and an overlay directory over a
pinned WPE WebKit release tarball (the same provenance model as `desktop/browser/upstream.json` and
`engine/patches/`), driven from the existing shell. Build x86_64 first, because the x86 VM can run it without a GPU
and because the Mac Pro and the Deck are both x86_64. Keep Servo in the catalog until WebKit passes the same
acceptance, then keep one (AGENTS.md: retain only what measurements support).

Things to decide or know before starting are in section 10.

## 2. What exists today

| WebKit needs | Dross has | Where | Gap |
|---|---|---|---|
| C++23 compiler, libc++, static link into a native program | Zig 0.14.1 (clang 19) with Zig's libc++ and musl headers, `-fno-exceptions -fno-rtti`, emulated TLS; C++ links into a Rust `main` that owns the runtime | `toolchain/mesa/compiler.py`, `build-cxx.py`, `desktop/browser/tools/build-native.py` (`wrappers()`), `toolchain/host`, `toolchain/std` | A CMake toolchain file and sysroot layout for WebKit's CMake; `ruby`, `gperf`, `unifdef` on the build host |
| pthreads, TLS, mutexes, condvars, clocks, malloc, stdio, setjmp, locale | `toolchain/c-runtime` over dross-host; emulated C TLS; 1,023 TLS keys and 128 TLS-participating threads per process | `toolchain/c-runtime/README.md`, `toolchain/README.md` | Thread count ceiling may need raising for a WebProcess (JSC GC and compiler threads, Skia workers, IPC, curl) |
| `mmap`-class virtual memory: reserve, commit, decommit, protect | `dross_vm_reserve/commit/decommit/protect/release`, `dross_vm_sync_instruction_cache`, `dross_vm_address_limit`; W^X enforced per request | `toolchain/c-runtime/include/dross/native_vm.h`, `VM_CONTROL` in `API.md` | JSC's `OSAllocator` and `ExecutableAllocator` need a Dross implementation; dual mapping for the JIT pool |
| Stack bounds for the GC and stack-overflow checks | `dross_thread_stack_bounds`, `THREAD_STACK_BOUNDS` | same | WTF `StackBounds` Dross variant |
| CSPRNG | `dross_random_bytes` | same | WTF `cryptographicallyRandomValues` Dross variant |
| Hardware fault delivery (Wasm bounds traps, VM traps) | Supervised fault route on a handler thread, used by SpiderMonkey's Wasm | `native_fault.h`, `desktop/supervisor`, mozjs patches 0004/0007 | Not needed for the first milestones (bounds-checked Wasm, no signaling); later for fast Wasm memory |
| A C++ JIT engine building and running on the target | SpiderMonkey 153 with Ion, GC, Wasm traps, on all three architectures | `desktop/browser/engine/patches/mozjs_sys/*` | JSC is a different engine but the same class of patches (memory, stack, entropy, cache sync, thread names) |
| ICU, SQLite, zlib for the target | mozjs's ICU collator/normalizer; SQLite with a capability VFS over fsd; static zlib | `engine/patches/mozjs_icu_*`, `toolchain/sqlite`, `LIBZ_SYS_STATIC` | Full ICU4C for WebCore (WebKit uses `uc`, `i18n`, `data`); the SQLite VFS is reusable as is |
| GL for compositing and WebGL | Mesa GL frontend + Gallium + Zink on the Vulkan driver module; softpipe/lavapipe on the CPU; Servo's `RenderingContext` and Surfman adapter | `toolchain/native-gl`, `toolchain/driver-module/DESIGN.md`, `engine/surfman/dross.rs` | A `GLContext`/`PlatformDisplay` for WebKit that makes contexts without EGL; WebGL needs ANGLE on top |
| Window, input, tabs, address bar, phone layout | The browser shell: `Chrome`, `compose` with an exact viewport-sized RGBA frame, pointer capture, clipboard, phone layout under 440 px | `desktop/browser/shell/README.md` | An engine implementation for WebKit behind the shell's `actions`/`page_events` |
| Fonts | The 24 TTF/OTF files under `desktop/fonts` (16 TTF, 8 OTF), served as `fonts/NAME` by the resource service, mapped read-only, with verified snapshots | `desktop/fonts`, `oscar-resourced`, `APPS.md` | A Skia `SkFontMgr` over those memories, a `FontCache` Dross variant; no fontconfig |
| CA roots, TLS 1.3 | `resources/ca/roots.pem`; rustls+ring on the target (`oscar-tls`) | `desktop/resources`, `desktop/tls` | curl needs a C TLS library, or rustls-ffi |
| TCP, DNS, IPv6 | netd's native `Network`, `TcpConnection`, `Resolver`, readiness through `Events` | `NETWORKING.md`, `user/rt` | A BSD-socket layer in the C runtime over these |
| Profile storage | `.apps/oscar-browser-window` on fsd, file locks and WAL regions, SQLite | commits 84712a92, 68b503af | Same directory for WebKit's cookies, local storage, cache |
| Supervised app owning child processes; restart with tabs kept | `oscar-native-supervisor`, launcher `START_AGAIN` after a GPU loss or fault, the shell keeps tabs | `desktop/supervisor/README.md`, `oscar-launcher.rs` (`START_AGAIN`, `stop_children`, `restart_browser`) | The UI process needs its own image (or the helpers' images) as Memory to spawn children |
| Native process spawn with explicit capabilities, child memory accounts | `launch::spawn`, `SPAWN_NATIVE_SUPERVISED`, `ACCOUNT_CHILD`, `ACCOUNT_INFO` | `user/rt/README.md`, `MEMORY.md`, `API.md` | `ProcessLauncher` Dross variant; memory pressure from account counters |
| Shipping and images | `ship.py --browser ELF`, every image takes the browser as an input (`browser_input.py`), phones keep it on disk | `desktop/tools/ship.py`, `APPS.md` | Nothing new if WebKit is one ELF; a table entry per helper ELF otherwise |
| Media, audio | audiod v2 streams; no video decoder | `ARCHITECTURE.md` 2.5 | `ENABLE_VIDEO=OFF` at first; WebAudio and `<audio>` through audiod later |
| Wall clock | Boot epoch from the launcher; no RTC/NTP service ("Time, a missing class") | `ARCHITECTURE.md` 2.5 | Same limitation Servo has: certificate validity depends on the boot epoch |

Address space is not a constraint: user space ends at 128 TiB on x86_64 and aarch64, and on RV64 at Sv39's lower half,
256 GiB, less the 1 GiB the kernel keeps at 2 GiB for its supervisor-only identity mapping (`USER_TOP` and `USER_HOLE`
in `abi/src/layout.rs`). JSC's Gigacage and structure-heap reservations (tens of GiB of sparse VA) fit inside all
three, and sparse reservations cost only metadata (`MEMORY.md`). On RV64 a placement steps around `USER_HOLE` and one
that would cover it is refused (`kernel/src/mem/address_space.rs`), which is what makes a fixed base address a thing to
check rather than a thing to assume.

## 3. WebKit, briefly, and which port to copy

WebKit (`Source/`) is WTF (runtime library), bmalloc/libpas (allocator), JavaScriptCore (JSC), PAL (platform
abstraction), WebCore (DOM, CSS, layout, painting, networking abstractions), WebKit (the multi-process layer:
UIProcess, WebProcess, NetworkProcess, GPUProcess, IPC) and ThirdParty (ANGLE, Skia, libpas, ...). It is C++23,
CMake and Ninja, with Perl, Python and Ruby generators (Ruby's `offlineasm` emits the LLInt interpreter assembly), and
unified builds. It is built with `-fno-exceptions -fno-rtti`, which matches the Dross C++ runtime exactly.

Upstream ports and their platform choices:

| Port | Windowing | Graphics | Network | API | Notes |
|---|---|---|---|---|---|
| GTK, WPE | GTK/libwpe/WPEPlatform, Wayland, EGL | Skia (only backend since the 2.53 series, Cairo removed), CoordinatedGraphics with a Skia compositor (default since 2.54), libepoxy | libsoup3, GnuTLS via glib-networking | GObject | GLib everywhere; sandbox is bubblewrap and seccomp |
| PlayStation | libwpe backend (`USE_WPE_BACKEND_PLAYSTATION`) | CoordinatedGraphics, TextureMapper GL | curl + OpenSSL, `CurlSSLHandlePlayStation.cpp` | C API, `WKView` | Non-Unix, non-GLib, static libs, pkg-config disabled: the closest shape to Dross |
| Windows (WinCairo) | Win32 | CoordinatedGraphics; Skia | curl + OpenSSL | C API | Second reference for the C API view and curl |
| JSCOnly | none | none | none | JSC C API | Builds WTF + JSC alone; the first milestone here |
| Haiku | out of tree, WebKitLegacy | | curl | | Shows upstream accepts `OS(HAIKU)` code in WTF and JSC piecemeal (2025); a path for `OS(DROSS)` |

The Dross port is therefore **a PlayStation-shaped port**: WebKit2's process model, the C API for the view, curl for
the network, CoordinatedGraphics for painting, with Dross-native IPC, launch, memory, files, fonts and GL beneath.
Not GTK or WPE: a GLib port on Dross would mean porting GLib, GIO, libsoup, GnuTLS and libwpe first, and would still
leave fd-based IPC, which Dross channels replace outright.

## 4. Architecture

### 4.1 Processes and authority

WebKit's process split maps directly onto Dross capabilities, and the result is a stronger sandbox than any Linux
port has without seccomp:

```text
launcher ── oscar-native-supervisor ── oscar-browser-window (UI process)
                                         │  window, files(.apps/oscar-browser-window), resources, gpu factory,
                                         │  network factory, settings; the image Memory of the helper roles
                                         ├─ role=network  (NetworkProcess): network factory, resolver, CA roots,
                                         │                 the profile's cookies/cache directory, nothing else
                                         ├─ role=web #1   (WebProcess): IPC channels to UI and network, fonts and
                                         │                 ICU data from resources, a gpu connection + vulkan-driver,
                                         │                 a memory account with a limit; no files, no network
                                         └─ role=web #2 ... (one per site or per tab, WebKit's usual policy)
```

- **One ELF, several roles.** The program is `oscar-browser-window`. Its Rust `main` reads a `role` bootstrap value
  (absent: UI; `web`; `network`) and calls the matching `WebKit::*ProcessMain`. One program keeps the catalog, the
  program table, `ship.py` and the image builders unchanged, and the helper images are the program's own. The UI
  process needs a `READ` Memory of its own ELF to spawn children: the launcher already hands the supervisor the
  `child` Memory, and the supervisor forwards named `asset/NAME` memories, so the change is to forward the image as
  `asset/self`. Whether the kernel shares the read-only pages of one image across its processes is to be measured;
  if it does not, three processes cost three copies of the text, which is a reason to make the WebProcess role a
  slimmer second ELF later, not now.
- **Launch.** `ProcessLauncherDross.cpp` builds a bootstrap message (the IPC channel endpoint, the role, the
  capabilities above, `boot-epoch`) and calls `dross_rt::launch::spawn` with a child account created by
  `ACCOUNT_CHILD(limit)`. The child reads it with `dross_host::take_bootstrap()`. The supervisor keeps the app's
  process ownership, as it does today ("A supervised app (the browser) owns processes of its own. Ask its supervisor
  to close/reap them; never kill that ownership boundary", `stop_children` in `oscar-launcher.rs`).
- **Crash model.** A WebProcess that faults is terminated by the kernel; the UI process sees `PeerClosed` on the
  channel, and WebKit's standard `WebProcessProxy::processDidTerminate` path shows the crashed-page state and
  reloads on demand. No fault route is installed in children at first. The existing launcher `START_AGAIN` restart
  for a lost GPU or a faulting UI process stays; the shell keeps the tabs, and WebKit's `WKSessionState` restores
  them.
- **Memory.** Each child has an account with a limit (initial defaults: 1 GiB per WebProcess on the Mac Pro and the
  Deck, 512 MiB on the phones, to be tuned by measurement). `MemoryPressureHandler` polls `ACCOUNT_INFO` and raises
  WebKit's pressure levels at 70/85/95 % of the limit, so caches shrink before the account refuses a page and the
  runtime aborts the process. This is better than Linux WebKit's `/proc/meminfo` polling.
- **Restart and update.** The browser is an app, not a driver, so the DRIVER-RESTART contract does not apply, but
  `ship.py --restart` of the one ELF must work while a session is open: the UI process stops its children on
  `app-control` stop, as today.

### 4.2 IPC: channels instead of Unix sockets

`IPC::Connection` has per-platform transports (`ConnectionUnix.cpp`, `ConnectionCocoa.mm`, `ConnectionWin.cpp`).
`ConnectionDross.cpp`:

- `Identifier` is an owned dross channel endpoint. `IPC::Attachment` gains a `DrossHandle` variant beside
  `UnixFileDescriptor`, `MachSendRight` and `Win32Handle`.
- A message is one channel message: WebKit's encoder bytes plus the attachments as handles. The kernel's limits are
  64 KiB and 64 handles per message and 256 queued messages (`API-DESIGN.md`). The Unix transport already sends
  bodies above its `messageMaxSize` in an attached `SharedMemory`; the Dross transport does the same above ~60 KiB.
  Attachments above 64 per message do not occur in practice; the encoder asserts.
- Receiving: one IPC thread per process waits on an `Events` queue over all connections (the pattern of webb3's
  network thread, `user/rt/README.md`) and dispatches to `RunLoop` and `WorkQueue` exactly as the Unix transport
  does from its socket monitor. Sending happens from the caller's thread with `try_send`; a full queue (256
  messages) parks the sender on `WRITABLE`, which is the bounded backpressure WebKit's Unix transport gets from a
  full socket buffer.
- `SharedMemoryDross.cpp`: a `SharedMemory::Handle` is a Memory handle; `map` is `Memory::map`; read-only handles
  are duplicates without `WRITE`. `ShareableBitmap`, `ShareableResource` and the `MessageBody` out-of-line path all
  sit on it unchanged.
- Process identity and `ProcessIdentifier` stay WebKit-internal; nothing asks the kernel for a PID.

### 4.3 Run loop, threads, memory, files (WTF and PAL)

- **RunLoop and WorkQueue.** `RunLoopGeneric.cpp` and the generic `WorkQueue` (used by PlayStation and JSCOnly)
  work on the C runtime's pthreads and condition variables; no new event-loop integration is needed. Timers use
  `MonotonicTime` from `clock_gettime(CLOCK_MONOTONIC)`, which the runtime has.
- **OSAllocator.** `OSAllocatorDross.cpp` over `native_vm.h`: `reserveUncommitted` = `dross_vm_reserve`, `commit` =
  `dross_vm_commit`, `decommit` = `dross_vm_decommit`, `releaseDecommitted` = `dross_vm_release`, `protect` =
  `dross_vm_protect`. Page size 4096. This is the same mapping the SpiderMonkey `gc/Memory.cpp` patch makes.
- **bmalloc/libpas.** Start with `USE_SYSTEM_MALLOC=ON` (WebKit supports it; the C runtime's `malloc` is the native
  heap, 16 MiB arenas, blocks of 1 MiB and above as their own Memory objects). Gigacage and the JSC caging that
  depend on bmalloc are off in that configuration. Port bmalloc later only if measurements show the allocator
  matters; it is `mmap`+`madvise`+pthreads and would fit `native_vm.h`.
- **StackBounds, entropy, CPU time, thread names.** `dross_thread_stack_bounds`, `dross_random_bytes`,
  `THREAD_INFO` counters, and `THREAD_SETTINGS`; the same four places the mozjs patches touch
  (`NativeStack.cpp`, `RandomNum.cpp`, thread names).
- **FileSystem.** `FileSystemDross.cpp` (WTF) and `FileHandle` over the C runtime's delegated-root file API
  (`native_file.h`), extended with directory listing, stat, rename, unlink, truncate and byte-range locks (fsd serves
  locks already, for SQLite). `MappedFileData` (used by the network cache) becomes a read into memory; there is no
  file `mmap`. Paths are relative to the delegated profile root, as `std::fs` in the native std is.
- **Language, TextCodec, Crypto (PAL).** ICU for codecs; `en-US` from the launcher's locale value; `pal/crypto` on
  the same TLS/crypto library curl uses (OpenSSL/LibreSSL API), as the Windows and PlayStation ports do.
- **Threads.** A WebProcess runs roughly: main, IPC, JSC GC helpers (one per CPU), DFG/FTL compile threads (when the
  JIT is on), Wasm compile threads, Skia raster workers, the compositor thread, `WorkQueue`s for storage and IndexedDB,
  the scrolling thread. Thirty to sixty on an 8-CPU machine. The 128 TLS-participant limit holds but should be
  measured and, if needed, raised in `toolchain/std`.

### 4.4 JavaScriptCore

- **Tiers.** Milestone 1 builds `ENABLE_JIT=OFF`, `ENABLE_C_LOOP=OFF`: the LLInt interpreter is offlineasm-generated
  assembly inside the binary and needs no executable memory. All three architectures have LLInt backends
  (`offlineasm/{x86_64,arm64,riscv64}.rb`). Whether Wasm (IPInt) builds with the JIT off in the pinned tree is a
  section 9 check; if not, Wasm waits for the JIT.
- **JIT under W^X.** JSC's `FixedVMPoolExecutableAllocator` reserves one pool (RWX on Linux; separated-WX on Apple
  silicon through `pthread_jit_write_protect_np` or a write thunk). Dross refuses write+execute on one mapping but
  allows aliases ("writable aliases can still expose the same backing", `API.md`). `ExecutableAllocatorDross`:
  create a Memory object for the pool, map it RX at the executable base and RW at a second base, and route every
  write through `performJITMemcpy` to `writable = executable + delta`. JSC already funnels code writes through
  `performJITMemcpy` for the separated-WX configurations, so this is a configuration of existing machinery plus the
  Dross allocation, not a new code path through the assemblers. After writes: `dross_vm_sync_instruction_cache` on
  aarch64 and riscv64 (replacing `__builtin___clear_cache` and the Linux `riscv_flush_icache` syscall). Baseline, DFG
  and FTL on x86_64 and aarch64; on riscv64, LLInt and the lower tiers are upstream, and the FTL/B3 status needs
  checking in the pinned tree (the 2022 enabling bug was still open when last seen).
- **Security trade.** Dual mapping keeps a writable view of the code heap alive in the process at all times. That is
  how JSC runs on Linux today (RWX, which is weaker), and weaker than SpiderMonkey's per-write RW/RX toggling on
  Dross. The alternatives are: no JIT on the phones (Apple ships third-party browsers that way), or a JSC change to
  toggle per region like SpiderMonkey, which is deeper surgery in the assembler link path. Decision in section 10.
- **Signals.** `ENABLE_SAMPLING_PROFILER=OFF`, Wasm signaling memory off, VM traps on the polling path. No POSIX
  signals are used. Later, Wasm fast memory can use the supervisor fault route the way the SpiderMonkey port does.
- **Validation.** `jsc` shell on the console channel (`oscar-terminal`), running `run-javascriptcore-tests`'s stress
  subset and a test262 sample from a delegated directory; this is the first native acceptance.

### 4.5 Graphics and the view

Two rendering paths, chosen by what the UI process gets:

- **Software (every platform, the VMs included).** The WebProcess paints with Skia's CPU raster and composites on
  the CPU; the frame crosses to the UI process as a `ShareableBitmap` in Memory, which the shell presents with
  `compose` (an exact viewport-sized top-down RGBA frame is what it asks for). Which upstream machinery provides
  "composite on the CPU" is a section 9 check: either `DrawingAreaCoordinatedGraphics`' non-composited mode (kept
  for Windows and PlayStation; upstream split the GTK/WPE variant off in January 2026) or the 2.54 Skia compositor in
  CPU mode. If neither survives in the pinned tree, the fallback is the GL path on softpipe/lavapipe, which is how
  the Servo browser "renders on the CPU" now.
- **GL (hardware).** TextureMapper GL on a GLES context from Mesa's GL frontend over Zink on the platform's Vulkan
  driver module, in the WebProcess, through the same native GL carrier Servo's Surfman adapter uses
  (`toolchain/native-gl`). `PlatformDisplayDross` and `GLContextDross` create contexts without EGL and without
  libepoxy: GL entry points are static symbols from the Mesa archives, as `native-gl` links them. The composited
  frame is read back into the shared Memory frame for the UI process at first (what Servo does, with its measured
  readback stages), and later presented from a native Memory the window server imports, as `oscar-wgpudraw` does.
  The GPU job length rule (AGENTS.md, under 2 s) is satisfied by compositor frames.
- **WebGL** needs ANGLE (bundled in `Source/ThirdParty/ANGLE`) on Vulkan through the driver module. Phase 4.
- **The view.** `UIProcess/API/C/dross/WKView.cpp` and `UIProcess/dross/PageClientImpl.cpp` after PlayStation's:
  viewport size, focus, pointer, wheel, keyboard and touch events in, frames and cursor/title/URL/progress callbacks
  out. The shell's `Engine` side is a Rust crate (`oscar-webkit-engine`) binding the C API (`WKContext`, `WKPage*`,
  `WKView*`; a hundred or so `extern "C"` declarations, no bindgen) and implementing the shell's `actions` and
  `page_events`, replacing nothing in the shell.
- **Input.** The shell already translates Oscar seat input to engine events, including touch and the phone layout;
  WebKit gets `WKMouseEvent`, `WKWheelEvent`, `WKKeyboardEvent` and `WKTouchEvent` from the same path.

### 4.6 Network and storage

- **libcurl** with the WebKit curl backend (`NetworkDataTaskCurl`, cookies in SQLite, `CurlStream` WebSockets,
  HTTP/2 through nghttp2), built static for the target. Needs:
  - a BSD socket layer in `toolchain/c-runtime`: an fd table over `Network`/`TcpConnection`/`DatagramSocket`
    handles, `socket/connect/send/recv/shutdown/close/setsockopt` (keepalive, nodelay, TOS are what netd offers),
    `poll` over `Events` readiness, `getaddrinfo` over `Resolver` (A and AAAA). IPv6 included. This mirrors what the
    patched `mio`/`socket2` do for Servo and is the most reusable piece of the whole port.
  - a TLS and crypto library: LibreSSL or OpenSSL built with Zig, `no-asm no-dso no-sock` style configuration;
    entropy from `dross_random_bytes`; curl drives it through memory BIOs, so the library needs no sockets. rustls-ffi
    on the existing rustls/ring build is the alternative for TLS, but `pal/crypto` (WebCrypto) still wants an
    OpenSSL-API library, so one C library serves both.
  - CA roots from `resources` as a PEM memory, given to curl with `CURLOPT_CAINFO_BLOB`; the wall clock from the boot
    epoch, with the same certificate-validity limitation Servo has.
- **Profile.** `.apps/oscar-browser-window` on fsd, delegated to the NetworkProcess (cookies, cache, HSTS) and the UI
  process (session state); WebProcesses get no file capability. SQLite through `toolchain/sqlite`'s VFS. Local
  storage and IndexedDB live in the NetworkProcess in current WebKit, so the WebProcess stays file-less.
- **Proxy.** No SOCKS preference (commit c8b7012c removed Servo's); curl supports it if a value arrives later.

### 4.7 Fonts, text, images

- Skia's `SkFontMgr_Custom` from in-memory font data over the resource service's verified font memories (one
  `SkData` per file, no copy), with the family and style tables WebCore's `FontCache` expects; `FontCacheDross.cpp`
  implements `systemFallbackForCharacters` over the same list (Noto Sans and its scripts, Noto Emoji, the TeX Gyre
  faces for serif/sans aliases, Plex and Noto Mono for monospace). FreeType and HarfBuzz as Skia uses them. No
  fontconfig.
- Images: libpng, libjpeg-turbo (C only, `WITH_SIMD=OFF` at first), libwebp; GIF, BMP and ICO decoders are
  WebCore's own. AVIF and JXL off.

### 4.8 What is off at first

`ENABLE_VIDEO`, `ENABLE_WEB_AUDIO`, `ENABLE_MEDIA_STREAM`, `ENABLE_WEBGL` (until ANGLE), `ENABLE_ACCESSIBILITY`,
`ENABLE_SPELLCHECK`, `ENABLE_WEB_RTC`, `ENABLE_GAMEPAD`, `ENABLE_GEOLOCATION` (later via `oscar-location-control`),
`ENABLE_NOTIFICATIONS`, `ENABLE_REMOTE_INSPECTOR`, `ENABLE_WEBDRIVER`, `ENABLE_XSLT`, `ENABLE_GPU_PROCESS`.
WebKit's Inspector front-end bundle (large JS/CSS) is left out until there is a remote inspector transport.

## 5. Source layout and provenance

Follow the Servo tree's model. New directory `dross/desktop/webkit/`:

```text
dross/desktop/webkit/
  PLAN.md                 this document; later README.md with the build and acceptance
  upstream.json           WPE WebKit release tarball URL, SHA-256 of the archive and its member tree
  port/                   new files, copied over the tree verbatim, upstream-style paths:
    Source/cmake/OptionsDross.cmake, Source/cmake/DrossToolchain.cmake
    Source/WTF/wtf/dross/*.cpp, Source/WTF/wtf/PlatformDross.cmake
    Source/JavaScriptCore/jit/ExecutableAllocatorDross.cpp
    Source/WebCore/PlatformDross.cmake, platform/dross/*, platform/graphics/dross/*
    Source/WebKit/PlatformDross.cmake, Platform/IPC/dross/*, UIProcess/dross/*, UIProcess/API/C/dross/*,
      WebProcess/dross/*, NetworkProcess/dross/*, Shared/dross/*
  patches/                changes to existing upstream files, one series per component, as `engine/patches/`
    webkit/, icu/, curl/, libressl/, libpng/, libjpeg-turbo/, libwebp/, libxml2/, harfbuzz/, freetype/, woff2/
  deps/                   pinned archive identities for every C dependency (URL, SHA-256), as native_sources.py
  engine/                 Rust: oscar-webkit-engine (C API binding, roles, Engine for the shell), build.rs linking
                          the static archives; the oscar-browser-window binary gains `--engine webkit`
  tools/
    build.py --arch ARCH [--jit] [--out EVIDENCE]   deps, CMake configure, ninja, link, ELF checks, build.json
    prepare.py                                       fetch and verify, apply port/ and patches/, record hashes
    jsc-test.py, test-vm.py                          console jsc run; VM desktop run through the shell
```

Rules: the upstream tree is fetched into `desktop/webkit/target/` (disposable), never committed. The port directory
and patches are the only source of truth; `prepare.py` applies them from scratch and records what it applied. The
patch series is rebased at each upstream pin bump; the bump is a reviewed change with the new hashes and the new
`build.json`. Code comments in `port/` cite measurements as `results/...` per AGENTS.md.

Pin: the WPE WebKit stable tarball of the 2.54 series (September 2026) rather than git main: it is a curated
snapshot, tens of MB, includes `Source/cmake/Options*.cmake` for the other ports, Skia and ANGLE, and excludes
LayoutTests and libwebrtc. Stable branches get security fixes for about a year, which bounds the rebase cadence.

## 6. Build

- **Host.** Linux x86_64 with the pinned Rust 1.99.1 and Zig 0.14.1 (`toolchain/prepare.py` checks both), CMake
  >= 3.20, Ninja, Perl, Python 3, Ruby (offlineasm), gperf, unifdef. This VM has cmake, ninja, perl, python3, zig and
  rustc; it lacks ruby and gperf (`apt install ruby gperf unifdef`).
- **Toolchain file.** `DrossToolchain.cmake` sets `CMAKE_SYSTEM_NAME Dross` (a new platform module, or `Generic`
  with the same effect), `CMAKE_C_COMPILER`/`CXX` to the `cc`/`cxx` wrappers `build-native.py`'s `wrappers()` already
  writes (Zig, `-D__dross__`, musl headers, forced `pthread.h`, emulated TLS, `-mno-red-zone` on x86_64), `ar` = `zig
  ar`, `CMAKE_FIND_ROOT_PATH` to a sysroot that holds the dependency archives and headers, pkg-config disabled as
  PlayStation does, static libraries only, no `try_run`.
- **Link.** CMake produces static archives; `engine/build.rs` emits `cargo:rustc-link-lib=static=` for them and the
  dependency archives, and the Rust binary links with `user.ld` and the native C++ runtime archive exactly as
  `dross-mozjs-probe` does. Unresolved symbols at link time are the running list of C-runtime gaps; each is either
  implemented in `toolchain/c-runtime` or stubbed in a Dross port file with a logged `ENOSYS`, never silently.
- **Resources.** The build also produces the memory assets the launcher checks hashes for (`desktop_graph.browser_words`):
  ICU data (`icudt*.dat`, ~30 MB, or a trimmed data build), and WebCore's bundled resources (`Source/WebCore/Resources`,
  user-agent stylesheet, missing-image icon) are compiled in.
- **Cost.** A full WebCore build is 3,000-4,000 unified translation units; on 8 cores expect 2-4 h per architecture
  and 2-3 GB of RAM per job at peaks, so `-j4` to `-j6` on this 15 GB VM, plus 15-25 GB of disk per architecture for
  the build tree. The Servo build already "takes hours" and is built outside the images for that reason
  (`browser_input.py`); WebKit is built the same way and `ship.py --browser` ships the result. A dedicated build
  machine with 32-64 GB and ccache is worth having before three architectures are in play.
- **ELF size.** Expect 80-150 MB stripped for the one-ELF design. The phone's 64 MiB boot partition cannot carry it;
  the catalog's `disk` placement already handles that for Servo.

## 7. Phases

Each phase ships on its own, is proven in a VM before hardware, and records commands, source hashes, logs and
screenshots under `results/webkit/...`. Durations are rough and assume one agent lane per bullet where bullets are
independent; they are there to size the program, not to commit to.

| # | Work | Done when | Size |
|---|---|---|---|
| 0 | Pin the tarball; `prepare.py`; toolchain file; build host tools; the section 9 checks; `OptionsDross.cmake` modeled on PlayStation's and JSCOnly's | `cmake` configures `PORT=Dross` for x86_64 and WTF builds | 1-2 weeks |
| 1 | WTF and JSC on Dross: `OSAllocatorDross`, `StackBounds`, entropy, threads, `FileSystemDross`, JIT off; `jsc` shell on the console; test262 sample and JSC stress subset; aarch64 and riscv64 cross builds | `jsc` runs the tests natively in the x86 VM with the same results as the host build minus the JIT-only tests; the two other architectures build and run the smoke | 3-4 weeks |
| 2 | C dependencies for the target (ICU4C, libpng, libjpeg-turbo, libwebp, libxml2, FreeType, HarfBuzz, woff2, brotli); WebCore builds; Skia CPU raster; fonts from the resource service | WebCore's static archive links into a probe that lays out and paints a data: page to a PNG in the VM | 3-5 weeks |
| 3 | WebKit layer: `ConnectionDross`, `SharedMemoryDross`, `ProcessLauncherDross`, the view and page client, the Rust engine behind the shell, software frames to `compose`; the one-ELF roles; memory accounts and pressure | The browser app opens `about:blank` and a data: page in the x86 VM desktop under the checks the Servo browser has today (`desktop/ui-native/test-qemu.py`'s browser mode, `aarch64/apple/test_desktop_browser.py` on Apple silicon): typing, scrolling, tabs, close | 4-6 weeks |
| 4 | Network: sockets and `getaddrinfo` in the C runtime, LibreSSL/OpenSSL, libcurl, the curl backend, cookies and cache on the profile, CA roots; `serve-test-page.py` in VM network mode, then real sites over TLS | A public HTTPS site renders; profile survives a reboot (as 68b503af proved for Servo); restart with tabs kept | 4-6 weeks |
| 5 | JIT: `ExecutableAllocatorDross` dual mapping, cache sync, Wasm; measurements against LLInt and against Servo on the same pages (page-load phases as the Servo browser logs them, JS benchmarks) | JIT on x86_64 and aarch64 passes the JSC tests that need it; the measured win is recorded or the JIT stays off on that platform | 2-4 weeks |
| 6 | GL compositing on Zink through the driver module (Mac Pro, Deck, hallow, phones), then WebGL through ANGLE; presentation from imported Memory; hardware acceptance per platform with `with-clocks.sh` on the D700s | Composited animation runs at the display rate on each GPU platform; Servo-versus-WebKit frame timings recorded | 4-8 weeks |
| 7 | Platform spread and polish: phone layout and touch, `ship.py`, image inputs, catalog `on.ARCH`, settings, clipboard, geolocation, audio via audiod; the Servo-or-WebKit decision | Every platform's image carries the chosen browser; stability suite passes; one engine remains | 3-5 weeks |

Phases 1 and 2 overlap (JSC and the C dependencies are independent); phases 4 and 5 are independent of each other
and of the first half of 6. Total: roughly five to eight months of focused work if run as parallel lanes with one
integrator, which is the scale of the whole native-graphics-plus-Servo effort to date.

Acceptance is on top of a running Dross from the start (AGENTS.md "Develop on top of Dross"): the engine probe of
phase 2 and the `jsc` shell of phase 1 are apps shipped with `ship.py`, not boot images of their own.

## 8. Testing

- **Unit and host:** `cargo test` for the Rust engine crate against a stubbed C API; WebKit's own `TestWTF` and
  `testapi` (JSC C API) built for the target and run on the console in the VM.
- **VM, per commit:** x86_64 QEMU through `desktop/ui-native/test-qemu.py`-style runners: the `jsc` smoke, the
  WebCore paint probe, the browser desktop test (launcher palette, address bar, typing, wheel, tabs, profile across
  a reboot), and the network test against `serve-test-page.py`, including the failure modes the Servo network tests
  cover (`--webb3-net` style: a server failing each way it can). AArch64 under HVF on an ARM Mac, RISC-V under QEMU
  on voyage.
- **Hardware:** per-platform frames and input through the existing full-image gates; D700 work under its lease and
  `scripts/with-clocks.sh`; before/after numbers for every performance claim.
- **Conformance sample:** a fixed set of WPT and test262 directories run in the VM against the host build's results
  for the same pin, so the port's regressions are separable from upstream's.

## 9. Checks to run in week one

Facts this plan leans on that were not verified in a pinned tree:

1. Does `DrawingAreaCoordinatedGraphics` in the 2.54 tarball still have a non-composited (ShareableBitmap) mode for
   the Windows/PlayStation variant, or does the Skia compositor run in a CPU mode? Decides the software path (4.5).
2. Does the WPE tarball include `OptionsPlayStation.cmake`, `OptionsWin.cmake` and the PlayStation `WKView` sources,
   or must they be taken from git at the same tag? Decides whether `port/` copies or references them.
3. Does `ENABLE_WEBASSEMBLY` build with `ENABLE_JIT=OFF` (IPInt) at that pin?
4. Is riscv64 FTL/B3 enabled upstream, or baseline/DFG only?
5. Does `USE_SYSTEM_MALLOC=ON` still build all of WebKit (not only JSC) at that pin?
6. Does `performJITMemcpy` cover every code write on x86_64 and aarch64 when a separated writable view is configured
   (the dual-mapping plan depends on it)?
7. How many threads does a WebProcess start on 8 CPUs with the chosen options, against the 128 TLS-participant limit?
8. Does the native ELF loader share read-only pages of one image between processes? Decides one ELF versus a slim
   WebProcess ELF.
9. Whether LibreSSL or OpenSSL cross-builds cleanly with the Zig wrappers (both have been built with Zig elsewhere;
   the `no-asm` path is what matters).
10. Current upstream minimum CMake and compiler versions for that pin (Debian's 2.54.2 packaging says CMake 3.20 and
    clang; Zig 0.14.1 is clang 19).

## 10. Decisions and showstoppers to raise

Nothing found is a technical showstopper. These are the decisions that change the plan and the risks that could stop
it in practice:

1. **Scale and maintenance.** This is the largest single piece of third-party code Dross would carry: WebKit is an
   order of magnitude bigger than SpiderMonkey, moves at ~100 commits a day, and an out-of-tree port must be rebased
   every stable series (about yearly for security support, more often for features). The Haiku port shows upstream
   accepts `OS(...)` support piecemeal, so a long-term path is to upstream `OS(DROSS)` in WTF and JSC first and keep
   the WebKit-layer port downstream. Budget a standing maintenance lane, or the port rots.
2. **JIT policy.** Dual-mapped JIT code (4.4) means a permanently writable view of executable code in the WebProcess.
   It is no weaker than upstream JSC on Linux and no stronger than SpiderMonkey's per-write toggling already running
   on Dross. Options: accept it; keep the JIT off on the phones; or invest in per-region toggling in JSC. Needs a
   decision before phase 5; phases 1-4 do not depend on it.
3. **Build resources.** Hours per architecture, 15-25 GB per build tree, and this VM's 15 GB of RAM is at the edge for
   WebCore's unified sources. A dedicated build machine (or at least ccache on voyage's `/storage`) is needed before
   three architectures are built routinely; the image builders already take the browser as a prebuilt input, so the
   workflow exists.
4. **Servo's future.** Two engines double the hardware acceptance, the image inputs and the shipping surface. The plan
   keeps both behind one shell until WebKit reaches Servo's acceptance, then one goes (AGENTS.md). If the intent is
   to replace Servo outright, say so and phase 7 becomes the retirement; if the intent is to evaluate, the measured
   comparison in phases 5 and 6 is the evidence.
5. **Licensing.** WebKit's WebCore and JavaScriptCore are LGPL 2.1 (with BSD parts); static linking into a single
   ELF is fine for a private system but carries LGPL's relinking obligation if the binary is ever distributed. Skia,
   curl, LibreSSL/OpenSSL, ICU, FreeType, HarfBuzz are permissive.
6. **Media.** Video is off in this plan. A `MediaPlayerPrivate` for Dross means software decoders (dav1d, an H.264
   decoder) and an audio path through audiod; it is a project of its own and should be scoped separately.
7. **Wall clock.** Certificate validation depends on the boot epoch the launcher forwards. An RTC/NTP time service is
   already on the architecture plan ("Time, a missing class"); the browser inherits its absence as Servo does.
8. **C runtime scope creep.** Sockets, `poll`, `getaddrinfo`, directories, locks and more stdio land in
   `toolchain/c-runtime` for this port. They are a public-ish C SDK by another name, which `APP-STACK.md` says to add
   "when a program does". This is that program; the additions should be built as the shared runtime they are, with
   the C smoke fixtures extended, not as WebKit-private shims.

## 11. Sources consulted

- WebKitGTK 2.46 and WPE 2.46 notes on Skia: <https://webkitgtk.org/2024/10/04/webkitgtk-2.46.html>,
  <https://wpewebkit.org/blog/2024-wpewebkit-2.46.html>
- Cairo removal and the Skia compositor (2.53/2.54, 2026): <https://bugs.webkit.org/show_bug.cgi?id=306269>,
  <https://blogs.igalia.com/webkit/blog/2026/wip-63/>, <https://speakerdeck.com/mariospr/igalia-and-webkit-status-update-and-plans-2026>
- `DrawingAreaCoordinatedGraphics` split and non-composited mode: <https://bugs.webkit.org/show_bug.cgi?id=305100>,
  <https://bugs.webkit.org/show_bug.cgi?id=159259>
- JSC RISC-V: <https://bugs.webkit.org/show_bug.cgi?id=229035>, <https://bugs.webkit.org/show_bug.cgi?id=234775>,
  <https://lists.webkit.org/pipermail/webkit-unassigned/2022-April/1032599.html>
- PlayStation port: <https://bugs.webkit.org/show_bug.cgi?id=192384>,
  <https://lists.webkit.org/pipermail/webkit-changes/2023-August/290277.html> (pkg-config off),
  <https://lists.webkit.org/pipermail/webkit-changes/2024-February/297712.html> (shared cURL definitions)
- Haiku upstreaming: <https://bugs.webkit.org/show_bug.cgi?id=290172>, <https://bugs.webkit.org/show_bug.cgi?id=288190>,
  <https://github.com/haiku/webkit-new>
- Separated WX heap in JSC: <https://trac.webkit.org/r238564>,
  <https://webkit.googlesource.com/WebKit/+/027d9947be7394fd875bd4e203a72ecbac14d842/Source/JavaScriptCore/jit/ExecutableAllocator.h>;
  W^X approaches: <https://jandemooij.nl/blog/wx-jit-code-enabled-in-firefox/>
- WPE build dependencies: <https://tracker.debian.org/media/packages/w/wpewebkit/control-2.54.2-1>,
  <https://archlinux.org/packages/extra-staging/x86_64/wpewebkit/>, <https://webkitgtk.org/2025/10/07/webkitgtk-soup2-deprecation.html>
