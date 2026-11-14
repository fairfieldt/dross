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

## TUN results

Branch net/tun-unixd (with net/tun-netd), KVM on `voyage`, guests as below; logs in `results/net-tun-unixd/`. All 17 checks
passed in 5 of 7 runs. Medians and ranges of those 5 (runs 5 to 7 and the two passing repeats), and one proxy run of the
same tree:

| | TUN (5) | proxy (1) |
|---|---|---|
| ping RTT, avg, ms (min about 3.2) | 6.6 (3.8-19.0) | |
| iperf3 send, Mbit/s | 55.6 (54.1-58.2) | |
| iperf3 receive, Mbit/s | 72.2 (65.7-76.0) | |
| TCP send, Mbit/s | 49.4 (44.1-52.8) | 54.2 |
| TCP receive, Mbit/s | 70.2 (67.2-74.8) | 39.3 |
| echo of 64 bytes, p50, ms | 4.1 (4.0-5.4) | 5.7 |
| SSH upload, Mbit/s | 28.3 (11.4-29.0) | 5.8 |
| SSH download, Mbit/s | 43.8 (32.9-53.4) | 54.8 |
| curl of 1 MiB over HTTPS, ms | 232 (216-382) | |

In the other 2 (run 4 and the third repeat) the path stopped about 10 s into a bulk transfer and stayed down until
tailscaled restarted. Instrumented runs (`results/net-tun-unixd/diag/`) found two causes, both fixed since:

- unixd recorded a channel's readiness bits from a kernel query made outside its lock, so an older answer could land
  after a newer one and leave the bits saying readable over an empty TUN channel. The next packet was then no change,
  and Go's edge-triggered epoll never woke tailscaled's TUN reader, though the packet sat in the channel.
- netd made datagram sends wait while the sum of all links' output queues was full, TUN links included. A bulk transfer
  filled tailscale0's queue, tailscaled's WireGuard sends out of eth0 then got EAGAIN for good, and its TUN reader
  blocked behind them, so nothing drained tailscale0. `netstack3/engine` tun-test now checks this.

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
