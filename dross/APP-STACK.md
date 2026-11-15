# Native application stack

The implemented native stack follows the implementation order in
[Oscar application API design](API-DESIGN.md) with real applications as acceptance
tests. Native applications are `no_std + alloc`; there is no native Rust `std`
port. Programs needing `std` use the Unixd/Linux adapter.

## Current programs

Chat, webb3, Notepad, Scrawl, Six, Controls, the launcher, system keyboard,
MicroPython and Quake (vkQuake, on the platform's Vulkan driver module) run
natively. `oscar-terminal` is the native byte-stream window; `oscar-term`
provides Linux shell tabs. Six uses a Linux helper for external tools. Doom uses
Unixd/Linux compatibility. fsd serves native
file capabilities and the Unix filesystem adapter. See [STATUS.md](STATUS.md) for
profile-specific tools and acceptance limits.

## Tests

`desktop/ui-native/test-qemu.py --webb3` boots native webb3 against a fake server. It
lists tasks, opens one, loads a PNG and a JPEG, sends a message, shows the reply as it's written,
says when it has seen it, and shows a question. `--webb3-tls` does
so over TLS, and `--webb3-untrusted` checks that nothing reaches an untrusted server. `--webb3-net` and
`--webb3-net-tls` run its network thread, which waits on one `events::Events` queue, against a server that fails each
way it can. Set `OSCAR_UNIX_MODULES` to
`unix/target/esp/modules` after `unix/build.sh`. The selftest's `sync_tests.rs`
checks the runtime's primitives and heap. `test-qemu.py --chat-network` boots the
native chat window against a fake server it finds by name, with no Linux socket
service in the image. `linux/rwfs/native-files-test.py` checks file capabilities,
including escape attempts, across a reboot, and the disk from outside. `test-qemu.py
--apps` saves a file from native Notepad and reads it from outside. `test-qemu.py
--python` runs MicroPython's checks, then types at its prompt in the terminal.

## Phases

| # | Work | Done when |
|---|---|---|
| 0 (done) | Build webb3 in a script. Boot test against a fake server. | The Linux build passes the test |
| 1 (done) | Runtime: parking, `Mutex`, `Condvar`, channels, CPU placement, stack size, sleep, growable heap, fallible large allocations | Selftest stress checks pass; oversized input fails cleanly |
| 2 (done) | Network: blocking stream with deadlines and buffering, hostname lookup through `Resolver` | `oscar-chat-gui` runs natively |
| 3 (done) | Launch: per-app grants, network and secret handles, a Linux or native choice for every entry | Native webb3 connects with only its grants |
| 4 (done) | `no_std` PNG, JPEG and Markdown; lower memory limits | Native webb3 matches the Linux build, including pictures |
| 5 (done) | TLS for native network clients | webb3 reaches a TLS server and rejects a bad certificate |
| 6 (done) | Files: directory and file capabilities from fsd, Rust client | `oscar-notepad` runs natively, including saving |
| 7 (done) | Console: a `console` channel of raw bytes, the terminal's stream | A native REPL runs in `oscar-terminal` |
| 8 (done) | C in native programs, with no floats across the boundary to Rust | Native MicroPython runs |

CPython on Linux compatibility is a separate track and depends on none of these.

## What the phases didn't need

A native PTY service: a program on the console does its own echo and line editing, as
MicroPython's `readline` does. `oscar-term`, with tabs of Linux shells, is what still
needs a PTY and stays a Linux program.

A public C SDK or libc: C links into a Rust program, which owns the system calls.
`user/python/port/oscar.h` is the whole boundary, and passes no floats, because Rust on
`x86_64-unknown-none` passes them differently from C. `desktop/tools/cc-native` compiles
the C, with hardware floats inside it. Thread-local storage: nothing native has needed
it. Add these when a program does.

## Constraints

Pictures stay supported: decoded images stay within the program's memory account and
fail by showing the picture's name. `webb3/tests/image_memory.rs` holds the limits.

webb3 uses TLS when it has a `ca` grant, and sends its device key in cleartext
without one. TLS trusts only the granted roots and fails with no clock. With a `proxy` value its connections go
through that SOCKS5 proxy, `tailscaled`'s on a tailnet.

A directly passed channel serves one client. Full desktop profiles use the service
broker to create fresh file/network connections on each start; do not wire a
one-shot channel as a reusable app grant. Webb3 can open Settings without a key
and save server credentials in its granted files directory. A boot-module key is
still supported; images containing private keys must remain private. A SOCKS
proxy resolves hostnames for that connection; direct hostname use needs a resolver
grant. Packaged proxy routing is not proof of real Tailscale enrollment.

Follow the [development guidelines](../AGENTS.md): remove candidates and switches
that don't show a benefit, and measure performance claims end to end.
