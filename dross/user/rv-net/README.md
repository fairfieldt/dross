# rv-net

Native FU740 GEM Ethernet driver and OETH capability endpoint. Build:

```
cargo test --manifest-path dross/Cargo.toml -p rv-net --lib
cargo build --manifest-path dross/Cargo.toml --release --target riscv64gc-unknown-none-elf -p rv-net --features native --bin rv-net
```

Required bootstrap grants and values:

| Name | Meaning |
| --- | --- |
| `@resource/gem` | MMIO resource for GEM |
| `gem 0x10090000 0x2000` | GEM physical register span |
| `@resource/gem-mgmt` | GEMGXL management resource |
| `gem-mgmt 0x100a0000 0x1000` | Management physical register span |
| `gem-pclk-hz` | Validated live GEMGXL PLL output rate, decimal or hexadecimal |
| `mac` | Optional firmware MAC fallback, six colon-separated bytes |
| `@resource/gem-dma` | Explicit trusted physical DMA authority |
| `gem-dma-coherent 1` | Separate platform proof that GEM DMA is coherent |
| `@ethernet` | Optional OETH v1 service channel |
| `run-ms` | Optional bounded session duration; defaults to 10 s without channel |
| `ipv4` | Optional static IPv4 for ARP/ICMP diagnostics without service channel |
| `peer-ipv4` | Optional initial ARP query target, paired with `ipv4` |

The platform owns clocks, reset, and the source of the MAC fallback. The driver
first reads the four firmware station-address registers and rejects zero or
multicast MACs. It does not invent a globally administered station address.
MDIO is Clause 22 at PHY address 0. Existing PHY configuration is retained;
negotiated speed/duplex is resolved from standard PHY registers and applied to
the MAC and the FU740 TX clock mux. MDIO, transmit and halt waits are bounded.

The OETH driver sends Info first, forwards complete Ethernet frames, reports link
changes and closes cleanly when the service endpoint closes. It processes at most
32 channel frames per loop with 32-entry bounded software queues. Clients never
receive MMIO, interrupt or DMA handles. It polls with a 1 ms sleep while active;
no interrupt resource is required. It can serve the existing netd `@ethernet`
interface without changing the wire protocol. Diagnostic ARP/ICMP operates only
when no OETH endpoint is supplied and an explicit local address is provided.

Physical Unmatched acceptance passed on 2026-11-05. The controller reported
module `10070109`, design `02108511`, PHY `00070772`, firmware station address
`70:b3:d5:92:f4:ae`, and a negotiated 1000 Mb/s full-duplex link. The live GEM
clock was 125125000 Hz. Through OETH and the existing native Netstack3 service,
an isolated client verified 65,573 echoed binary TCP bytes and EOF. The driver
completed 114 TX and 93 RX frames with zero software drops, halted, reclaimed
its DMA allocation and exited; the supervisor verified zero charged account
bytes and a successful system halt. See [stack acceptance](../rv-net-stack/README.md)
for the exact image/log identifiers and route configuration.

Host validation includes 19 register/descriptor/packet/DHCP tests, 6 config
validation tests, 7 private-DTB handoff tests, 7 bootinfo tests and the existing
2 OETH codec tests. Native seeded and unseeded RANDOM smoke checks pass on
QEMU; native RV64 and x86 Unix kernel cross-builds pass. This is functional packet and
teardown evidence, without a throughput or physical IPv6 claim. The bounded
DHCP bootstrap does not implement lease renewal. Coherence attestation still
requires the platform proof documented in PROVENANCE.md.
