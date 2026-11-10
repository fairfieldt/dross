# pi and Webb3 on x86 Dross

This packages the real `@earendil-works/pi-coding-agent` 1.3.0, Alpine Node
24.22.1, its shared libraries and ICU data, and the existing Webb3 daemon and
pi extension. The daemon snapshot uses notify’s 500 ms polling watcher because
unixd has no inotify ABI, and updates through this Dross package rather than
replacing itself with a host Linux build. Its session, RPC and MCP logic is
unchanged. Execution uses Dross's native unixd service. No agent runs on
the QEMU host. The add-on contains no account credentials or provider proxy.

From the repository root:

```sh
python3 dross/linux/pi/prepare.py --webb3-source /path/to/webb3
python3 dross/linux/pi/run-test.py --webb3-source /path/to/webb3 \
  --out results/pi/acceptance
```

To check updated OS services against a previously built, immutable runtime:

```sh
python3 dross/linux/pi/run-test.py --runtime /path/to/runtime.tar \
  --runtime-sha256 RECORDED_SHA256 --out results/pi/integration
```

This verifies the archive and both package locks, then builds and tests the
current kernel, Unixd, fsd and network service without rebuilding pi or silently
selecting another Webb3 revision. An exported source tree without `.git` also
needs `--source FULL_COMMIT`, as with the normal image builder.

The build needs the normal Rust/Zig toolchains, npm, cargo-zigbuild and network
access to the locked public packages. Webb3's Cargo and plugin sources must
match its HEAD; unrelated documentation changes are allowed. The acceptance
runner additionally needs e2fsprogs, SSH/rsync, and an existing Linux KVM host
(`--host voyage.tdf.sh` by default, or `--host local` on that Linux KVM host). It uses a private staging directory, no
physical devices, no GPU, and no external guest network. Run it serially within
one checkout. Each VM has a 280-second bound.

`dross/target/pi/runtime.tar` is an add-on for image builders. Add it as a source
to `linux/mkroot.py` when creating a new filesystem-backed Unix root. It adds
`/opt/pi`, `/usr/bin/pi` and `/usr/bin/webb3-daemon`; check for an existing
installation at those destinations first. It keeps the root's shell, musl
loader, libraries, certificate configuration, home directories and accounts.
Use the matching kernel, unixd, fsd and Netstack3 service from this branch. The root needs
`/lib/ld-musl-x86_64.so.1` (the existing Alpine 3.24 Unix userland),
BusyBox or equivalent shell tools, a writable home, and the normal network
service. Do not place the dependency tree in the boot RAM archive: it exceeds
that backend's 4,096-node limit. `target/` output is regenerable.

The normal Deck and Mac builders accept the immutable archive directly:

```sh
cargo xtask image indite --source FULL_COMMIT --out results/indite-pi -- \
  OTHER_DESKTOP_INPUTS --data --pi-runtime /retained/runtime.tar \
  --pi-runtime-sha256 RECORDED_RUNTIME_SHA256
```

The builder checks the archive and package locks, adds its dependencies to the
new `data-root`, and places only `/opt/pi` and small command entrypoints in the
boot archive. `cargo xtask image` retains `pi-runtime-data.tar` and its manifest
beside the EFI image. Provision those package-owned data paths before booting;
an existing Pi installation must be preserved or replaced explicitly. Home,
accounts, shell, loader and system libraries are not copied from the add-on.
With the profile's default `HOME=/root`, the command entrypoints keep Pi state
at `/data/home/.pi/agent` and daemon state at `/data/home/.local/state/webb3`.
Explicit state variables or a custom home are preserved. No daemon is started,
paired or signed in by image packaging.

In the Dross terminal, `pi` starts the genuine CLI with the Webb3 extension.
`/opt/pi/node` starts its private Node runtime. Node descendants inherit the
matching library and ICU paths. To select the user's requested model:

```sh
pi --provider openai-codex --model gpt-6.1-sol
```

Webb3-owned tasks supply their model through its existing RPC launch path.
Pair the guest with the existing server using `webb3-daemon connect SERVER_URL`,
then use the normal `webb3-daemon run` configuration. Provider sign-in is
separate: use pi's normal `/login openai-codex` flow inside Dross. Do not put
host OAuth files or API keys in this package, a fixture disk, source, or logs.
No scoped pi credential transport was found in the inspected Webb3 worker;
its scoped Claude transport does not authorize copying pi credentials.

The acceptance fixture runs the actual packaged pi and daemon. It checks:

- Unix descriptor access modes and musl's nonmoving `mremap` stack probe.
- Filesystem-backed Unix sockets, mode changes, peer credentials, permission
  denial, unlink and rebinding.
- JavaScript, file I/O, randomness, child processes, worker threads, trusted
  roots, Unicode/ICU, and pi's actual Photon WASM dependency.
- Host lookup, c-ares DNS over UDP, verified TLS over TCP, and HTTP fetch.
- Netstack3 keepalive defaults, bounds, real probes, lost-peer timeout, and
  DSCP bits on emitted packets.
- Real pi RPC, a deterministic loopback **protocol fixture** driving pi's
  write/edit/read/bash tools, persisted conversation, and a fresh-process resume.
- The real Webb3 extension and daemon, MCP tool discovery and an actual pi extension tool call, and readable pi
  conversation bytes shipped over the normal WebSocket protocol to a hermetic
  server peer, plus an actual daemon-owned pi task start and completed turn.

The protocol fixture is not a model and is never included in `runtime.tar`.
The test first verifies selection of `openai-codex/gpt-6.1-sol` without submitting
a prompt. Synthetic turns explicitly use `dross-fixture/fixture`; they make no
live provider calls. A live-provider turn, account pairing, external guest
connectivity, the graphical desktop and pi's interactive TUI need separate
acceptance. The test preserves serial output, source snapshots and image hashes
under `--out`. No authenticated-provider success is implied by these checks.

Each `--out` must be empty. After the private VM stops, the runner preserves
the synthetic daemon log, owned-worker logs and session state there, including
on failure. Startup timestamps and child exit details are in the serial log.

On failure, `MCP-FAILURE` records the controller's tool events and WebSocket
request/reply boundaries. The private pi also receives `SIGUSR2` to save its
in-memory MCP stages as `pi/mcp-diagnostic.json`, if it can still handle signals.
There are no per-call trace writes. This instrumentation applies only to the
fixture's extension copy and is excluded from the runtime package. Passing
instrumented runs do not resolve an intermittent failure.

Add `--startup` to run the bounded eight-cycle startup reproducer instead of
the full suite. It uses the same real pi, daemon and hermetic protocol peer.
