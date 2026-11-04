# Native application stack plan

This plan moves Oscar's applications from the Linux compatibility layer to the
native environment. It applies the implementation order in
[Oscar application API design](API-DESIGN.md) with real applications as acceptance
tests. Native applications are `no_std + alloc`; a Rust `std` port stays out of
scope until these foundations exist.

## Starting point

webb3 is the first full target. It uses the native window stack already. Its Linux
use is threads, `mpsc`, one file read, TCP, hostname lookup, a growable heap, and
three parsers that need `std` (`png`, `jpeg-decoder`, `pulldown-cmark`).

## Tests

`desktop/ui-native/test-qemu.py --webb3` boots webb3 against a fake server. It lists
tasks, opens one, loads its picture and sends a message. Set `OSCAR_UNIX_MODULES` to
`unix/target/esp/modules` after `unix/build.sh`. The selftest's `sync_tests.rs`
checks the runtime's primitives and heap. `test-qemu.py --chat-network` boots the
native chat window against a fake server it finds by name, with no Linux socket
service in the image.

## Phases

| # | Work | Done when |
|---|---|---|
| 0 (done) | Build webb3 in a script. Boot test against a fake server. | The Linux build passes the test |
| 1 (done) | Runtime: parking, `Mutex`, `Condvar`, channels, CPU placement, stack size, sleep, growable heap, fallible large allocations | Selftest stress checks pass; oversized input fails cleanly |
| 2 (done) | Network: blocking stream with deadlines and buffering, hostname lookup through `Resolver` | `oscar-chat-gui` runs natively |
| 3 | Launch: per-app grants instead of one network grant for the first native program, network and secret handles, a Linux or native choice for every entry | Native webb3 connects with only its grants |
| 4 | `no_std` PNG, JPEG and Markdown; lower memory limits | Native webb3 matches the Linux build, including pictures |
| 5 | TLS for native network clients | webb3 reaches a TLS server and rejects a bad certificate |
| 6 | Files: shared fsd framing, Rust file and directory client | `oscar-notepad` runs natively, including saving |
| 7 | Console: stdio convention, native PTY or line discipline | A native REPL runs in `oscar-terminal` |
| 8 | C SDK, small libc, thread-local storage, float ABI decision | Native MicroPython runs |

CPython on Linux compatibility is a separate track and depends on none of these.

## Constraints

Pictures stay supported throughout: a native webb3 without them doesn't complete
phase 4. Decoded images must stay within the program's memory account and fail by
showing the picture's name. `webb3/tests/image_memory.rs` fails today: `jpeg-decoder`
peaks at 107 MiB on a 4000x4000 JPEG that it accepts. Phase 4's decoder must pass it.

The device key travels in cleartext until phase 5. Native webb3 must not make TLS
harder to add, so its HTTP client reads and writes through a stream interface.

Follow the [development guidelines](../AGENTS.md): remove candidates and switches
that don't show a benefit, and measure performance claims end to end.
