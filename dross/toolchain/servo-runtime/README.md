# Servo native runtime acceptance

The M2 cohort is a real Servo WebView embedding at
`dross/desktop/browser/engine/m2`, built with all pinned default features.
Its local data page runs JavaScript, changes the title and background, then
requires a complete 128 by 96 green RGBA readback before clean shutdown.
`--software` explicitly selects Mesa software rendering for a CPU guest.
`--hardware` requires the shared native Honeykrisp provider and has no fallback.
A CPU guest pass does not establish M2 GPU rendering or window integration.

`dross/desktop/browser/tools/build-m2.py --out EVIDENCE_DIRECTORY` builds and
verifies the real AArch64 ELF. Run from an owned checkout with the pinned Rust
and Zig toolchains. Check free space first. Set `DROSS_AGX_MESA_ROOT`,
`DROSS_HONEYKRISP_ROOT` and `DROSS_HONEYKRISP_RECORD` to checked, task-owned
provider copies under that checkout. The shared provider verifier remains
mandatory. Keep source/destination hashes when copying SDK inputs. Build scripts
must not read another checkout's target directory.

The builder authenticates the pinned upstream source, applies recorded patches,
uses the exact native external lock identities, builds offline after dependency
preparation, and records actual Servo features, owned input hashes and ELF hash.
Use the prepared directory-source Cargo home for offline lock authoring:
`tools/refresh-native-lock.py` permits local path packages, but rejects added or
changed external identities. Its CARGO_HOME must point to that owned prepared
home; a bare archive cache is insufficient without its Cargo registry index.

`test-vm.py --help` lists the primitive executables and paths needed for a
four-CPU AArch64 guest. Add `--servo SERVO_ELF --supervisor SUPERVISOR_ELF` to
run the real page as a supervised child with the explicit `--software` argument.
Also pass `--tls-roots OWN_PUBLIC_CA_PEM` to delegate a bounded, hashed readonly
Memory asset before Servo resource workers start. This startup gate does not
qualify TLS/network behavior. The recorded CPU fixture copies the root-owned
system public CA bundle into its own cache with source/destination hashes.
`--servo-profile-denied` checks that an explicit inaccessible profile stops
startup with supervised exit 101 and cannot reach paint success.
No files, network or GPU capabilities are delegated in that mode. The real
SQLite VFS first rejects unconfigured initialization, then the fixture explicitly
enables memory-only SQL and verifies that file-backed opens still fail. Native
no-profile storage uses Servo's existing memory engines without ambient /tmp.
Persistent SQLite storage requires a qualified Files service and is not covered
by this cohort. Font-free local content is the initial acceptance target.

The engine-only gate uses `tools/build-native.py --arch aarch64 --debug-checks
--out EVIDENCE_DIRECTORY` for optimized SpiderMonkey with DEBUG and protected
data assertions. Pass its ELF as `--engine` instead of `--servo`. The gate
executes actual Ion, GC, Wasm out-of-bounds and illegal-instruction traps on both
main and child-runtime owner threads. A dedicated fault worker may access the
owner context only while its kernel fault is stopped; callback state must not
require a lock held by that owner. Handler TLS is not faulting-thread TLS.

VM_CONTROL's new protection API rejects simultaneous write and execute. This
is not a global physical W^X guarantee: inherited map/loader/writable-alias
paths require a trusted broker. Registered stack bounds are allocation metadata,
not proof of current SP or present mappings. See API.md and MEMORY.md.

Retain commands, source hashes and logs in primary results; keep rebuildable
sources, SDK copies, ELFs and guests under the owned target directories and
remove them after their last consumer. Root owns integration and M2 hardware
acceptance. No remote publication is part of this handoff.


The next local-page window cohort builds with `browser/tools/build-m2.py
--bin oscar-browser-window --out EVIDENCE`. It reuses the pinned D700 shell,
navigation, input and sole Servo/GL owner thread from 7913ded33e. Its normal
homepage stays `about:blank`; `--window-fixture` selects a deterministic page
with text, an input and a button. This cohort initializes only real ephemeral
SQLite and receives no files, resolver or network connection.

`oscar-servo-window-cohort` accepts exactly a child image, private control,
factory connection, ordinary window channel, and bounded readonly snapshots
named `font/noto-sans`, `font/noto-sans-bold` and `asset/tls-roots`. Lengths
must be 1..1048576 and digests must be 64 hexadecimal bytes. The consumers
verify each completed snapshot before font/root registration. The carrier
closes its original window/factory/renderer slots before launch121. The child
never receives display, seat, device, system or factory authority.

`test-window-authority.py` uses actual init/syscalls and eleven rejected-launch
controls. Mock CONNECT/window transport proves grant attenuation and final peer
closure while the child is still alive; it is not engine or GPU evidence.
`test-window.py` separately runs the real WebView and production CPU damage
windowd with an in-memory framebuffer. The trusted controller alone holds the
display/seat handles. It requires visible page-font pixels, pointer focus and
DOM keyboard edits, a DOM button click, a real Configure/resize frame, title-bar
close, final FrameDone and clean supervised JS/context/fault-worker destruction.
This CPU test explicitly selects software rendering; Root alone tests native
Honeykrisp GL with the same shell. No window hardware acceptance is implied by
these CPU controls, and no network/TLS/profile/WAL behavior is qualified.


The scripted native-window increment uses `servo-window-script` as a trusted
private acceptance actor. It relays the real OSCR window protocol unchanged,
retaining bounded owned messages across ShouldWait, and never creates a server
reply. It checks real FrameDone serials, DOM titles and framebuffer colors;
resize additionally requires the matching Configure/PresentConfigured/FrameDone.
It requests close through the real title bar and requires Closed plus browser
peer retirement with no outstanding frame. Only then does it send its private
`servo-window-interaction-v1` done token. Init also requires private-carrier exit0.

The actor's five roles are ordinary browser/windowd relay channels, a write-only
seat endpoint, a write-only done endpoint and a read-only framebuffer view. The
browser keeps its existing seven roles and receives none of this authority.
The display view validates stride, offset, current RGB/BGR/10-bit encoding and
backing bounds before raw volatile reads; it never writes display memory.

The controlled hardware graph adds one seat sender, starting the script before
the production `oscar-session` consumes the receiver. All physical recovery
actors and the sole Apple AGX owner remain unchanged. The software gate runs
this same script and production session/windowd with real software Servo, a
padded stride/nonzero framebuffer offset and each current pixel encoding.
The script proof's host tests discriminate stale frames, forged acknowledgements,
wrong resize generations, missing close/peer retirement and bad backing bounds.
These host/CPU gates do not establish native hardware interaction; Root owns that
step. No fake private software GPU path or new browser service is introduced.


The ordinary `oscar-launcher` now includes Browser when its engine and common
native supervisor images are supplied. Its fixed local-page route requests one
fresh restricted renderer, registers the ordinary named APPC window and installs
fault supervision before child launch. It passes only the window, bounded RO
font/CA assets and private controls. Catalog file reaches, generic
`grant/`, file and argument inheritance are rejected or bypassed on this route.
Normal launch opens `about:blank`; the cohort alone sets `browser-page=fixture`.
The explicit software CPU fixture requires `gpu-software=1` and that fixture or an
explicit `browser-url`; no missing-renderer condition enables a fallback. `start=browser` is the existing
ordinary launcher's boot-start route, sharing its catalog/start/reap path with
interactive selection. This cohort qualifies boot-start, not launcher-palette UI.

`test-launcher.py` runs the real engine, launcher, production session/windowd and
bounded controller through launch, DOM input, resize and title-bar close. The
controller bridges the launcher's actual APPC endpoint without synthetic replies
and requires its real managed-child retirement ACK before reporting done.
`test-launcher-authority.py` separately discriminates invalid asset metadata and
missing renderer, checks exact child roles against poisoned generic grants, and
proves the renderer/window final peer closure and supervised exit. Its mocked
transport is solely CPU authority evidence. No new public service or interface,
files capability, browser default page, or compositor is introduced.

## Network pages

When the launcher has the broker view (`services`), each Browser start gets a
fresh connect-only `net/connect` factory as `network-tcp`; without it the browser
still runs and local pages work. A `grant/oscar-browser-window/resolver` channel
(netd's `native/resolver`) goes to the first start only. `%browser-url=URL` (an
absolute http(s) URL) replaces the start page. The browser defaults `RUST_LOG`
to `warn`, so engine network and certificate errors reach the system log.

`servo-window-script` takes `%page-title=TITLE` (`%20` for a space) and
`%flow=full|load`. `full` runs the fixture interaction on a served copy of the
fixture page; `load` waits for the title, a completed frame and drawn page
content, then closes through the title bar.

`test-launcher.py --url URL --title TITLE [--flow load] --virtiod ELF --netd ELF
--serviced ELF` boots virtiod and netd with QEMU user networking (host
10.0.2.2, DNS 10.0.2.3). `../../desktop/browser/tools/serve-test-page.py`
serves the fixture page over HTTP or HTTPS and logs each request with its user
agent. Keep fixture keys in `~/.config/dross/`. For a test CA, pass a roots
bundle that appends it to the public one. `build-network-packet.py` makes the
same change to a tested Hallow boot-start Browser packet: broker view, resolver
grant, URL, script title/flow and optional roots bundle.

## Desktop Browser and profile

Every desktop carries Browser: `aarch64/build-desktop.py --browser ELF` (through
`cargo xtask image aarch64 --out DIR`, which passes the one
`desktop/browser/tools/build.py --arch aarch64` left) adds it to the launcher. In the VM it renders on the CPU (`%gpu-software=1`); `apple/desktop.py`
drops that for the M2, whose hardware desktop adds the AGX grant. The launcher
lists Browser only with a gpu grant or configured CPU rendering.

With a writable files service, each start gets a fresh endpoint for
`.apps/oscar-browser-window` in the user's files, never the files themselves;
the browser keeps Servo's profile in `/profile` there through the native SQLite
VFS, which needs fsd's file locks. Without one it logs why and keeps data in
memory. `test-launcher.py --disk IMG --fsd ELF` checks a profile across two
boots with `serve-test-page.py`'s `/storage` page. `test-desktop-browser.py
--desktop DIR/image --work NEW --out NEW` boots the full VM desktop twice: it
opens Browser from the launcher with Super-Space, types the page into the
address bar after Ctrl-L, and requires the second boot to read back the first
boot's stored value.

netd must accept the `CONFIGURE` stream right that the runtime requests on every
connect; a netd without it denies every browser connection with
PermissionDenied.
