# Draft native service protocols

Native Oscar protocols carry bytes and capabilities over dross channels. Rust and
C use the same framing and numeric registry. These protocols are drafts; existing
filesystem, graphics and audio bringup protocols remain separate.

`schema.def` assigns protocol IDs, versions, ordinals, application statuses and
limits. `generate.py` produces Rust and C constants. The codecs encode fields
explicitly; no Rust or C structure layout is copied onto the wire. This is a small
registry and codec implementation, not a general interface-definition compiler.

## Framing and ownership

Every message begins with the 32-byte little-endian header in
[Oscar application API design](../API-DESIGN.md#common-service-framing). The body
length and attachment count must match exactly. Request and reply IDs are nonzero;
unsolicited events use zero. Flags and reserved fields are zero in this revision.
Strings are bounded UTF-8; names reject empty strings, NUL and control characters.
Schema limits apply before allocation or attachment access.

The transport owns attached handles until successful receive. Rust's
`owned::Message` then owns them, including during decode failures. Attachments are
referred to by position. A decoder validates the complete message before taking
any attachments. Unknown positions, repeated attachment references, extra handles
and malformed lengths are rejected, closing all unused received handles.

Application statuses beginning `STATUS_` are separate from native syscall errors.
For example, directory `STATUS_DENIED` is not the native error with the same
numeric value. Interpret each in its own result domain.

The TCP, UDP, resolver and Files clients share the runtime's serial RPC
transport. Each request carries its original absolute monotonic deadline, and
the transport checks protocol, version, ordinal and request ID before passing
a reply to the service client. A well-formed service error keeps the connection
usable. A lost or invalid reply retires the connection. The request may have
taken effect, so the transport does not replay it. Files reports envelope
failures as `FileError::Service(RpcError)` and decodes filesystem statuses
separately. TCP, UDP and the resolver keep their existing status mappings.

## Native diagnostic records

`LOG_READ_RECORD` (165) takes a System capability with READ rights, a pointer to
an opaque `u64` cursor, an output buffer and its capacity. Read one record at a
time. Start at cursor zero and reuse a returned cursor only within the same boot.
If the reader fell behind the retained window, it resumes at the next whole
record. The sequence identifies gaps from overwritten records. Loss on writer
contention is reported by a separate diagnostic line when a writer next enters
the ring. `ShouldWait` means there is no record to read, and `OutOfRange` means
the buffer is too small. In both cases the cursor stays unchanged.

| Offset | Field | Encoding |
|---:|---|---|
| 0 | Version | Little-endian `u16`, currently 1 |
| 2 | Priority | `u8`, 0–7. Current producers use 6 |
| 3 | Reserved | Zero |
| 4 | Text byte count | Little-endian `u32` |
| 8 | Boot-local sequence | Little-endian `u64`, starting at zero |
| 16 | Monotonic timestamp in microseconds | Little-endian `u64` |
| 24 | Text | The declared bytes of one line, without a final newline |

The ring retains records within the original 1 MiB window. Kernel and
userspace readers can switch presentations using the same cursor. Unixd
presents the unchanged `6,SEQUENCE,USEC,-;TEXT\n` record on `/dev/kmsg`.
`LOG_READ` (90) still returns that presentation for existing binaries.
Updated Unixd and the phone USB console fall back to it on older kernels.

Run the byte-for-byte reference and cursor comparison with
`python3 protocol/tests/check_logs.py` from `dross/`. For an x86_64 QEMU smoke
test with native fsd, adverse RPC peers, and live diagnostic parity:

```sh
cargo build --locked --release --target x86_64-unknown-uefi -p dross-boot
cargo build --locked --release --target x86_64-unknown-none \
    -p dross -p init -p pcid -p nvmed -p fsd -p selftest --features nvmed/native \
    --bin dross --bin init --bin pcid --bin nvmed --bin fsd --bin selftest
python3 protocol/tests/check_native_vm.py --work ../results/native-protocol-vm
```

## Bootstrap v2

Bootstrap uses protocol BOOTSTRAP, major 2, event START and request ID zero. Its
body starts with an entry count (`u16`) and reserved zero (`u16`). Each entry has:

| Field | Encoding |
|---|---|
| Kind | `u8`: 1 for capability, 2 for value |
| Reserved | `u8`, zero |
| Name length | `u16`, UTF-8 byte count |
| Data length | `u32` |
| Name | Exactly the named number of bytes |
| Data | Exactly the declared number of bytes |

Capability data is protocol ID (`u32`), attachment position (`u16`) and reserved
zero (`u16`). Value data is a bounded byte string. Names are unique across both
kinds, and every attachment must be named exactly once. A declared protocol is a
service annotation; it does not replace kernel object-type validation.

Rust `BootstrapV2::take(name)` removes ownership of a capability. A second take
returns None. Dropping the bootstrap closes unused capabilities. `Builder`
preserves a rejected handle in `AddHandleError` and preserves its owned state in
`BuildError` if message construction fails. Legacy text bootstrap is unchanged.

## Directory and provider protocols

A directory connection carries a restricted view of names, protocol IDs and
endpoint rights. Registration uses a separately seeded administrator connection.
All successful connections create fresh service endpoints; the broker releases
its copies after handoff and does not forward service traffic.

| Directory operation | Request body | Successful result after status |
|---|---|---|
| DESCRIBE | Empty | Operation count (`u16`), reserved zero (`u16`), then `u32` ordinals |
| LIST | Empty | Rules for this view |
| CONNECT | Named service and requested rights | Protocol (`u32`), provider instance (`u64`), one endpoint attachment |
| DELEGATE | Requested subset of rules | One new restricted directory attachment |
| REGISTER | Named service and rights ceiling, one provider-control attachment | Empty |

A named-service body contains protocol ID (`u32`), rights (`u32`), name length
(`u16`), reserved zero (`u16`), then the name bytes. A rules body starts with count
(`u16`) and reserved zero (`u16`), followed by named-service records. A reply body
starts with application status (`i32`). Failure replies contain only that status
and no attachments.

Delegation cannot add names, change protocols or add endpoint rights. Registration
cannot be obtained through ordinary lookup or delegation. CONNECT must fit both
the view's rights and the provider's ceiling. Rights govern the returned channel;
the service still enforces its own operations and object authority.

Before returning a connection, the broker sends the provider an OFFER request
containing protocol (`u32`), client endpoint rights (`u32`), instance (`u64`) and
one fresh server endpoint. The provider acknowledges the same request ID with an
application status (`i32`) and no handles. Only a successful acknowledgment
releases the client endpoint to the requester. Replacement affects future
connections; already delivered endpoints continue to identify the old instance.
An OFFER rejection with `STATUS_LIMIT` reaches CONNECT unchanged, so callers can
observe admission exhaustion without replacing a healthy provider. Other
nonzero provider statuses retain the directory's `STATUS_UNAVAILABLE` result.

The Rust directory client has one outstanding call and one reader. IDs increase
for the lifetime of its fresh connection. `NotSent` means no request was queued;
`OutcomeUnknown` means the send succeeded but a reply was not obtained.
`InvalidReply` also retires the local endpoint. An explicit application `Status`
is a known reply. Callers reconnect explicitly and do not automatically replay
operations after an uncertain outcome.

The REGISTER convenience call consumes its provider capability on every outcome,
including failure before sending. Callers needing unsent-capability recovery use
the owned message transport directly. This differs from `try_send`, whose error
always returns the message and its attachments.

The prototype bounds local waits with absolute deadlines. CONNECT does not yet
transmit an operation deadline. The broker independently expires pending handoffs
after two seconds and retires an unresponsive provider control connection. Closing
a client ends its observation and releases its retained client endpoint; it does
not retract an OFFER already delivered to a provider.

## Native filesystem coordination

FILES ordinal 17, `CREATE_DIRECTORY_MODE`, takes permission bits as a u32
followed by a relative path. The service creates the directory with those bits
in one operation; bits outside `0777` are rejected. The caller applies its
creation mask. Existing directories return `EXISTS` without changing their mode.

FILES ordinal 18, `SPACE`, takes an existing relative path and returns total and
free volume bytes as two u64 values. It validates the path beneath the pinned
Directory root, including on read-only grants. The result reflects current
filesystem block counts; free space is shared by writers, not reserved for the
caller. It does not grant access to other paths or volumes.

FILES and FILE major version 1 retain the existing operations. Additive FILES
ordinal 9 is `REMOVE_TREE`; FILE ordinals 7–10 are `SET_LOCKS`, `HAS_CONFLICT`,
`SHARED_REGION` and `RELEASE_SHARED`. Requests use the existing absolute monotonic
deadline prefix. Filesystem result codes remain a separate positive code domain:
`BUSY=11` and `TIMED_OUT=12` extend that domain.

`SET_LOCKS`/`HAS_CONFLICT` carry domain (`u32`: file 0, shared index 1), range count
(`u32`, at most 32), then records of offset (`u64`), nonzero checked length
(`u64`), mode (`u32`: shared 1, exclusive 2) and reserved zero (`u32`). Ranges in
one set may not overlap. SET replaces the requesting open owner's entire domain
set atomically; failure leaves its prior locks intact. Empty SET unlocks. Query
returns a `u32` boolean for foreign overlap and conveys no acquisition authority.
Index locks require a prior generation attachment, even if no page existed.

`SHARED_REGION` carries region index, fixed region size, extend boolean and
reserved zero (four `u32`s). Success returns generation (`u64`), writable boolean
and reserved zero (two `u32`s), plus exactly one actual Memory attachment of the
requested size. The Memory capability enforces read-only versus read/write;
mapping it creates no Rust references to shared bytes. Missing page returns
filesystem `NOT_FOUND`; readonly first attach can return `DENIED` with an empty
coordination lease retained. Callers must call RELEASE_SHARED even after those
results. Only explicit `open_flags::SHARED_WRITE=32`, admitted by a writable
Directory, can allocate or write actual index pages. A readonly data file may
carry that separate index authority when explicitly requested.

RELEASE_SHARED has no payload, drops the owner's index locks/attachment and
leaves its file locks intact. Final peer close releases both. All pages remain
in the same generation while any owner is attached; last departure retires the
whole group, so stale mappings cannot alias a new zeroed generation. REMOVE_TREE
carries a relative path and returns no success payload; root deletion, traversal
through a link, expired deadlines and resource limits fail explicitly. Limits
and actual lifecycle semantics are documented in [fsd](../user/fsd/README.md).

FILES ordinal 10, `HARD_LINK`, uses the RENAME path-pair encoding and returns
an empty payload. Both names must resolve within the writable directory. The
source must be a regular file and the destination must be absent. Ordinals
11 and 12, `READ_LINK` and `LINK_INFO`, take a relative path. The final
component may be a symlink. READ_LINK returns its stored target bytes, up to
4096 bytes. LINK_INFO returns the ordinary INFO layout for the link itself.
Intermediate symlinks are rejected on all three operations.

FILES ordinal 13, `SYMLINK`, takes a u32 destination-name length, the
destination name, and the literal target bytes. The name must be absent under
the writable directory. Ordinals 14 and 15, `UNLINK_FILE` and `REMOVE_DIRECTORY`,
take a relative path. The service checks its type and removes the leaf in one
request. UNLINK_FILE accepts symlinks. REMOVE_DIRECTORY requires an empty
directory. Both reject intermediate symlinks and deletion of the delegated root.

FILES ordinal 16, `SET_TIMES`, takes a u32 mask, two u64 Unix nanosecond
timestamps, and a relative path. Bits 0 and 1 select access and modification
time. Bit 2 allows setting the final symlink inode's timestamps. The service
requires write access and rejects intermediate symlinks.

FILE ordinal 11, `APPEND`, takes up to 60 KiB of file data. The service selects
EOF and writes in one operation, returning the resulting offset followed by the
number of bytes written (two little-endian u64s). Ordinal 12, `SET_TIMES`,
takes a little-endian u32 field mask (access time bit 0, modification time bit
1) and both u64 timestamps in nanoseconds since the Unix epoch. Unselected
fields retain their values. Both operations require a writable file endpoint.

File stream operations use the FILE protocol. `OPEN_STREAM` (13) on a file
takes an access mask (READ=1, WRITE=2), an append boolean (both u32) and an
initial offset (u64), all little endian. Its reply carries a new stream endpoint
on the same pinned file and lock owner. `CLONE_STREAM` (14) takes a nonzero u32
subset of the stream's access and returns a separate endpoint sharing its cursor.
Stream endpoints accept only clone, read, write and seek. `READ_STREAM` (15)
takes a u32 byte count and returns bytes. `WRITE_STREAM` (16) takes bytes and
returns a u64 count. Each transfers at most MAX_TRANSFER bytes and advances
the shared cursor by completed I/O. Append chooses EOF in the write operation.
`SEEK_STREAM` (17) takes a u32 origin (0=start, 1=current, 2=end) and a
64-bit displacement (unsigned for start, signed otherwise), and returns the new
u64 offset. Each stream is a separate RPC reader. The final endpoint on the
open owner releases its inode and locks.

FILE ordinals 18 and 19, `LISTEN_LOCAL` and `CONNECT_LOCAL`, take no body
and require a writable file connection. Each returns one channel. The first
registers a listener on the pinned inode until that file connection closes.
A second listener receives EXISTS. CONNECT_LOCAL creates a duplex pair and
delivers the server end in an empty message on the listener. A full listener
queue returns BUSY. No payload bytes or endpoint addresses are stored on disk.

## Native networking

NETWORK, TCP_STREAM, TCP_LISTENER and NETWORK_OBSERVER use major version 1.
DATAGRAM_SOCKET, RESOLVER and RESOLVE_QUERY also use major version 1. The TCP
message layouts remain unchanged. UDP and resolver grants are explicit.
Every request carries an absolute monotonic deadline. Factory grants and stream
operation rights are separate from channel permissions. Read replies distinguish
data from EOF; write replies count bytes accepted into the local TCP buffer.

[Native networking interfaces](../NETWORKING.md) describes ownership, readiness,
partial I/O and failure behavior. The Rust codec and clients are in
`user/rt/src/protocol/network.rs`; the independent C codec is
`include/oscar_network.h`. Their fixed-width fields and transferred handles are
the language boundary. They do not require a Rust runtime in the caller.

`datagram.rs` and `include/oscar_datagram.h` preserve packet boundaries, original
length, truncation, sender, destination and interface metadata, including empty
packets. `resolver.rs` and `include/oscar_resolver.h` define asynchronous A/AAAA
jobs with cancellation, fixed expiry and the common observer format. DNS packets
themselves use standard network byte order in the separate `netstack3/dns-wire`
crate; they are not native service frames.

## Validation

From the repository root:

```sh
python3 dross/protocol/generate.py --check
python3 dross/protocol/tests/check.py
python3 dross/protocol/tests/check_network.py
python3 dross/protocol/tests/check_network_extensions.py
```

The host checks compare C and Rust bytes and decode results, including truncated
headers, unsupported fields, malformed UTF-8, duplicate names and bad attachment
indices. Native selftests launch `serviced` and a freestanding
[C client](../user/c-api-test/README.md), exercise provider handoff and delegation,
and check cleanup after timeout, provider replacement and client closure.

See [serviced](../user/serviced/README.md) for explicit launch provisioning and
[the Rust SDK](../user/rt/README.md) for transport ownership.
