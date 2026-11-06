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
and the GEM grants documented in rv-net/README.md. Also supply explicit static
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
The external TCP server must echo
received bytes exactly and close its sending side after the client's EOF.
When a host tailnet address exists, bind that server explicitly to it and use
its NAME.tdf.sh hostname in shared run instructions. Configure an explicit route to the server's bound address.

Physical acceptance is pending. A successful cross-build is not packet evidence.
