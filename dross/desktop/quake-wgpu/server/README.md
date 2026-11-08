# Quake dedicated server

This is the original Quake engine running its dedicated server, including the
QuakeC VM, maps, monsters, physics and protocol15 networking. It runs in a
separate process from the wgpu client. The null platform drivers require no
Vulkan, OpenGL or SDL library. Game PAK files are supplied separately.

Build on the host with `cargo build --release --target-dir target` from this
directory. Cross-build dynamic musl executables with:

```sh
DROSS_MUSL_LIBC=/path/to/ld-musl-x86_64.so.1 sh build-musl.sh x86_64
DROSS_MUSL_LIBC=/path/to/ld-musl-riscv64.so.1 sh build-musl.sh riscv64
```

Outputs are `target/musl-ARCH/bin/oscar-quakeserver`. Use the loader from the
matching native bundle. The executable has PT_INTERP and needs only musl.

For a host test, discover its tailnet IPv4 address and supply it explicitly:

```sh
./target/release/oscar-quakeserver -dedicated 1 -basedir /path/to/quake \
  -ip TAILNET_IPV4 -port 0 +deathmatch 0 +coop 0 +map start
```

`-basedir` contains `id1/pak0.pak`. Port0 selects an ephemeral port. The ready
line prints its actual value; connect using the host's NAME.tdf.sh address.
`-ip` accepts an IPv4 literal. Send SIGTERM or SIGINT to stop cleanly. Console
commands such as `map e1m1` are also accepted on stdin.

## Native launcher interface

With DROSS_BOOTSTRAP=1, bootstrap handle1 supplies optional values `quake`
(default `/root/quake`), `bind` (default127.0.0.1), `port` (default0), and `map`
(defaultstart). The internal native game uses loopback because Oscar has no
tailnet interface. Defaults apply when the executable receives no arguments.

The optional `ready` channel receives exactly seven bytes: ASCII `ready`
followed by the actual UDP port as u16 little endian. It is sent after the
initial map becomes active; the server then closes that handle. The game
session connects the client to that port. The optional `control` channel accepts
`stop` (four bytes) or `restart` (seven). Restart requests `map start`; the server
sends `restarted` only after the actual new map is active. Closing the control
peer requests shutdown. The server runs Host_Shutdown, joins the control thread
and exits0. The session owns/reaps it after the renderer exits; launcher-level
shutdown waits for that session cleanup. See the [game guide](../README.md).

`test-server.py` checks dedicated startup, ephemeral-port reporting, UDP server
info, real map changes, and graceful stop. Use `--bind` with the host tailnet
address. Full protocol15 signon and authoritative movement are validated
with the actual Richter client; retained results are documented in
results/wgpu-multigpu-20261107/quake/server/REPORT.md.

See PROVENANCE.md for pinned upstream sources, modifications and licensing.
