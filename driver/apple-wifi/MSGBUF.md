# Shared-ring protocol preparation

`src/msgbuf.rs` and `src/msgbuf/framing.rs` interpret copied firmware bytes.
They perform no device reads/writes, DMA allocation, publication, firmware
startup, RF activity, or IRQ work. A parsed record is not hardware admission.

The primary reference is Aurora Linux
`fc0a069587a6588426d9d9a87b6ad45389ef629d`. [UPSTREAM.json](UPSTREAM.json)
pins exact URLs, SHA256s and lengths for `pcie.c`, `msgbuf.c/h`, and
`commonring.c/h`. The implementations follow:

- `brcmf_pcie_init_share_ram_info`: advertised shared versions 5–7, shared
  field offsets, zero RX-post default 255, TCM versus DMA index spacing,
  mailbox selection, and version 6/7 capability observations. No host capability
  bits are acknowledged. The TCM region must come from separately qualified RAM
  measurement, not a BAR aperture or this parser.
- `brcmf_pcie_init_ringbuffers`: the 60-byte C ring-info layout, version 5's
  submission-count field interpretation, five common descriptors, and host
  index-buffer size. DMA addresses from firmware records are ignored. In DMA
  index mode, ignored TCM index pointers need not be valid.
- `brcmf_pcie_alloc_dma_and_ring` and `msgbuf.h`: exact common-ring depths and
  version-dependent item sizes. Only the descriptor geometry bytes 4–8 are
  serialized; DMA address fields stay outside these types.
- `commonring.c`: one empty slot, contiguous read/write spans, and wrapping
  indices. An advance changes only a copied index snapshot. It cannot publish a
  queue, return buffer custody, or establish cache visibility.
- `msgbuf_rx_ioctl_resp_or_event`, `msgbuf_rx_event`, and
  `msgbuf_ioctl_resp_hdr`: address-free 16-byte posting prefixes and exact
  24-byte IOCTL/event completions. RX packet IDs 0–2047 include zero. Posting
  prefixes require a separately retained transport buffer/address and zeroed
  trailing reserved bytes. They are incomplete requests by design.

The initial cohort adds conservative bounds: at most 512 flow rings advertised,
submission count exactly flow count+2, exactly 3 completion rings, RX-post
count at most 2048 and RX data offset below 2048. New ring classes/counts are
refused. TCM objects must be aligned, wholly contained in measured RAM and
nonoverlapping, including shared metadata, descriptors, active TCM index arrays
and selected mailboxes. Ring indices must be below their pinned depth.
4-byte index slots contain the 16-bit value read by the source; upper bytes are
spacing, not additional index bits.

Completion parsing refuses unknown message types, packet IDs outside the RX
table, payload lengths above 8192, and transaction 0 outside the existing
`ControlSlot` cohort. A separately supplied live table entry must match kind and
ID, then payload offset/length must fit both posted capacity and synchronized
CPU-visible bytes. Event payloads apply `rx_dataoffset`; IOCTL payloads start at
zero, as in the source. Status errors return `Error::Firmware` after bounds
validation. Source-unused flags/flow-ring fields are preserved without granting
flow-ring authority; arbitrary zero requirements are not inferred for them.

The existing `control::ControlSlot` still owns transaction/command/interface
correlation. Neither it nor these stateless codecs owns physical buffers,
prevents replay by itself, or makes a timeout a safe reclaim boundary. The
transport must retain an epoch-bound live posting table and consume entries
only under its qualified completion/stop rules. ACK/status, mailbox messages,
flow creation, RX/TX frames and their completion dispatch remain unsupported by
this narrow framing layer.

Reproduce from the repository root:

```sh
python3 -B driver/apple-wifi/tools/fetch-reference.py --output target/wifi-msgbuf/reference
python3 -B driver/apple-wifi/tools/check-msgbuf.py \
  --reference target/wifi-msgbuf/reference --output target/wifi-msgbuf/c-vectors
cargo run --locked --manifest-path driver/apple-wifi/Cargo.toml \
  --example msgbuf-vectors --target-dir target/wifi-msgbuf/host \
  -- target/wifi-msgbuf/c-vectors/msgbuf-vectors.txt
cargo test --locked --manifest-path driver/apple-wifi/Cargo.toml \
  --target-dir target/wifi-msgbuf/host
cargo check --locked --manifest-path driver/apple-wifi/Cargo.toml --lib \
  --target aarch64-unknown-none --target-dir target/wifi-msgbuf/aarch64
```

The C gate extracts actual pinned structs/macros and compiles the unmodified
`brcmf_commonring_reserve_for_write_multiple` and
`brcmf_commonring_get_read_ptr` bodies with host-only callback stubs. Rust checks
all layouts and 12,288 cursor cases (all 64×64 index pairs with 1/8/64 requested
items). Unit cases independently exercise truncation, unsupported versions,
overflows, pointer alignment/range/aliasing, count underflow, unknown IDs,
oversized completions, wrong kind/ID, status errors and payload-offset bounds.

Required next input is the actual post-start firmware shared-info/ring-info
snapshot from an independently qualified startup owner. Only then can the
advertised versions, counts, capabilities, mailbox path and offsets be matched
to this source cohort. Native startup still needs measured RAM, qualified
passive/reset, retained DMA buffers, cache/IRQ ordering, host-capability
negotiation and stop/drain containment. This patch supplies none of that
physical evidence and does not infer the hallow firmware ABI from Linux.
