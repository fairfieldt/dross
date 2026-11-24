# Native library integration

`build.py` authenticates the pinned upstream source, builds AK, and compiles
upstream LibGC, LibThreading, and the Core classes used by the browser. Native
backend sources are copied into the generated tree. `js_build.py` builds the C++
JS embedding, Unicode, TextCodec, URL, Regex, and FileSystem libraries against
the matching Rust headers and ICU manifest. `ipc/build.py` builds upstream
LibIPC over the native transport. `clients/build.py` builds the request, HTTP,
database, media, and image-decoder libraries. Each script's `--help` lists its
explicit inputs. Generated sources and archives belong under `target/`.

The filesystem adapter uses only the process's delegated Directory capability.
Relative paths start at that root; path traversal cannot escape it. Core file
IDs are process-local registry entries. They are **not native capability
numbers**. File export opens a distinct protocol endpoint sharing the original
file cursor and preserving its access ceiling. Native IPC File attachments,
AnonymousBuffer handles, request response channels, and cache body attachments
own raw capabilities. `map_from_native_handle_*`, `file_import`/`file_export`,
and `NativeChannelStream` make these boundaries explicit.

Native Directory.open checks paths and opens them within one filesystem-service
request, rejecting symbolic links. This implements the required no-follow
guarantee. Explicit path canonicalization resolves links within the delegated
root. File mappings are private snapshots; immutable resource mappings may use
the same snapshot mechanism when upstream requests a shared read-only mapping.
Writable shared file mappings, volume capacity, ownership changes, and
metadata-only POSIX descriptors return explicit unsupported errors. Shared
memory uses native Memory capabilities and retains actual shared semantics.

The event loop uses native queues, subscriptions, monotonic deadlines, and
cross-thread wakeups. Native channel streams preserve partial-message tails in
the kernel, so paused reads retain accurate readiness. Cache transfers use
bounded positional reads and channel backpressure without changing the file
cursor. C++ thread-local destructors use native pthread TLS and run before their
emulated TLS storage is freed, including destructors registered during teardown.

Image decoding retains the full upstream Rust JXL/BMP/ICO implementation.
`clients/image_decoder.py` makes the abort-only target's panic behavior explicit:
decoding must run in the supervised ImageDecoder service. Ordinary malformed
input returns decoder errors; an unexpected panic kills that worker, and its
client must report the closed connection and the supervisor must restart it.
The standalone image probe tests exact JXL pixels, single-use state, truncated
inputs, and malformed BMP; it does not by itself prove service restart behavior.

The GC, IPC, and image probes are Rust executables linked through the native SDK,
with Cargo locks retaining the pinned upstream registry versions. Primary
build and VM evidence is under `results/ladybird/full-native/`. VM images and
generated executables are disposable; preserve logs before retiring them.
