# Native socket2 adapter

The verified socket2 0.6.5 source receives this directory at `src/sys/dross/`.
The patch selects native `socket`, `sockaddr`, `sockref` and `sys` modules while
preserving the shared Domain/Type/Protocol/TcpKeepalive API and every existing
host backend. Native IP addresses are typed std addresses. There is no Unix
descriptor trait, numeric socket registry, raw sockaddr layout or ambient network
authority; connection/binding requires the delegated std TCP/UDP factory.

A new Socket holds an unconnected configuration. TCP connect creates an actual
owned std connecting stream through native admission. Nonblocking progress uses
native capability readiness, non-destructive socket_error, peer_addr, and the
atomic take_error operation. Conversions to std TCP stream/listener or UDP socket
are fallible and require the corresponding real object. No unconnected std
stream is fabricated. Shared native descriptions outlive aliases; socket2 drops
its metadata lock before data I/O, permitting simultaneous reads and writes.

SockRef contains a typed borrow bounded by its Rust lifetime. Borrowing never
closes or transfers the original std capability, and try_clone creates an owned
std description before the borrow may end. Blocking-mode getters read the real
shared std description, including mode changes made through another alias.

UDP bind and implicit ephemeral bind call the real native service and expose its
actual port, conflict errors and source addresses. TCP bind and listen return
Unsupported because the current service has connect/listen factories but no
split bind reservation or subsequent local-source connect. Saving a requested
address does not implement bind. An imported real std listener supports accept.

Native keepalive enable, whole-second idle/interval and retry count, Nagle,
SDK read/write timeouts, ordinary TCP/UDP I/O and native readiness are supported.
Supported options can be staged before TCP admission and are applied to the
actual stream before application I/O. Durations must be whole seconds in
1..=32767; retries are 1..=127. Reuse, buffer, linger, IP-header and interface
controls return explicit Unsupported errors, as does raw-socket creation.
TCP listeners, TCP streams and UDP sockets support atomic take_error through the native service.
Multicast, ancillary Unix descriptor and raw sockaddr storage APIs are absent
on Dross.

Pinned callers were audited in Tokio 1.54.1 and Hyper-util 0.1.21. Servo has no
direct socket2 call in its components; its HTTP path uses Hyper-util. In
`hyper-util/src/client/legacy/connect/http.rs:849-964`, Hyper creates a socket,
sets nonblocking/optional keepalive, optionally binds a requested local source,
then passes the unconnected socket into Tokio. Its upstream defaults at
`:229-235` leave local-source binding, address reuse and buffer sizes unset.
Those defaults are preserved; explicit unsupported requests fail honestly.

The companion Hyper patch selects native `TcpSocket::from_socket2` instead of
the host-only unconnected-std-stream conversion at `:944`. It enables native
keepalive interval/retry configuration through the real existing option IDs.
The native Tokio connect path is owned by the shared networking integration and
uses socket2's fallible `into_tcp_stream` after actual native admission.

`../../socket2-probe` exercises real native TCP/UDP factories and capability
readiness, including bind failures, port conflicts, pending/refused connections,
atomic error consumption, typed borrows, shared mode changes, keepalive, peek,
duplex clones and UDP implicit bind. Build and VM evidence belongs in fresh
`results/servo/native-socket2-*` directories.
