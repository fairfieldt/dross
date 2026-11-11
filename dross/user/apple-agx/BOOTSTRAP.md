# T8112 firmware ABI 13.5 bootstrap contract

`bootstrap` encodes unpublished objects for T8112/G14G and firmware ABI 13.5. It reuses calibrated m1n1 data rather than reconstructing power/fuse coefficients. Every required runtime address is an explicit input. This is a byte-layout contract, not a firmware-start implementation or a proof of GPU memory isolation.

The caller must first verify the chip and `apple,firmware-abi`. Original boot reservations are read-only inputs. Firmware mutates Globals and other objects, so the owner must allocate and pin its own copies, assign GPU addresses and permissions, and retain those mappings for the whole firmware lifetime. `check_calibration` checks exact payload sizes and HWDataB's chip field; it does not authenticate calibration contents or prove their provenance. Preserve the personalized input hashes separately.

| Object | Wire bytes / required allocation | Initial contents |
| --- | --- | --- |
| HW calibration A | `0x421c` | Exact copy of kboot `hw-cal-a` |
| HW calibration B | `0x1884` | Exact copy of kboot `hw-cal-b`, then explicit runtime patches below |
| Globals | `0x12394` | Exact copy of kboot `globals` |
| Preempt/unknown buffer | `0x4000` | Zero, as in both reference builders |
| InitData | `0xbc` | `InitData::encode` output |
| RuntimePointers / Python RegionB | `0x6bc0` | `RuntimePointers::encode_into` output |
| Firmware status | `0x80` | FWCtl descriptor followed by zero status fields |
| Vertex statistics | `0x690` | Zero; m1n1's exact G14/13.5 layout |
| Fragment statistics | `0x748` | `initialize_fragment_stats`: zero except two `-1` IDs |
| Compute statistics | at least `0x3000` | Zero; Aurora's deliberately oversized opaque allocation, not a known wire size |
| Fault information | `0x80` | Zero |
| Timestamp scratch | `0xc0` | Zero |
| Scratch at RegionB `0x1b8`, `0x1c0`, `0x1c8` | `0x1000`, `0x300`, `0x1000` | Zero |
| Buffer-manager control | `0x4000` | Zero; firmware and GPU aliases must refer to the same pinned backing |

`Region` describes a non-null logical GPU span. It checks overflow and crossing a TTBR half; each encoder checks its required sizes/alignment. It neither grants memory nor verifies backing identity. Use each logical object's span when packing objects into a larger allocation. Channel state/ring spans must be distinct; the channel set also rejects overlap between channels. Other lifetime, backing, mapping and alias checks belong to the owner.

## Top-level objects

InitData writes version words `[0x6ba0, 0x1f28, 0x0601, 0x00b0]` at `0x00`, preempt pointer at `0x08`, RuntimePointers at `0x18`, Globals at `0x20`, and status at `0x28`. The page geometry starts at `0x30`; three level records at `0x34` describe shifts 36/25/14 and entry counts 8/2048/2048, each with physical mask `0xffffffc000`. `host_mapped_fw_allocations` at `0xa8` is 1. Remaining bytes are the reference's zero defaults.

The 40-bit T8112 firmware physical mask is narrower than the general 48-bit descriptor representation in `uat`; the operational owner must enforce the hardware address limit. `HwDataBPatch` already restricts the physical TTBAT to 40 bits.

RuntimePointers begins with the 17 channel descriptors, each a canonical state/ring address pair. Remaining required pointers are:

| Offset | Input |
| --- | --- |
| `0x170`, `0x178`, `0x180` | Vertex, fragment, compute statistics |
| `0x188` | Owned calibration A |
| `0x190`, `0x198` | Fault information, timestamp scratch |
| `0x1a0`, `0x1a8` | Owned calibration B, repeated |
| `0x1b0` | Firmware-log payload region |
| `0x1b8`, `0x1c0`, `0x1c8` | Scratch allocations |
| `0x214`, `0x21c` | Buffer-manager GPU and firmware aliases |

The scratch value at `0x6b38` is `0xff`. Other non-pointer fields start at zero, matching both reference builders. Encoding never initializes the pointed-to allocations. The buffer-manager alias check only verifies equal page offsets; the owner must prove identical backing and compatible access.

## Channels

All read/write pointers are u32 slot indices. Fresh state and ring allocations must start at zero. Ordinary state records use read offset `0`, write offset `0x20`, and stride `0x30`; FWCtl uses read `0`, write `0x10`, and size `0x20`.

| Descriptor | Message bytes | Entries | Rings |
| --- | --- | --- | --- |
| 0–11: TA/3D/compute, four priorities | `0x40` | 256 | One each |
| 12: DeviceControl | `0x40` | 256 | One |
| 13: Event | `0x38` | 256 | One |
| 14: firmware-log notification | `0x38` | 256 | Six |
| 15: kernel trace | `0x38` | 512 | One |
| 16: statistics | `0x40` | 256 | One |
| FWCtl, separately in status | `0x14` | 256 | One |

Queue descriptors are contiguous (`priority * 3 + kind`), while mailbox doorbells use `priority * 4 + kind`. The helper keeps these separate. `ChannelLayout::entry_offset` bounds both the subchannel and slot.

Firmware logging has a separate six-ring payload region: `6 * 256 * 0xd8 = 0x51000` bytes at RuntimePointers `0x1b0`. Aurora's notification records are `0x38` bytes and refer into those payloads. m1n1 Python models the payload as its log ring and substitutes an oversized dummy advertised descriptor. The native helpers follow Aurora's explicit notification/payload split. They do not implement event or log consumption.

Status is initialized to zero after its FWCtl descriptor. The references disagree about live `halt_count` width: Python uses u32 at `0x10`, Aurora uses an atomic u64 there. Their zero initial encodings agree. No live status accessors or width-dependent recovery logic are supplied.

The two initial DeviceControl packets are fully encoded: Initialize has type `0x1a`, UpdateIdleTS has type `0x23`, each followed by zero bytes through the 64-byte message extent. No packet is submitted by this library.

`firmware_cache_flush` supplies the separate 20-byte FWCtl payload with explicit slot/address and a 16-bit page count. It rejects ranges above 65,535 pages instead of truncating them. It does not arm a handoff record, publish a ring entry or wait for completion. Aurora uses the actual page count; Python's `send_inval` convenience method hardcodes one page and must not be copied for larger ranges.

## Calibrated HWDataB runtime patches

`HwDataBPatch::apply` requires an owned `0x1884`-byte copy whose chip field is `0x8112`. It validates every input before mutation and changes only:

| Offset | Replacement |
| --- | --- |
| `0x20` | Explicit unknown-page GPU VA |
| `0x28` | Explicit timestamp-area GPU VA |
| `0x640` | 25 IO descriptors, 32 bytes each |
| `0x960` | Zero SRAM pointer: both T8112 references have no separate SGX SRAM mapping |
| `0xa78` | Explicit physical TTBAT base |

The 12 required IO virtual addresses correspond in order to `IO_REGIONS`; unused descriptor slots are zero because the pinned T8112 map marks them absent. Each IO request includes the physical range and firmware write policy from Aurora's `hw/t8112.rs`. Aurora makes slots 16 (CRE), 17 (streaming codec), and 18 (`0x23b3d0000`) writable, while Python marks those three read-only; the native helpers follow Aurora for these policy bits. All physical ranges and sizes agree. Virtual addresses must include the physical address's offset within a 16 KiB page, and their page-rounded virtual extents must not overlap. The owner must separately establish device mappings with the matching read/write restrictions and keep them alive. The patcher performs no MMIO, mapping or power change.

kboot seeds the unknown page with `0x7fffff8000` and timestamp base with `0xffffffae10000000`. Those are allocation conventions, not ownership grants. The library requires explicit replacements so the native owner's allocator must adopt or deliberately replace them. Unknown-page semantics and timestamp allocation policy still need operational validation. Other calibrated HWDataB values, including its user VA hints, remain unchanged and must fit the owner's address-space policy.

## Primary-source verification

The module is based on Asahi Linux Contributors' m1n1 `cf37927d6bf47c502136e7d2c9e61f946b0b8745` and Aurora `fc0a069587a6588426d9d9a87b6ad45389ef629d`. Source file hashes are enforced by `tools/check-bootstrap.py`:

| Source | SHA-256 |
| --- | --- |
| m1n1 `fw/agx/initdata.py` | `e9859a76e9397f01aedc43b8627cabd7f80a35f00e34f990673f3e21e8ea99f9` |
| m1n1 `fw/agx/channels.py` | `d1486e64d0b8e60d3272f29cce06a20c564bbf75f89d79b15fb24522132fe60e` |
| m1n1 `agx/initdata.py` | `b8e79ad00dad580f81339c0d5f13610c3ad4ee5eaaa550f843acbaf6e6ea5851` |
| m1n1 Rust `gpu/raw.rs` | `71b2d4f0166f9a52f80d425b4bab5620efc41e5bedc67036e76f9cf40f994264` |
| m1n1 Rust `gpu/types.rs` | `713bc4eb126cf40bc31a20a3994b92d09512d441d7f13450c90394b91a1ef590` |
| m1n1 Rust `float.rs` | `dfedff9bf79540e5f9dc65eae64c280179e64d9a0f85c8d6bf6284a8397d2ccd` |
| m1n1 Rust `versions/src/lib.rs` | `aba56a72ed8c982f7c6143b5f298105c24f5afd337e32ca7049bb7c7b45d89a4` |
| Aurora `fw/initdata.rs` | `6d340afb9650e94d137c3458828712dafda16fd038ef41a505ac11db30dd0224` |
| Aurora `fw/channels.rs` | `8fdcc6cadd3c8cba46250545d37b899e299c2e2c4b0d5816334cbc95521e7bf6` |
| Aurora `initdata.rs` | `c627913da36e47574227d45bb2064ec35a94147cfbf58fe39e9ed619d7d252e5` |
| Aurora `channel.rs` | `10c5f1682c59ce2e0d7722ccd61dc3e72b795a3debd1612f026e5cc684849a58` |
| Aurora `gpu.rs` | `d1e24f165b4226fc15192d7c128b066ad93c6a7266c873b005d75be40315b08f` |
| Aurora `hw/t8112.rs` | `7136e5f8a9357731299d3c097a61916e01beba0a4798b4a347e5562ab810c639` |

Rust tests exercise invalid spans, aliasing, wrong channel order, bounds, failure without output mutation, and preservation of unrelated calibration bytes. Differential verification compares 32 vectors, including complete InitData/RuntimePointers/status/HWDataB/fragment-statistics objects and FWCtl packets, against the Python encoders. It also compiles the unchanged m1n1 Rust calibration structs and exact Aurora channel layout items to check `size_of`/`offset_of`. The IO-table comparison executes the pinned Python builder with a RAM-only fake allocator and recorder, checks its physical requests against Aurora, and applies Aurora's three write-policy differences before comparison; it never constructs a real UAT or driver.

To reproduce, run from the checkout root with pinned m1n1 and its Python dependencies already present. Place the six pinned Aurora files from `drivers/gpu/drm/asahi/` in a checkout-local reference directory using the names checked by the script: `fw-initdata.rs`, `fw-channels.rs`, `asahi-initdata.rs`, `asahi-channel.rs`, `asahi-gpu.rs`, `asahi-t8112.rs`. The verifier performs no source download.

```sh
cargo test --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --target-dir target/apple-m2/agx-protocol-bootstrap/cargo
cargo check --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --lib --target aarch64-unknown-none --target-dir target/apple-m2/agx-protocol-bootstrap/cargo
cargo run --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --example bootstrap_vectors --target-dir target/apple-m2/agx-protocol-bootstrap/cargo > target/apple-m2/agx-protocol-bootstrap/bootstrap-vectors.tsv
target/apple-m2/venv/bin/python -B dross/user/apple-agx/tools/check-bootstrap.py --m1n1 target/apple-m2/vendor/m1n1 --aurora-reference target/apple-m2/agx-protocol-bootstrap/reference --probe-out target/apple-m2/agx-protocol-bootstrap/layout --vectors target/apple-m2/agx-protocol-bootstrap/bootstrap-vectors.tsv
```

Firmware start still requires the native owner's power/reset/ASC/RTKit path, a validated UAT bootstrap, cache and TLB synchronization, bounded ring publication/completion, fault handling and shutdown. These helpers provide none of those operations. See [the operational source audit](OPERATIONAL.md) before implementing native writes.
