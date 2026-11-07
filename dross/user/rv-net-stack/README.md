# Native Ethernet stack acceptance

This supervisor runs three separate native processes:

1. `rv-net` owns GEM MMIO, its interrupt and a dedicated GEM physical DMA grant.
2. `unix-netd` receives only an OETH endpoint, its readiness channel and a connect-only Network factory. It keeps the address.
3. `rv-net-client` receives only the Network capability and what to test.

The client runs what its configuration names against `peer.py`: 65,573-byte
binary echoes, and timed transfers each way with every byte checked at the
receiver and the count checked by the other end. Closing its capabilities makes
netd exit and close OETH. The supervisor waits for the driver to halt/reclaim DMA
and verifies the shared account returns to zero charged bytes. Every 10 s it prints
each process's share of a hart and the account's charge. This is a bounded
acceptance supervisor; the ordinary rv-net service supports a persistent OETH
session.

Build the driver and client, then the pinned Netstack3 service:

```
cargo build --manifest-path dross/Cargo.toml --release --target riscv64gc-unknown-none-elf -p rv-net --features native --bin rv-net
cargo build --manifest-path dross/Cargo.toml --release --target riscv64gc-unknown-none-elf -p rv-net-stack --bin rv-net-client
python3 dross/netstack3/build-netd.py --arch riscv64
```

Set these absolute ELF paths when building the supervisor:

- `DROSS_RV_ETHERNET_DRIVER`: rv-net ELF built above.
- `DROSS_RV_NET_CLIENT`: rv-net-client ELF built above.
- `DROSS_RV_NETD`: dross/unix/target/riscv64/native/riscv64gc-unknown-none-elf/release/unix-netd.

Then build `-p rv-net-stack --features supervisor --bin rv-net-stack` for
`riscv64gc-unknown-none-elf` and embed that ELF as the kernel's DROSS_RV_INIT.

The kernel's two-message standalone bootstrap supplies the System authority and
the GEM grants documented in rv-net/README.md. Without `ip`, netd runs with `dhcp 1`
(see [netstack3](../../netstack3/dhcp/)); `ip` and `prefix` select a static address.

For standalone images, `DROSS_RV_NET_CONFIG` names a text file of value lines. The
build rejects handles, unknown keys, duplicates and invalid values:

| Key | Meaning |
| --- | --- |
| `peer-port` | The peer's port. Required |
| `peer-ipv4` | The peer's IPv4 address, echoed to unless there's a `transfer` |
| `peer-ipv6-link`, `peer-ipv6` | Echo over IPv6. The global one first waits for a global source address, and fails after 20 s without one |
| `transfer`, `transfer-s` | Comma-separated `up`, `down` and `both`, each for that many seconds, to `transfer-ipv6` or else `peer-ipv4` |
| `ip`, `prefix` | A static address, together |
| `gateway`, `gateway6` | Overrides the router |
| `dhcp-renew-s` | Renews this soon, at least 10 s, whatever the lease says. A client may renew whenever it likes |
| `run-ms` | Bounds the driver's session to 1000..900000 ms |

Start the peer first. It takes a `--bind` per address, and exits after
`--connections` finish or `--limit` seconds:

```
ssh -T voyage.tdf.sh python3 -u - --bind 100.85.35.56 --port 34567 --connections 4 --limit 300 \
  < user/rv-net-stack/peer.py
```

Bind IPv4 to the tailnet address and use its NAME.tdf.sh hostname in shared run
instructions, with a route to it. Testing IPv6 on the LAN means also binding that
machine's LAN addresses, `ADDRESS%INTERFACE` for link-local, for the length of the run.

Use the updated `rv64/run-unmatched.py` for physical RAM boots. It privately
dumps the stock DTB, supplies fresh host CSPRNG entropy in `/chosen/rng-seed`,
verifies the private RAM upload, and removes temporary files. The kernel consumes
and volatile-wipes the property before publishing userspace handles. Missing
entropy makes native RANDOM return ShouldWait; there is no clock/fixed-seed
fallback. Seed bytes are never part of the reusable Image or its result archive.
Host temporary-file/buffer erasure is best effort, without a guarantee about
Python or filesystem copies.

The first physical acceptance, on 2026-11-05, is in `results/rv64/cedar-20261105/`.
A Mac rejects LAN ingress to its tailnet address (`net.inet.ip.check_interface=1`),
so use a host that accepts traffic for the bound address on its ingress interface.
A LAN gateway doesn't get around that.

## Results on the board, 2026-11-06

Source `b2b0cbb4` on `fd4aca78`. Evidence is in `results/rv64-net-20261106/`, with
config, image and logs by run name; `RESULTS.md` there has the commands.

- DHCP: bound from the real router, renewed by unicast every 20 s while transfers ran
  with `dhcp-renew-s 20`, keeping the address. Rebinding, expiry, NAK and conflict have
  not met a real server: host tests and the KVM fixture cover them.
- IPv6: a SLAAC address from the real router's advertisement, and exact echoes to
  Voyage over link-local and over global, where Voyage saw that SLAAC address as the source.
- Throughput: Upper bound is 1 Gb/s on the wire, about 941 Mb/s of TCP payload each
  way, by calculation. Peer counts, TCP payload, 60 s:

| Change, one at a time | Up Mb/s | Down Mb/s | Both, up + down |
| --- | --- | --- | --- |
| Start: bridge, rings 16/8, 1 ms poll | 12.3 | 5.0 | driver stopped: TX timeout |
| Bridge gone, restart TSTART | 20.2 | not finished cleanly | driver stopped: TX timeout |
| Rings 256/64, interrupt | 146.7 | 123.5 | 57.3 + 83.5; 57.3 + 83.7 |
| The same, 1 ms poll | | | 65.8 + 49.0 |
| The same, RX ring 64 | | | 57.7 + 84.0 |
| TCP buffers 128 KiB, not 32 | 172.0; 172.6 | 138.7 | 86.1 + 68.9; 85.3 + 69.8 |
| On `fd4aca78`, by JTAG and by network boot | | | 103.9 + 62.9; 100.4 + 66.8 |

In the last three rows netd uses 74-100% of a hart, the driver 27-42% and the client
14-17%, so netd is what limits it: the driver's copies and barriers aren't. What in
netd takes the time wasn't measured. Peer capacity isn't the limit: the same script
with the same byte checks took 788 Mb/s up and 1,282 Mb/s down from the Mac, on
another path. The practical target with one netd hart is about what's measured,
140-170 Mb/s: more needs less work per frame in netd.

No frame was lost for want of a descriptor once the ring had 256. The account stayed at
58 MB for 60 s with no trend, and went to zero at the end; these runs are 60 s, not a soak.
What caused the bad first 30 s and the TX timeouts with the small rings isn't known:
they went away together with the larger rings. A run without the TSTART restart also
passed (79.5 + 73.4), so that restart has no measured effect. It stays as a guard against a race Linux
also handles, since a stranded frame ends in the fatal TX timeout.

A connection made before SLAAC finishes DAD gets the link-local source, as the only
address there is. That reaches the same link only, and it keeps that source.
