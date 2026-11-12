# Servo native browser port

Build an Oscar browser around Servo, with the complete capabilities of the pinned upstream engine and a final runtime that uses only native dross interfaces. Servo supplies the web engine; dross must supply the browser shell, operating-system integration, graphics, media and security boundaries. A short unixd prototype is worthwhile if it validates the embedding and exposes dependencies, but it is not the delivered port. The recommended starting point is x86_64 on the Mac Pro, followed by AArch64 and a separate RV64 feasibility gate. Budget approximately 6–12 engineer-months for a usable native x86 browser and 12–24+ engineer-months for broad upstream feature coverage and the three processor families, subject to early SpiderMonkey, graphics and media results. These are planning estimates, not measured implementation costs.

## Requirements and baseline

The requested end state is **100% native** and supports everything Servo currently supports. Missing web-platform functionality in Servo itself can be addressed later; functionality already present upstream must not silently disappear in this port. Feature reductions below apply only to intermediate development milestones.

Research baseline, 2026-11-09:

- Dross source: `489fa4252b860d396573b0922fee8df922b65098`.
- [Servo source](https://github.com/servo/servo/tree/694501d2eb9ca40e1ae854619f39bbd77492482f): `694501d2eb9ca40e1ae854619f39bbd77492482f`, workspace version 0.8.0. Pin the complete dependency lockfile with this revision.
- [Servo toolchain](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/rust-toolchain.toml): Rust 1.99.1, matching the current dross native SDK. Its workspace minimum Rust version is a different value; use the pinned toolchain for reproduction.
- This is a development proposal. No Servo build or runtime acceptance on dross has been performed.

“Native” means the browser, engine, JavaScript engine, graphics and media services execute using dross's native ABI. Host-side cross-compilation is acceptable. The final launch must require no unixd, Linux loader/libc, X11/Wayland server, or Linux helper process. Separate native services are acceptable and desirable where they contain authority or failures. Existing native desktop integration alone does not make a Linux-hosted engine native.

Create a feature inventory from the pinned Servo source and establish a supported-host reference build before implementation. The [engine manifest](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/components/servo/Cargo.toml) distinguishes defaults, web features, optional media/device features and tooling. Include HTML/CSS, JavaScript/JIT, the available Wasm implementation, networking, storage, graphics, media, clipboard, accessibility, input, permissions, developer tools and optional device APIs. Record platform conditions: a feature implemented only on a particular upstream platform still needs an explicit dross disposition. Unsupported physical hardware is different from an absent API implementation.

Use a matrix with columns: upstream feature and reference platform, build configuration, upstream test coverage, native dependency, implementation owner, dross test, and remaining gap. Development switches such as disabling JIT or media are temporary entries in this matrix, never grounds to claim parity. Update the matrix on each deliberate upstream revision bump; “current Servo” otherwise becomes an unbounded moving target.

Browser-shell requirements are separate: address entry, back/forward, reload/stop, tabs and windows, page title and load/error handling, zoom/find, downloads and file selection, permission decisions, clipboard, preferences, profile storage and crash recovery. Integrate Oscar's keyboard, touch and text-composition conventions. Use short instructional UI labels. Upstream engine parity does not imply Chrome/Firefox extension compatibility, DRM support, or universal website compatibility.

## Target processors

CPU support, operating-system support and graphics-driver support are separate gates. Servo documents development on mainstream 64-bit operating systems, not dross. Its [Linux x86_64 workflow](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/.github/workflows/linux.yml) and [Linux ARM64 workflow](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/.github/workflows/linux-arm64.yml) provide useful reference configurations; neither proves native dross support.

| Dross target | Assessment | Required acceptance |
| --- | --- | --- |
| Mac Pro 6,1, Ivy Bridge x86_64, D700 | Best first physical target. Mainstream Servo CPU architecture; dross's strongest native C/C++ and GPU evidence. | Build for the oldest supported CPU. Audit C/C++ flags and JIT dispatch for accidental AVX2 or build-host requirements. Test the actual Mac Pro; a newer x86 host is insufficient. |
| LCD Steam Deck, x86_64 | Shares the initial CPU port, with separate graphics, input, power and packaging work. | Full image startup, touch/keyboard, suspend/resume and native graphics acceptance. Current desktop startup issues remain a platform prerequisite. |
| AArch64 QEMU and eventual OnePlus 6T | Upstream ARM64 build coverage makes CPU feasibility promising. Dross has native std acceptance, but its native Mesa wrapper currently targets x86_64. | Cross-build all C/C++ dependencies; validate instruction-cache coherence, JIT memory transitions and atomics. QEMU desktop success does not establish Snapdragon device or GPU support. |
| HiFive Unmatched, FU740/U74, RV64GC, Cedar GPU | Highest risk. Dross supports native RV64 applications, but this review establishes no equivalent Servo RV64 release/test baseline. | Build the exact SpiderMonkey dependency first, test interpreter and JIT separately, avoid assumptions about vector extensions, then test on U74. Validate renderer support independently of Cedar scanout. |

RV64 needs an early address-space audit: [dross's native user range is currently 2 GiB](../rv64/README.md), despite the board's larger physical RAM. SpiderMonkey/Wasm reservations, GC heaps, thread stacks and graphics allocations can fail on virtual-address limits before RAM is exhausted. Measure required reservations and either configure supported smaller allocations or extend the native layout. Do not assume disabling JIT resolves this.

SpiderMonkey has upstream RISC-V JIT work, including [architecture-specific fixes](https://bugzilla.mozilla.org/show_bug.cgi?id=1957559). That is evidence that a backend exists, not evidence that Servo's pinned mozjs build works on U74. Keep RV64 JIT and Wasm status explicit. A no-JIT milestone may establish basic execution but cannot meet the full-capability goal by itself.

## Existing foundations and missing pieces

| Area | Available in dross | Required work |
| --- | --- | --- |
| Rust runtime | Native std, threads, synchronization, TLS, files, clocks and subprocess foundations; cross-architecture smoke coverage. | Audit Servo's complete dependency closure for `target_os = "dross"`, Unix assumptions, allocation, stack use and thread limits. Initial documented TLS participation limit is 128 threads. |
| C/C++ runtime | Native allocation, pthread subset, emulated TLS, constructors/destructors and Mesa-oriented C++ support. | Port SpiderMonkey/ICU, font, image, compression, crypto, database and media dependencies. Audit VM allocation, protections, guard pages, stack discovery, signals/fault handling, locale and filesystem expectations. Current runtime is not general POSIX; exceptions/RTTI and dynamic loading are outside its prototype. |
| Network | Native Netstack3 services; existing desktop TCP/TLS clients; std's network backend currently implements UDP. | Native TCP/DNS plus readiness, cancellation and timeouts for Servo's async stack; port the relevant Tokio/mio interfaces or provide an equivalent native transport integration. Existing clients do not automatically satisfy these APIs. |
| TLS and crypto | Native Rustls/ring integration in desktop applications. | Servo's network manifest uses Rustls with AWS-LC, platform certificate verification and other native dependencies. Port or deliberately replace the provider with equivalent coverage; supply trusted roots, entropy and reliable certificate-validation time. Never disable verification for acceptance. |
| Files and storage | Delegated filesystem roots, persistence and native file operations. | SQLite VFS/locking/durability, temporary files, profile ownership, quotas, cache behavior, cookie/site-data persistence and corruption recovery. Current std lacks several POSIX file operations; measure actual requirements. |
| Fonts and text | Oscar font assets, shaping and text-input integration. | Servo has its own font/layout pipeline. Add dross font enumeration/fallback and FreeType integration; support downloaded fonts and required international scripts. Oscar's shaper does not replace Servo's layout engine. |
| Window and input | OSCR3, native windows, shared pixels, keyboard/touch/composition and toolkit controls. | Servo event loop, wakeups, refresh timing, resize/scale, focus/capture, composition, cursor, clipboard and accessibility adapters. |
| Rendering | CPU desktop compositor, hosted Mesa paths, native RADV triangle/read-only Memory-import proof on D700. | Servo-compatible native rendering context, complete GL/GLES implementation or validated renderer alternative, presentation and resource lifetime handling. Vulkan correctness evidence is not GL support or desktop WSI acceptance. |
| Media and device APIs | Native audio service and platform drivers, with varying acceptance. | Servo media backend, codecs, playback/capture, audio timing, device enumeration, permissions, and enabled gamepad/Bluetooth/XR integrations. Treat each as a feature-parity work item. |
| Isolation | Native capabilities, process launcher and service broker. | Renderer/process topology, restricted resource delegation, IPC/shared memory, crash containment, navigation/permission policy and sandbox tests. Upstream gaol/platform assumptions need replacement. |

Local foundations: [native SDK](../toolchain/README.md), [C runtime](../toolchain/c-runtime/README.md), [native Mesa](../toolchain/mesa/README.md), [desktop interfaces](README.md), [wgpu service](wgpu-remote/README.md), and [current platform acceptance](../STATUS.md). Upstream dependency evidence: [network manifest](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/components/net/Cargo.toml), [font platform selection](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/components/fonts/platform/mod.rs), and [workspace dependencies](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/Cargo.toml).

## Embedding and rendering design

Implement an Oscar shell around the Rust `servo` crate. Use servoshell and the minimal example as references, rather than porting its entire host windowing stack. The [public embedding interface](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/components/servo/lib.rs) provides `ServoBuilder`, `WebViewBuilder`, delegates, `EventLoopWaker` and `RenderingContext`. Keep these behind a small adapter so upstream API changes stay localized.

The native event loop waits for window input, engine wakeups and deadlines. A wakeup must eventually call `Servo::spin_event_loop`; input and navigation calls also need engine progress. Frame-ready notifications trigger `WebView::paint`, then presentation. Coalesce redundant redraws without losing wakeups. Keep network/engine work off blocking UI paths, and bound shutdown and disconnected-service waits.

Start with readback into an Oscar window: convert Servo's image format to the desktop's BGRX/XRGB layout, account for stride and orientation, and respect presentation acknowledgements before reusing buffers. Test scaling and resize races. This is a correctness path; optimize copies only after measuring an end-to-end workload.

**SoftwareRenderingContext is not a self-contained CPU rasterizer.** Its [implementation](https://github.com/servo/servo/blob/694501d2eb9ca40e1ae854619f39bbd77492482f/components/shared/paint/rendering_context.rs) creates a Surfman software adapter and a GL context. The default implementation requests desktop GL 3.2 or GLES 3.0. Therefore even the software milestone needs a compatible native software-GL path, or a tested replacement context/renderer. Audit the complete extension and format requirements, not just that version number.

For the optional unixd stage, evaluate the existing hosted Mesa/offscreen path and Oscar window bridge. For native delivery, evaluate native Mesa GL/GLES with a dross Surfman/context adapter. The existing RADV work supplies useful C runtime and driver foundations but does not establish this path. Servo's optional Vello path is another experiment, not an assumed shortcut: inspect its actual GL/wgpu dependencies, fidelity and required backend operations before choosing it. Dross's current remote wgpu subset lacks compute and other operations, so it is not a general replacement for either WebRender or WebGPU.

Do not put GPU work behind unbounded host waits. Preserve bounded submissions well below the 2-second amdgpu job limit, fence completion, and drain/quarantine rules. A renderer crash must not release memory still owned by pending GPU work. Final graphics services must also be native.

## Initial port development sequence

### 1. Establish the reference and feasibility gates

Pin Servo, mozjs, dependency archives, toolchain and patches. Build upstream on a supported development host using its [build instructions](https://book.servo.org/building/building.html); run the same local fixture corpus that will be used on dross. Record all enabled and disabled features and the host's failures. Set up the feature matrix before changing defaults.

Create small native probes for SpiderMonkey execution/GC/threading, C++ runtime requirements, memory reservation/protection, font rendering, async TCP/TLS and the renderer context. Try x86 first, but cross-build the SpiderMonkey probe for ARM64/RV64 immediately so a CPU blocker is found before shell investment. Disabling JIT is an isolation experiment; follow with real JIT and Wasm probes. Stop and revise the plan if these expose an address-space or runtime redesign.

### 2. Optional unixd embedding milestone

Time-box this to roughly 1–3 engineer-weeks after the host baseline. Use an Oscar window, input and lifecycle adapter with hosted Servo/Mesa to prove local HTML, JavaScript interaction, resize and clean close. Audit libc and loader requirements first; a stock Linux release binary is not assumed compatible with unixd. Skip this stage if it needs substantial compatibility-layer expansion. Preserve reusable shell code and the dependency inventory, not a second permanent browser architecture.

### 3. Native offline browser

Create a separate browser Cargo workspace under `desktop/browser/` to isolate Servo's dependency/toolchain closure from the existing desktop. Add reproducible source preparation, native build and fixture runners beside it; these paths and scripts are proposed, not existing commands. Keep platform fixes in the shared SDK where appropriate and retain small, provenance-recorded upstream patches.

Link native std and the native C/C++ runtime consistently; never mix musl pthread objects or prebuilt Linux libraries into the native process. Add explicit dross target support rather than pretending the target is Linux. Implement the renderer and font adapter, then load delegated offline fixtures. Require a real page with CSS layout, images, selectable text, scrolling, form editing and JavaScript DOM updates. Run with no unixd in the boot manifest and audit ELF dependencies. Add native process containment before expanding to arbitrary remote content.

### 4. Native network and persistent browsing

Integrate TCP/DNS, async readiness, certificate validation and time. Preserve Servo's fetch semantics, redirects, cookies, origin policy, CORS and CSP rather than replacing its network layer with the small desktop HTTP client. Test HTTPS, redirects, compression, HTTP/2 and WebSockets against controlled fixtures, then upstream-supported real workflows. Implement native profile storage, file selection/download grants and restart persistence. Scope grants to browser data; page content must not obtain ambient filesystem or service authority.

### 5. Complete parity and processor acceptance

Restore every temporarily disabled capability. Port media and device integrations, WebGL/WebGPU, JIT/Wasm, multiprocess support, developer tooling and accessibility according to the feature matrix. Do not equate a single-process development build with a sandboxed public browser. Package launcher entries and complete resource/notice files only for configurations that pass acceptance.

Run ARM64 and RV64 gates independently; then test Mac Pro, Deck and Unmatched hardware. Keep phone hardware acceptance separate from the ARM64 QEMU port. Retain a software renderer only if it demonstrates a supported use case, such as deterministic VM tests or hardware without an accepted accelerated path.

## Effort and uncertainty

Estimates assume engineers comfortable with Rust, C++, browser internals and OS interfaces; they include integration and testing but exclude unrelated board bring-up. Workstreams overlap, so rows are not additive calendar commitments.

| Deliverable | Estimated effort | Main uncertainty |
| --- | --- | --- |
| Reference builds, inventory and feasibility probes | 2–4 engineer-weeks | Exact dependency closure and architecture blockers |
| Optional unixd prototype | 1–3 additional engineer-weeks | Loader/libc and offscreen GL compatibility |
| Native runtime, SpiderMonkey and offline rendering | 3–6 engineer-months | VM/signal assumptions and native GL stack |
| Usable native x86 browser with network, storage and shell | 6–12 engineer-months cumulative | Async runtime, persistence, isolation and integration |
| Broad upstream parity and all three CPU families | 12–24+ engineer-months cumulative | Media/device backends, GPU APIs, RV64/JIT and platform acceptance |

Full parity cannot receive a reliable upper bound until the feature inventory and dependency probes pass. Two or three engineers can separate runtime, graphics and shell/media work, but shared ABI and renderer decisions limit parallel progress. Ongoing upstream rebases, security fixes and conformance testing require continuing ownership after the first release.

The earliest decisions are the native rendering backend, SpiderMonkey's memory/fault-handling strategy, RV64 address-space needs, and media backend approach. Also establish a representative site corpus and acceptable startup latency, memory use, scrolling and responsiveness on each physical machine. These are requirements to measure and agree, not performance promises derived from CPU specifications. No additional product-scope decision is needed to begin the feasibility work.

## Acceptance and evidence

Use a supported-host build of the same Servo revision as the comparison. Run targeted Web Platform Tests and deterministic local fixtures on both; distinguish upstream failures from dross regressions. Track all known differences in the feature matrix. A rendered screenshot alone proves neither working input nor web-platform parity.

- Runtime: GC stress, thread/TLS teardown, memory/protection failures, entropy, clocks, resource exhaustion, interpreter/JIT/Wasm correctness and repeated launch/close.
- Browser: navigation/history, tabs/windows, resize/scale, mouse/wheel/touch, keyboard/composition, font fallback, accessibility, downloads, permissions and profile restart.
- Network/security: valid and rejected certificates, DNS failure, cancellation, redirects, origin/CORS/CSP checks, unauthorized file/device access, renderer crash and broker disconnection.
- Graphics/media: reference pixels with documented tolerances, animation, WebGL/WebGPU tests, playback/capture and device loss as each capability lands.
- Native closure: inspect every executable/service and launch a manifest without unixd. Verify absence of Linux loader/library dependencies and hosted helper fallback.
- Hardware: separate correctness from throughput. Record cold/warm startup, memory high-water mark, page-load and input latency, scrolling frame times and CPU/GPU load on a fixed corpus. On D700 retain sustained clocks with `scripts/with-clocks.sh`, source pins, commands and before/after results. Do not infer dual-GPU behavior from a single-card run.

Store source identities, commands, feature manifests, logs, fixture hashes and screenshots under `results/servo/`; keep only reproducible intermediates in `target/`. Use each machine's tailnet address for fixture-server binding and `NAME.tdf.sh:PORT` in shared URLs. Follow the repository's GPU reservations, finite hardware tests and recovery rules. GPU/model work on Voyage requires gpuq; ordinary source inspection and CPU builds do not establish GPU acceptance. Retire remote scratch trees with `scripts/retire-scratch.py`, preserving evidence.

The initial port is accepted when a reproducible native x86 build opens an interactive local and HTTPS page in Oscar, survives repeated navigation/resize/restart, persists scoped profile data, and shuts down cleanly with no unixd dependency. This is an intermediate acceptance gate. Project completion additionally requires the upstream-capability matrix and each claimed processor/platform gate to pass, with remaining upstream gaps clearly separated from port defects.
