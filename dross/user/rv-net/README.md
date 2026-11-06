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
| `@resource/dma-physical` | Explicit trusted physical DMA authority |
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

Validation to date: host tests and RV64 cross-build only. Controller/PHY identity,
negotiation, actual packets and halt/reclaim on physical Unmatched are not yet
claimed. Coherence attestation must not be supplied without platform proof.
