# Native Ethernet stack acceptance

This supervisor runs three separate native processes:

1. `rv-net` owns GEM MMIO and a dedicated GEM physical DMA grant.
2. `unix-netd` receives only an OETH endpoint, its readiness channel and a connect-only Network factory.
3. `rv-net-client` receives only the Network capability and the external peer address/port.

The client sends 65,573 binary TCP bytes (including NUL and 0xff), half-closes,
and verifies the exact echoed bytes and EOF. Closing its capabilities makes
netd exit and close OETH. The supervisor waits for the driver to halt/reclaim
DMA and verifies the shared account returns to zero charged bytes. The driver
also has a 90 s test deadline, independent of the client. This is a bounded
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

The kernel's two-message standalone bootstrap supplies the System authority
and the GEM grants documented in rv-net/README.md. Also supply explicit
network values `peer-ipv4` and `peer-port`, with optional `gateway` override.
Without `ip`, userspace obtains a DHCP lease, checks transaction/client identity,
IPv4/UDP checksums and options, and probes the leased address for ARP conflicts
before starting netd. The bounded test requires at least 90 seconds of lease
time. Explicit `ip` and `prefix` select static configuration instead.

For standalone images, `DROSS_RV_NET_CONFIG` names a text file containing only
value lines from `ip`, `prefix`, `gateway`, `peer-ipv4`, `peer-port` and `run-ms`.
The build rejects handles, unknown keys, duplicates and invalid values; static
`ip` and `prefix` must be paired. Runtime bootstrap values take precedence over
the embedded file. `run-ms` bounds the driver session to 1000..90000 ms. No local
address or gateway is invented, and the kernel has no network configuration policy.
The external TCP server must echo received bytes exactly and close its sending
side after the client's EOF. Bind that server explicitly to its tailnet address
when available, and use its NAME.tdf.sh hostname in shared run instructions.
Configure an explicit route to the server's bound address.

Use the updated `rv64/run-unmatched.py` for physical RAM boots. It privately
dumps the stock DTB, supplies fresh host CSPRNG entropy in `/chosen/rng-seed`,
verifies the private RAM upload, and removes temporary files. The kernel consumes
and volatile-wipes the property before publishing userspace handles. Missing
entropy makes native RANDOM return ShouldWait; there is no clock/fixed-seed
fallback. Seed bytes are never part of the reusable Image or its result archive.
Host temporary-file/buffer erasure is best effort, without a guarantee about
Python or filesystem copies.

Physical acceptance passed on 2026-11-05 using `voyage.tdf.sh:34567`. The server
was bound to its tailnet address, with this explicit acceptance configuration:

```
peer-ipv4 100.85.35.56
peer-port 34567
gateway 192.168.0.251
run-ms 60000
```

Userspace DHCP obtained `192.168.0.71/24` from `192.168.0.1` for 86400 seconds.
The PHY negotiated 1000 Mb/s full duplex. Netstack3 reached ready, the isolated
Network client verified all 65,573 binary bytes and EOF, and the host confirmed
the same byte count and payload digest. The driver completed TX114/RX93 with
zero software drops, reclaimed DMA, and exited. The supervisor verified zero
charged child-account bytes and a successful system halt.

| Evidence | Exact identity |
| --- | --- |
| Board transcript | `results/rv64/cedar-20261105/native-net-stack-3.log` |
| Host echo transcript | `results/rv64/cedar-20261105/native-net-voyage-echo-1.log` |
| RAM Image SHA256 | `1ef58b9364868e602284283bfdde887ee15cccb67d6b77ef657d64c79a601c71` |
| Echoed payload SHA256 | `3366c837541c7faa055dd88267dc3e8ee79ecfc17d1303b7e133745b4c2bbc28` |
| Network/entropy source | `fa40f9adda67601efd02a6782733675c985d2358` (integrated as `8989369` in the tested native branch) |

The earlier Mac route resolved ARP but did not reach the tailnet-bound listener.
That Mac had `net.inet.ip.check_interface=1`, with the destination tailnet address
on `utun4` and the test packets arriving on `en0`. A LAN gateway does not bypass
a strong-host interface check. The Linux-host route above succeeded without
GEM changes or changes to host network policy. Use a host/route that accepts
traffic for the bound address on the actual ingress interface.

This is bounded IPv4/TCP acceptance, not a throughput benchmark or physical IPv6
acceptance. The bootstrap has no DHCP renewal/rebinding or option-overloading
support; a persistent address manager remains separate from the Ethernet driver.
