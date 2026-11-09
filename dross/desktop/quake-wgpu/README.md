# Quake wgpu

Richter's Quake1 client and GPU renderer run through Oscar's shared wgpu device
and native window. The local session starts the original protocol15 dedicated
engine for QuakeC simulation. This frontend is silent: audio output is not implemented. The separate classic
Quake launcher entry retains the existing save/load and multiplayer UI. Both
packaged Dross game paths are silent; no working audio output is claimed.
The wgpu entry provides local singleplayer, a working Resume/New game/Console/
Quit menu and protocol15 external-server connection through the command line.
It does not offer placeholder options or claim save/load support. See [PROVENANCE.md](PROVENANCE.md) for upstream revisions/licenses.

This directory is a standalone Cargo workspace. Host tools needed: Rust,
`glslc` and, for the dynamic-musl builds, Zig and the Rust musl target.

```sh
cargo build --release --manifest-path dross/desktop/quake-wgpu/Cargo.toml
# Run against an existing original NetQuake protocol15 server:
dross/desktop/quake-wgpu/target/release/oscar-quake-wgpu \
  --base-dir /path/to/quake --backend vulkan --connect SERVER:PORT
# Deterministic finite demo proof, without a window:
dross/desktop/quake-wgpu/target/release/oscar-quake-wgpu \
  --base-dir /path/to/quake --backend gles --demo demo1 --frames 120 \
  --output /tmp/quake.ppm
```

Use `--bus N` to select an AMD PCI bus. `--check-input` with `--connect` and
`--frames 240` sends a bounded native W-key hold and verifies the authoritative
server player moves. Finite checks require a loaded world, textured world
pixels above the HUD, and changing hashes of that world region.

Build the native game/session and hosted graphics helper with Rust 1.99.1,
rust-src, Zig and the matching runtime loader:

```sh
python3 dross/desktop/quake-wgpu/build-native.py --arch x86_64 --libc /path/to/ld-musl-x86_64.so.1
```

Output is under `target/native-ARCH/bin`. The game is a static native-ABI ELF
using the new Rust std backend. `toolchain/README.md` also covers building it
inside dross with the shipped unixd compiler. The local C server has its own
[build instructions](server/README.md) and remains hosted through unixd.

The native client receives `window`, `graphics`, `files` and, for gameplay,
`network` capabilities, plus its arguments and boot time. The session supplies
`quake=/` inside the delegated read-only asset directory. `demo` or a numeric
`server` endpoint selects the workload. `gpu-backend=vulkan|gles` selects the
renderer; the graphics service negotiates native Memory import or readback.
Only that hosted service receives Mesa's loader/preload environment.

Native `oscar-quake-session` receives `window`, `server-image`, `client-image`,
`graphics-image`, read-only assets as `files`, and native UDP as `network`.
It starts an ephemeral local server, waits for its loaded map, starts a hosted
graphics service and a native client, and reaps them on close. Optional `map`
defaults to `start`. The earlier Linux-ABI `oscar-quake-wgpusession` and
`build-musl.sh` remain for retained compatibility tests.
The OS must provide its UDP-capable Netstack3 service; an older TCP-only netd
cannot create the game's sockets.
`oscar-quake-wgpuaccept` receives display/scanout/windowd/quake-image capabilities;
with server-image/client-image it can test the supervised session. It verifies
acknowledged world frames, native keyboard reports, two real window resizes,
close, and windowd's normal firmware restore path.
For an isolated local fixture, also supply `netd-image` and a registered
`net-service` endpoint. It starts the real Netstack3 loopback service with an
inert Ethernet endpoint, without granting access to a physical NIC.

Keyboard uses Richter's defaults (WASD, mouse look, Ctrl/left click attack,
Space jump, Escape menu, backtick console). Gamepad uses left stick movement,
right stick look, A jump, X use, R2 attack, Start menu. Focus loss releases held
keys/buttons and resets pointer history.

The current integration uses OSCR v3: physical reports drive held game controls,
and committed `Text` events supply console characters after layout/composition.
Key releases do not type characters. Earlier hardware results below used their
retained matched desktop cohort.

Retained validation is under `results/wgpu-multigpu-20261107/quake`: D700
Vulkan/GLES world screenshots, matched world-region comparison, original-server
network gameplay, and native Oscar presentation/resize/input/close boot logs.
These use the compatibility renderer and are feasibility results, not validation
of the new native Memory-import boundary or full backend conformance.

## Packaged desktop

Supported physical x86 Vulkan and RV64 GLES profiles ship a separate **Quake
wgpu** entry. x86 and RV64 select the native game/session and hosted graphics service.
**Quake (classic)** remains the existing vkQuake/QuakeSpasm engine.
ARM and software-only VM profiles keep that existing software path; they do not
advertise a hardware-only adapter as playable. The launcher's `gpu-hardware=1`
bootstrap profile selects the additional entry, with explicit `gpu-backend` and,
for Vulkan, `gpu-bus`. Mac uses bus06 for both windowd and native import;
Deck uses bus04. Each Dross GPU client receives its own delegated channels;
Unix sockets remain the Linux VFIO transport. RV uses GLES/r600 and GPU readback,
with no Vulkan bus selector.
This does not establish cross-D700 import or acceptance of a second GPU's work.

The launcher supplies client/server/graphics images and retains a private session-control
channel for each start. A normal close, Quit, launcher stop or lost launcher peer
requests renderer exit first; the session waits/reaps it before stopping/reaping
the CPU server. It never forcibly kills a renderer as GPU reclamation. A missing
renderer exit retains the server/control/process capabilities and withholds the
launcher's session shutdown success. New game resets the real server to `start`,
waits for map readiness and reconnects a fresh client state. Both engine processes
are new on an ordinary close/reopen. The local bind is loopback/ephemeral only.

Physical OSCR3 reports drive held game controls; committed Text supplies console
characters. The console also publishes a revisioned context-free input target
for the trusted virtual keyboard, replying to Commit/composition/Action/control
keys and rejecting positional edits to scrollback. It is not an editable widget
document. Its Quake bitmap font shows `?` for unsupported glyphs; UTF-8 input is
not an assertion of Unicode font coverage. Focus/menu changes release held game
bindings. Gamepad A selects menu items, B cancels and Start opens the menu.

For x86, fsd's `assets-root` exposes the Quake directory as the read-only `assets`
service, and the broker grants `assets` and `net/datagram` to the launcher. The
packaged profiles configure this alongside the existing document/source roots.
Existing installations need the matching boot image and updated broker/fsd
profile before shipping this catalog. The VM acceptance exercises the normal
catalog, real local UDP gameplay and launcher close/reopen with the exact
guest-built game/session. Physical GPU validation remains separate.

RV64 packages a separate read-only RAM ext4 asset image, served by the existing
fsd block protocol. Its asset fsd registers only `assets`; the NVMe home fsd keeps
its existing `files`/`source` names and data. The local hosted server reads the
matching PAK in the packaged RAM runtime root. `rv64/build-desktop.py` writes
`quake-native-manifest.json` with native/hosted ELF ABIs and the PAK/Mesa/shim/loader
hashes. `rv64/test-quake-assets.py` checks the real native asset service under
RV64 QEMU, including confinement, read-only access, home registration and cleanup.
The `--nvme-root` variant requires a separate audit of the existing on-disk
loader/Mesa/PAK; the manifest marks that its prepared RAM runtime is not shipped.
This CPU gate does not qualify physical rendering or gameplay.

The exact packaged PAK and Mesa/shim/loader closure must be audited on every
platform; frontend/session/server share one source pin/protocol. CPU host tests
or software classic-Quake acceptance do not establish hardware wgpu rendering.
