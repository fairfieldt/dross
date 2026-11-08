# Quake wgpu prototype

Richter's Quake1 client and GPU renderer run through Oscar's shared wgpu device
and native window. The local session starts the original protocol15 dedicated
engine for QuakeC simulation. This is a silent prototype: audio output is not
implemented. See [PROVENANCE.md](PROVENANCE.md) for upstream revisions/licenses.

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

Build native images with `DROSS_MUSL_LIBC=/path/to/ld-musl-ARCH.so.1
./build-musl.sh x86_64` (or `riscv64`). The server has its own
[build instructions](server/README.md). Build output is regenerated under
`target/bin` and must be staged with the matching native desktop protocol.

Native client bootstrap: `window` capability; `quake`, `gpu-bus`,
`gpu-backend=vulkan|gles`, and either `demo` or `server` values. Mesa's loader
environment must exist at process creation. Native Vulkan copies the GPU
render target directly into imported shared window memory; GLES uses GPU
rendering followed by CPU readback for presentation. Both backends use the
same world renderer and single-sample pipeline.

Native `oscar-quake-wgpusession` receives `window`, `server-image`, and
`client-image` capabilities. It starts an ephemeral local server, waits for a
loaded map, supplies its numeric endpoint to the client, and stops/reaps the
server when the client exits. Optional `map` defaults to `start`.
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
retained matched desktop cohort; this OSCR v3 port requires combined acceptance.

Retained validation is under `results/wgpu-multigpu-20261107/quake`: D700
Vulkan/GLES world screenshots, matched world-region comparison, original-server
network gameplay, and native Oscar presentation/resize/input/close boot logs.
These are feasibility results, not full game or backend conformance.
