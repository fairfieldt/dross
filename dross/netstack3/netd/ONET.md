# Unix socket service, version 1

This is the private interface between the native `unixd` service and netd.
The supervisor registers one end of a native channel with `UNIX_NET_REGISTER`
using its System resource. Netd receives the other end as `@service`; it receives
no System or PCI capability. A new registration replaces only a closed service.

To create a socket, unixd sends eight bytes and transfers one new channel
endpoint: `ONET\x01\0\0\0` for TCP, `ONET\x02\0\0\0` for UDP, `ONET\x03\0\0\0` for
an IPv4 ICMP echo socket. That endpoint
identifies the socket. Requests have no client-selected socket ID and cannot name
another endpoint's socket.

netd answers the requests on a socket channel one at a time, in the order they came,
and never holds one back, so a client may write the next before the reply to the
last arrives and take the replies in turn; unixd has up to three outstanding on a
socket, across fork and dup. A request starts with a little-endian u32 opcode. A reply starts with a
little-endian i64: nonnegative result or negative Linux errno. Payloads follow
immediately. Addresses use the 16-byte Linux `sockaddr_in` layout: family 2 in
little endian, port in network order, four IPv4 bytes, eight reserved bytes.

| Opcode | Request payload | Successful reply |
| --- | --- | --- |
| 0, initialize | Empty | 0 |
| 1, bind | Address | 0 |
| 2, listen | u32 backlog | 0 |
| 3, connect or check progress | Remote address | 0, or EAGAIN while pending |
| 4, accept | Empty | Peer address and one transferred socket endpoint |
| 5, receive | u32 maximum bytes, u32 peek boolean | Count, followed by bytes |
| 6, send | Bytes | Count accepted into the TCP send buffer |
| 8, shutdown | u32 direction | 0; receive, send, or both according to direction |
| 9, local address | Empty | Address |
| 10, peer address | Empty | Address |
| 11, take socket error | Empty | Linux errno in the result field, then cleared |
| 12, UDP send to | Address, then the datagram | Count sent; binds to an available port first if unbound |
| 13, UDP receive from | u32 maximum bytes, u32 peek boolean | Count, sender's address, bytes; the rest of a longer datagram is lost |
| 14, interface | Empty | 0, then 20 bytes: MAC (6), link up (1), prefix (1), MTU (u32), IPv4 address (4), gateway (4, zero if none) |
| 15, set TCP option | u32 option, u32 value | 0 |
| 16, get TCP option | u32 option | The value |
| 17, ICMP echo receive from | u32 maximum bytes, u32 peek boolean | Count, sender's address, the local address the reply was sent to, bytes; the rest of a longer reply is lost |
| 18, TCP info | Empty | 0, then the 56-byte record below; EOPNOTSUPP on a UDP or ICMP socket |
| 19, UDP send many | u32 count, then each datagram as its address, u32 length and bytes | How many were sent; an error only if none was. Binds first as 12 does |
| 20, UDP receive many | u32 most datagrams, u32 maximum bytes each | Count, then each datagram as sender's address, u32 bytes copied, u32 whole length, bytes; as many whole ones as fit in one reply |

TCP options 15 and 16 name: 0 keepalive enabled, 1 keepalive idle seconds,
2 keepalive interval seconds, 3 keepalive probe count, 4 Nagle disabled, 5 IPv4
type of service.

TCP info (18) works in every state, including before connect and while
listening. Its record uses the units of Linux's `struct tcp_info`; a value the
connection doesn't have yet, such as an RTT before the first sample, is 0.

| Offset | Size | Field |
| --- | --- | --- |
| 0 | 1 | State, Linux numbering: 1 ESTABLISHED, 2 SYN_SENT, 3 SYN_RECV, 4 FIN_WAIT1, 5 FIN_WAIT2, 6 TIME_WAIT, 7 CLOSE, 8 CLOSE_WAIT, 9 LAST_ACK, 10 LISTEN, 11 CLOSING |
| 1 | 1 | Congestion state: 0 open, 1 disorder, 2 CWR, 3 recovery, 4 loss |
| 2 | 2 | Zero |
| 4 | 4 | Retransmission timeout, microseconds |
| 8 | 4 | Smoothed RTT, microseconds |
| 12 | 4 | RTT variation, microseconds |
| 16 | 4 | Send MSS, bytes |
| 20 | 4 | Receive MSS, bytes |
| 24 | 4 | Congestion window, segments |
| 28 | 4 | Slow start threshold, segments; 0x7fffffff until the first loss |
| 32 | 8 | Segments retransmitted |
| 40 | 8 | Segments sent |
| 48 | 8 | Segments received |

A UDP socket uses bind, local address and socket error as above. Connect is kept
in unixd, which sends to that peer and drops what others send.

An ICMP echo socket has an identifier where a UDP socket has a port. Bind (1)
takes an address whose port is the identifier, 0 for a free one; it binds once,
and a second bind is EINVAL. Send to (12) takes an address, whose port is ignored,
then an echo request: its ICMP header (type 8, code 0) and data. Anything else is
EINVAL. The first send binds an unbound socket to any address and a free
identifier. The service sends the request with the socket's identifier and a new
checksum, keeping the sequence number and data. ICMP echo receive from (17)
returns an echo reply with that identifier: its ICMP header and data, the
sender's address with port 0, and the local address with the identifier as its
port. Local address (9) is all zero until the socket is bound. A socket holds at
most 16 replies, 32 KiB in all, and drops the rest. Echo sockets count against the
same limit as other sockets. Only IPv4 is implemented; there is no ICMPv6 echo
socket for ping6 yet.

Unixd uses this for Linux ping sockets, `socket(AF_INET, SOCK_DGRAM,
IPPROTO_ICMP)`, which any user may open, as if `net.ipv4.ping_group_range`
included every group. Root's `socket(AF_INET, SOCK_RAW, IPPROTO_ICMP)`, as
BusyBox ping uses, is the same socket: unixd keeps a bind's address until the
first send, then binds with the identifier that request carries, and puts a
20-byte IPv4 header (TTL 64, valid checksum) before each reply it reads. Other
users get EPERM. Raw sockets carry only echo requests and replies.

Nothing asks for a socket's readiness. The service keeps it on the client's end of
the channel with `CHANNEL_SIGNAL_PEER`, as `event::SOCKET_READABLE`, `SOCKET_WRITABLE`,
`SOCKET_ERROR` and `SOCKET_HANGUP`, and updates them before answering a request that
changes them, so a reply of EAGAIN and the bits agree. A native stream or listener
with the OBSERVE right has them too.

All request integers are little endian unless stated otherwise. Replies are at
least eight bytes. Only accept transfers a handle. Receive and send chunks are at
most 60 KiB; TCP buffers are 128 KiB in each direction. The service limits live
socket channels to 1024 and listening backlogs to 128. It reserves bound ports
exclusively; it does not implement SO_REUSEADDR sharing. Unixd checks Unix
credentials before binding privileged ports. Bind accepts loopback, the configured
local address or INADDR_ANY; port zero allocates a free ephemeral port.

The service returns EAGAIN instead of blocking on network progress. Unixd
implements blocking calls, nonblocking flags and poll, select and epoll around
those results and the bits. An adapter RPC has a two-second bound. An incomplete transaction
makes that socket unusable; it never consumes a later response as a new reply.
Ordinary signals are deferred until the transaction is consumed. Process death
still cancels the wait.

Closing the last fd drops unixd's endpoint. Netd notices peer closure, releases
the channel and port reservation, and drains an established stream for up to five
seconds before removing it. Closing a factory prevents further requests through
that factory. The service exits when all factories and socket endpoints close,
or when its Ethernet endpoint fails. Restart requires fresh capabilities and
does not restore connections.

The Ethernet driver contract is independent:
[OETH v1](../../unix/ethernet/PROTOCOL.md).
