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
| `@resource/gem-irq`, `gem-irq` | The GEM's wired interrupt |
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
changes and closes cleanly when the service endpoint closes. Rings hold 256 RX and
64 TX frames, with 64-entry bounded software queues. Clients never receive MMIO,
interrupt or DMA handles. It doesn't sleep while frames are moving, and otherwise
waits for its interrupt or channel, or for 1 ms with work queued. It can serve the existing netd `@ethernet`
interface without changing the wire protocol. Diagnostic ARP/ICMP operates only
when no OETH endpoint is supplied and an explicit local address is provided.

Physical Unmatched acceptance is recorded with its measurements in
[stack acceptance](../rv-net-stack/README.md). The controller reports module
`10070109`, design `02108511`, PHY `00070772`, firmware station address
`70:b3:d5:92:f4:ae` and a negotiated 1000 Mb/s full-duplex link, with a live GEM clock
of 125125000 Hz. At stop the driver prints frames lost for want of a descriptor and to
overrun. Coherence attestation still requires the platform proof documented in
PROVENANCE.md.
