# Native application stack plan

This plan moves Oscar's applications from the Linux compatibility layer to the
native environment. It applies the implementation order in
[Oscar application API design](API-DESIGN.md) with real applications as acceptance
tests. Native applications are `no_std + alloc`; a Rust `std` port stays out of
scope until these foundations exist.

## Starting point

`oscar-chat-gui`, webb3 and `oscar-notepad` are native. `oscar-term` is still a Linux
program. The kernel's mount keeps its own fsd protocol, which is crash-tested and which
native programs don't use.

## Tests

`desktop/ui-native/test-qemu.py --webb3` boots native webb3 against a fake server. It
lists tasks, opens one, loads a PNG and a JPEG and sends a message. `--webb3-tls` does
so over TLS, and `--webb3-untrusted` checks that nothing reaches an untrusted server. Set `OSCAR_UNIX_MODULES` to
`unix/target/esp/modules` after `unix/build.sh`. The selftest's `sync_tests.rs`
checks the runtime's primitives and heap. `test-qemu.py --chat-network` boots the
native chat window against a fake server it finds by name, with no Linux socket
service in the image. `linux/rwfs/native-files-test.py` checks file capabilities,
including escape attempts, across a reboot, and the disk from outside. `test-qemu.py
--apps` saves a file from native Notepad and reads it from outside.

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
| 7 | Console: stdio convention, native PTY or line discipline | A native REPL runs in `oscar-terminal` |
| 8 | C SDK, small libc, thread-local storage, float ABI decision | Native MicroPython runs |

CPython on Linux compatibility is a separate track and depends on none of these.

## Constraints

Pictures stay supported: decoded images stay within the program's memory account and
fail by showing the picture's name. `webb3/tests/image_memory.rs` holds the limits.

webb3 uses TLS when it has a `ca` grant, and sends its device key in cleartext
without one. TLS trusts only the granted roots and fails with no clock.

A network or file grant serves one client, so a program's second start has neither
until the services can make new connections to a capability. webb3's key comes from a
boot module; it can move to a file now that files exist.

Follow the [development guidelines](../AGENTS.md): remove candidates and switches
that don't show a benefit, and measure performance claims end to end.
