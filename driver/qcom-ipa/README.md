# qcom-ipa: the SDM845 IPA packet datapath from userspace

The IP Accelerator (IPA v3.5.1) is how IP packets cross between the OnePlus 6/6T's
application processor and its modem. This crate is the datapath half of that driver,
written to run as a userspace service: GSI rings, IPA immediate commands, endpoint
configuration, QMAP framing and a bounded raw-IP link. It is pure code with host
tests and no hardware, clock or address authority of its own.

The platform half — power, the clock and bus votes, PAS15 firmware load, the SMMU
domain and the register/DMA/interrupt grants — belongs to the kernel/platform owner
(sibling task #2252). The QMI handshake with the modem belongs to the modem service
(`driver/qcom-ipc/src/ipa.rs`, task #2250). The two meet through
[`handshake`](src/handshake.rs): this crate's owner sends `IPA1` and the
shared-memory base once its local setup is complete, and starts the data channels
only after the modem service answers `UP01`.

## What is here

| Path | What |
|---|---|
| `src/reg.rs` | IPA and GSI register tables for v3.5.1: offsets, strides, field masks |
| `src/gsi.rs` | GSI v1.3 ring elements (TREs, events), channel commands, the register values Linux programs, interrupt bits |
| `src/ipa.rs` | IPA v3.5.1 constants and the primitive hardware configuration, `FLAVOR_0` decoding |
| `src/mem.rs` | The v3.5.1 IPA-local memory layout, its canaries, and the fit check |
| `src/endpoint.rs` | The four AP endpoints and the register values for each |
| `src/cmd.rs` | Immediate command payloads (table init, header init, DMA shared memory, register write) |
| `src/qmap.rs` | QMAP v1 framing and aggregation walking, plus the structural IP checks |
| `src/link.rs` | The driver's OIPL v1 endpoint (`oscar-ip-link`'s codec), one mux, one bearer |
| `src/handshake.rs` | `IPA1` + base, bounded wait for `UP01` |
| `src/driver.rs` | The sequence: setup, data path, poll, stop, restart |
| `src/fake.rs` | Fake register windows for host tests (`--features fake`) |
| `tools/check-source.py` | Compares every register, table and constant with Linux v6.12 |
| `examples/dump.rs` | Prints this crate's tables as JSON for the checker |

## Scope, and what it deliberately does not do

- Four endpoints only, as Linux's v3.5.1 data defines them: AP command TX (channel 4,
  endpoint 5), AP LAN RX (5, 9), AP modem TX (3, 2) and AP modem RX (6, 10). No LAN,
  no Wi-Fi, no MHI, no tethering, no NAT, no filtering rules, no routing rules.
- QMAP v1 with no checksum extension: a frame is the 4-byte MAP header, the IP packet
  and zero pad, in both directions. Linux's v3.5.1 data enables uplink/downlink
  checksum offload on the modem endpoints; this driver does not, because the OIPL
  link above it carries complete packets with valid checksums
  (`dross/netstack3/IP-LINK.md`) and the cellular plan asks for the smallest shape
  (section 6.6). Everything else in the endpoint programming follows Linux.
- Tables are initialised and left empty of rules. The modem still owns its routing
  entries and writes them itself.
- IMEM and SMEM item 497 are not mapped. Linux maps them so the IPA can reach the
  modem's SMEM; nothing in this driver's setup or packet path reads them, and the
  first platform slice does not provide them.
- No runtime power management, no suspend, no modem-crash recovery, no uC control:
  the modem loads the IPA microcontroller, and this driver never commands it.
- 4096-byte RX aggregation buffers instead of Linux's 8192, so one DMA arena of a
  few hundred KiB holds every ring, buffer and payload. The aggregation byte limit
  (2 KB) is what bounds an aggregation.

## Checks

```sh
cargo test                                   # host tests, no hardware
cargo build --release --lib --target aarch64-unknown-none
python3 tools/check-source.py --target target   # against pinned Linux v6.12 sources
```

`tools/check-source.py` downloads the files pinned in `SOURCE.json`, verifies their
SHA-256, then compares this crate's tables with what the C says: 87 register offsets,
strides and field masks, the 15 memory regions with their canaries, the four
endpoints' channel/endpoint numbers and ring sizes, and 60 constants (command
opcodes, sequencer and aggregation values, QMAP flags, the SoC's register windows and
SPIs, timeouts, timers). It has already caught one wrong mask (`HDR_ADDITIONAL_CONST_LEN`
is bits 18:13, not 18:14). It touches nothing but files.

These are host checks. Nothing in this branch has run on the phone: the platform
grants it needs are in sibling task #2252's branch, and the cellular data proof is
the parent task's.

## What the service around this crate needs

The platform slice (#2252, not merged here) is expected to provide, for one init
`service` run:

| What | Name |
|---|---|
| Power profile 9, IP0 and the IPA's bus paths, held for the session | `resource/qcom-ipa-power` |
| `ipa-reg` 0x01e40000 + 0x7000, mapped | `resource/qcom-ipa-regs` |
| `gsi` 0x01e04000 + 0x2c000, mapped | `resource/qcom-ipa-gsi` |
| `ipa-shared` 0x01e47000 + 0x2000, mapped (canaries and the shared-memory register) | `resource/qcom-ipa-shared` |
| The AP-endpoint DMA bank the platform registered, for one arena whose IOVA base stays below 4 GiB (the grant's group is an opaque tag, passed to the kernel unchanged) | `resource/qcom-ipa-dma` |
| SPI 311 (IPA, edge) and SPI 432 (GSI, level), bound with ack | `resource/qcom-ipa-irq-311`, `resource/qcom-ipa-irq-432` |
| PAS15 firmware call, with the pinned `ipa_fws` image as an immutable memory | syscall `IPA_FIRMWARE` (164) |

Register offsets in this crate are always offsets inside whichever mapping the
platform grants; the absolute bases in `src/ipa.rs` are the device-tree values used
for documentation and the source check, never addresses the driver computes. A
platform that maps the same registers at another base therefore needs no change
here.

The service's own sequence, in terms of this crate: acquire power, load the
firmware, map the three windows, take the DMA arena (256 KiB), bind the two
interrupts, call [`Driver::setup`](src/driver.rs), send `IPA1` with
`Driver::mem_offset()` to the modem service over the `ipa-init` channel, wait for
`UP01` (`handshake::UP01_TIMEOUT_MS`), call `Driver::start_modem`, send the OIPL
`Info` (MTU 1500, IPv4, up, generation 1) on the `ip-link` channel, then pump:
OIPL packets in become `Driver::transmit`, `Driver::poll` output becomes OIPL
packets, and the two interrupts only wake the pump. On stop: OIPL `Link` down,
`Driver::stop` (stops the channels, verifies the canaries), release the grants.
