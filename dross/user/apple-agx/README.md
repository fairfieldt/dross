# Native AGX protocol foundation

`apple-agx` is an allocation-free `no_std` library of passive encodings for the trusted userspace AGX owner on T8112 (M2/G14), targeting firmware ABI 13.5. It does not start firmware or submit work. Compiling or testing it is not evidence of hardware acceleration.

The library supplies:

- Checked 40-bit GPU addresses, canonical pointer conversion and table indices.
- Checked context slot identifiers, 16 KiB table/root/leaf descriptors and seven explicit Apple permission combinations.
- AGX application endpoint message words and bounded queue channel identifiers.
- Handoff register offsets and offline cache-flush/unmap record serialization.
- [Firmware 13.5 bootstrap objects](BOOTSTRAP.md), channel layouts and explicit runtime patches for owned calibration copies.
- Compute queues, events/stamps, the closed fill job and complete qualified Mesa
  compute parameters, including helpers, samplers and resolved timestamps.
- Complete vertex/fragment commands, microsequences, tiling, TVB lists and
  barriers for the qualified 240-byte render request.
- The pinned 592-byte global parameter record from actual identity and calibrated
  frequency/fault-mode inputs, plus read-only G14G fault-word decoding.

There are no device mappings, unsafe operations, locks, table allocators, cache operations, live ring access or capability grants. `ContextId` describes a representable slot; it does not allocate an application context. Aurora's G14 handoff path uses TTBAT slot 0 for the kernel and binds user VMs to slots 1 through 63. Its separate newer-firmware execution-context allocator is not used on G14. No allocation policy is encoded here.

The caller must validate the chip and firmware ABI before using these words. Physical address checks enforce the descriptor width and alignment, not RAM ownership, pinning, DMA authority or isolation. Root ASIDs follow m1n1's context-number convention. Leaves always set the host-owned `OS` bit and access flag, use page descriptors with shareability bits zero, and require an explicit memory attribute and global/local TLB choice. Apple's `UXN`/`PXN` bits select GPU/firmware access in these mappings; ordinary CPU execute-permission interpretations are incorrect here.

## Native bootstrap contract

The next owner implementation should consume m1n1's firmware-specific inputs rather than rebuild large calibration layouts by hand. In the pinned `src/kboot_gpu.c::dt_set_gpu`, m1n1 publishes:

| Input | Meaning |
| --- | --- |
| GPU `apple,firmware-abi` | Version selecting firmware data layouts |
| `/reserved-memory/uat-ttbs` | TTBAT root pairs, originally ADT `gpu-region` |
| `/reserved-memory/uat-pagetables` | Inherited shared root/tables, originally ADT `gfx-shared-region` |
| `/reserved-memory/uat-handoff` | Firmware handoff region, originally ADT `gfx-handoff` |
| `/reserved-memory/hw-cal-a`, `hw-cal-b`, `globals` | m1n1-generated, calibrated firmware data |
| GPU `debug,hw-cal-a-size`, `debug,hw-cal-b-size`, `debug,globals-size` | Exact payload sizes; reserved regions are rounded to 16 KiB |

These inputs still require a checked boot-information path into userspace and explicit ownership/lifetime rules. The library does not parse the DT or adopt its memory. The `bootstrap` module supplies the fixed 13.5 initdata/channel objects that refer to owned copies of these blobs; the owner must allocate, initialize, map and publish them. A missing/mismatched ABI or region must fail initialization.

The operational owner must preserve required inherited firmware mappings, synchronize page-table publication with the firmware, perform the required cache maintenance/barriers/TLB invalidation, and bound every lock/completion wait. Pinned Python code is an experimentation reference, not a validated native initialization recipe: `GFXHandoff.initialize()` references an undefined `UNK` field and uses unbounded waits; `UAT.init()`'s comment about retaining a third entry disagrees with the `memset64` range starting at root offset `0x10`. This library deliberately contains neither path. Resolve the live firmware mapping and handoff contract before implementing table adoption or mutation.

`handoff::REGION_BYTES` is the minimum extent of the documented register layout, not an allocation size for the reserved region. `FlushRecord::to_le_bytes()` is for snapshots and differential verification. A live record must publish address/length before its state under the separately implemented handoff protocol; copying a record as a byte array is not sufficient synchronization.

## Pinned primary sources

Definitions were checked against these revisions, not moving branches:

- [m1n1 cf37927d6bf47c502136e7d2c9e61f946b0b8745](https://github.com/AsahiLinux/m1n1/tree/cf37927d6bf47c502136e7d2c9e61f946b0b8745): `proxyclient/m1n1/hw/uat.py` (`TTBR`, `PTE`, `UAT`), `proxyclient/m1n1/fw/agx/handoff.py` (`GFXHandoffStruct`, payload methods), `proxyclient/m1n1/fw/agx/__init__.py` (message definitions), `proxyclient/m1n1/agx/__init__.py` (queue IDs and 44-bit initdata pointer), `src/kboot_gpu.c` (boot inputs).
- [Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d](https://github.com/aurora-silicon/linux/tree/fc0a069587a6588426d9d9a87b6ad45389ef629d): `drivers/gpu/drm/asahi/pgtable.rs` (`Prot` and its named combinations), `drivers/gpu/drm/asahi/mmu.rs` (TTBAT, handoff and context policy).

| Source | SHA-256 |
| --- | --- |
| m1n1 `hw/uat.py` | `4a4d0300cd3a4ed4fb3de250866993b0d1e00ec3249f93077a871e69c94f0838` |
| m1n1 `fw/agx/handoff.py` | `521398182ee4c518ce06de507fcc829d32694e1423d4cc21778e813304397260` |
| m1n1 `fw/agx/__init__.py` | `b50a733a59186e352e700b308b12194f427417e7e95bed1858072a0c66a1dbd1` |
| m1n1 `agx/__init__.py` | `a70bf9caaf37097af744e2ccbdf3b437e5118c810d0ec2d3dea2c56cbf201c65` |
| m1n1 `src/kboot_gpu.c` | `5db38800c0886f426d7a4c77dffa523e17678b6e85672441d0159cf130e05510` |
| Aurora `pgtable.rs` | `7a9f11b8e64e3da1545d440c8f2b18c1506c5b984c51f0bd76ac4fa82bdf09a6` |
| Aurora `mmu.rs` | `855e0ecf68ee70e37c19421726a490428202684d5b7915566a6912fe2f84dbc3` |

The code is GPL-2.0-or-later and credits the primary definitions in the module headers. Later GPU generations use different VA geometry and firmware contracts and are outside this crate's scope.

## Verification

Run from the checkout root. All build products stay inside this checkout. The pinned m1n1 checkout and its Python dependencies must already be present at the indicated paths; this script performs no download or setup.

```sh
cargo test --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --target-dir target/apple-m2/agx-protocol/cargo
cargo check --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --lib --target aarch64-unknown-none --target-dir target/apple-m2/agx-protocol/cargo
cargo run --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --example reference_vectors --target-dir target/apple-m2/agx-protocol/cargo > target/apple-m2/agx-protocol/vectors.tsv
target/apple-m2/venv/bin/python -B dross/user/apple-agx/tools/check-m1n1.py --m1n1 target/apple-m2/vendor/m1n1 --vectors target/apple-m2/agx-protocol/vectors.tsv
```

Rust tests exercise invalid aliases, every VA/table boundary, context/queue limits, physical truncation, permission distinctions, half-crossing/range overflow, the upper initdata pointer and handoff serialization. The differential harness checks source hashes and 494 vectors against the pinned Python register definitions/access decoders and RAM-only handoff recorders. It never imports `m1n1.setup`, constructs a hardware-facing driver object or connects to hallow.

For the queue/compute gate, use the pinned Aurora references named in
`tools/check-queue.py` and Mesa26.1.6's qualified `include/drm-uapi` directory:

```sh
cargo run --offline --locked --manifest-path dross/Cargo.toml -p apple-agx --example queue_vectors --target-dir target/apple-m2/agx-protocol/cargo > target/apple-m2/agx-protocol/queue.tsv
target/apple-m2/venv/bin/python -B dross/user/apple-agx/tools/check-queue.py --m1n1 target/apple-m2/vendor/m1n1 --aurora-reference target/apple-m2/agx-queue-protocol/reference --mesa-include target/apple-m2/mesa-integration/source/mesa-26.1.6/include/drm-uapi --probe-out target/apple-m2/agx-protocol/layouts --vectors target/apple-m2/agx-protocol/queue.tsv
```

This compiles the primary layouts and actual C request structures, then compares
complete commands and microsequences. `FullJob` resolves every requested timestamp
or rejects it; a caller must still prove each resource's VM, mapping and lifetime.
None of these source checks establishes renderer admission, hardware completion,
safe reclamation or application isolation.
