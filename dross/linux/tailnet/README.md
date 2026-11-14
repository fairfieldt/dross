# Stock tailscaled on a private tailnet

`run.sh [direct|derp] [dross|linux]` tests the tailscaled that `desktop/tools/ship.py` stages: login, the map, DERP, WireGuard,
SOCKS5 to a peer, inbound SSH to Dropbear, a restart, a reboot with only what's on the disk, and a native program fetching over TLS
through the proxy. Run it after changing the Tailscale version it pins, with `ship.py`.

Everything runs in two KVM guests joined only by a QEMU socket link on this machine's loopback, with no other network. The peer
guest runs Tailscale's `testcontrol`, a relay and STUN. tailscale and tailscaled never run on the host. Keys and certificates
are made in `target/tailnet/` for this link alone.

Before it: `./build-linux.sh` and `unix/build.sh`. It replaces the staged Unix root with one holding its test keys.

`run.sh direct dross tun` runs the client's tailscaled with a TUN device instead (`--tun=tailscale0`: unixd's `/dev/net/tun`
and rtnetlink over netd's run-time links, netstack3/netd/LINKS.md), with `--netfilter-mode=off` and no SOCKS5 proxy. The
client reaches the peer by its MagicDNS name directly: TCP, ping, curl and iperf3 (from linux/nettools, built if missing).
A native program fetches by name through netd's resolver, which unixd points at 100.100.100.100 when tailscaled rewrites
`/etc/resolv.conf`. The control server turns MagicDNS on for this, and the client's root gets a resolv.conf to take over.
Throughout the transfers the client also looks the peer up once a second, at 100.100.100.100 (`sbx dnsloop`, 2 s limit)
and through the C library (BusyBox ping), and any miss fails the run.

## TUN results

Branch net/tun-unixd (with net/tun-netd), KVM on `voyage`, guests as below; logs in `results/net-tun-unixd/`. With both
fixes below, all 17 checks passed in 12 consecutive runs (`final-1` to `final-12`). Medians and ranges of those 12; the
earlier column is the 5 passing runs before the fixes, the proxy column one proxy run before them:

| | TUN, fixed (12) | TUN, before (5) | proxy (1) |
|---|---|---|---|
| ping RTT, avg, ms (min about 3.2) | 4.0 (3.6-47.1) | 6.6 (3.8-19.0) | |
| iperf3 send, Mbit/s | 57.8 (53.5-59.1) | 55.6 (54.1-58.2) | |
| iperf3 receive, Mbit/s | 72.3 (68.7-78.5) | 72.2 (65.7-76.0) | |
| TCP send, Mbit/s | 50.7 (44.4-54.9) | 49.4 (44.1-52.8) | 54.2 |
| TCP receive, Mbit/s | 60.7 (51.8-72.9) | 70.2 (67.2-74.8) | 39.3 |
| SSH upload, Mbit/s | 7.7 (6.7-33.8) | 28.3 (11.4-29.0) | 5.8 |
| SSH download, Mbit/s | 45.1 (12.4-55.2) | 43.8 (32.9-53.4) | 54.8 |
| curl of 1 MiB over HTTPS, ms | 223 (203-557) | 232 (216-382) | |

SSH upload (into Dross) was about 7 Mbit/s in 8 of the 12 because the peer's SSH test ran alongside the client's own
bulk transfers, not because of either fix: 5 runs with the unixd fix reverted gave 7.2 to 36.6 the same way. The client
now waits for the SSH test before its own transfers; alone, SSH upload is 24.6 to 30.8 Mbit/s with the unixd fix
reverted and 22.4 to 30.2 with it, 4 alternating runs each (`results/net-tun-unixd/ssh-upload-ab/`).

Before the fixes, 2 of 7 runs (run 4 and the third repeat) stopped about 10 s into a bulk transfer and stayed down until
tailscaled restarted. Instrumented runs (`results/net-tun-unixd/diag/`) found two causes, both fixed since:

- unixd recorded a channel's readiness bits from a kernel query made outside its lock, so an older answer could land
  after a newer one and leave the bits saying readable over an empty TUN channel. The next packet was then no change,
  and Go's edge-triggered epoll never woke tailscaled's TUN reader, though the packet sat in the channel.
- netd made datagram sends wait while the sum of all links' output queues was full, TUN links included. A bulk transfer
  filled tailscale0's queue, tailscaled's WireGuard sends out of eth0 then got EAGAIN for good, and its TUN reader
  blocked behind them, so nothing drained tailscale0. `netstack3/engine` tun-test now checks this.

A third, later: MagicDNS lookups missed for 2 to 5 s right after the bulk receive. A query sat in the TUN channel unread
while the CPU of unixd's readiness monitor was held in the kernel writing console lines: a program's `LOG` wrote the
whole backlog (the client's goroutine dump) at UART speed, and other CPUs' `LOG` calls spun with interrupts off behind a
kernel line doing the same ("rescheduled 1952.9 ms after its timer", last system call `LOG`). The kernel now writes about
1 ms of a stale backlog per `LOG` and skips the console while another CPU holds it (`results/net-tun-unixd/dns-miss/`).

## Results

Stock tailscaled 1.104.5, tree `b15438ac`, under KVM on `voyage`: `-cpu IvyBridge,+x2apic`, 12 CPUs and 4 GiB for the guest under test, 8 and 3 GiB for
the peer, e1000 on both. All 13 checks passed on dross, direct and relayed. Medians, with ranges, of the runs in `results/tailscale-sandbox/`, where
load on the 32-CPU host ran from about 19 to 105:

| | dross, direct (6) | dross, relayed (2) | Linux, direct (2) | Linux, relayed (1) |
|---|---|---|---|---|
| SOCKS5 send, Mbit/s | 20.6 (17.6-46.9) | 24.6 (21.7-27.5) | 265, 441 | 16.6 |
| SOCKS5 receive, Mbit/s | 7.2 (4.9-21.2) | 17.4 (8.0-26.9) | 356, 804 | 8.0 |
| SOCKS5 echo of 64 bytes, p50, ms | 20.1 (6.8-49.8) | 19.0 (10.5-27.5) | 44, 47 | 44 |
| SOCKS5 echo, p90, ms | 55.6 (48.9-59.9) | 88.4 (87.4-89.4) | 48, 52 | 48 |
| SSH upload, Mbit/s | 3.6 (2.5-4.8) | 5.6 (5.3-5.9) | 7.5, 7.7 | 6.6 |
| SSH download, Mbit/s | 29.9 (13.2-45.9) | 13.0 (6.8-19.1) | 209, 444 | 6.1 |
| 1 MiB by native TLS through the proxy, ms | 660 (345-1577) | 604 (516-692) | | |

Direct throughput on dross falls into two groups, about 20 and about 45 Mbit/s send, and what decides which isn't known. One direct run of 9 had a 64-byte
echo take over 10 s, and its proxy connection was dropped; 24,000 more round trips didn't repeat it, and the cause isn't known.

A real control server hasn't been tested, nor a real machine. `control` here is testcontrol, which is told to stop asking for a key once both nodes are in.
