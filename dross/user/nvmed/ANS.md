# ANS2 passive bring-up layer

Follow-up: [source offset decision and dormant inherited observer](ANS-INHERITED.md).

This patch is a protocol/design increment for MAIN M2 internal storage. It does
not discover a live device, map registers, allocate DMA, issue commands, start
firmware, publish a block channel, alter init configuration or access a disk.
All hardware checklist items remain open.

## Implemented boundary

`ans::Inventory` describes translated, externally decoded FDT regions. The
T8112 constant is a source baseline, not observed hardware. Structural validation
checks page alignment, nonempty nonoverlapping nonwrapping spans and source-sized
windows. `matches_t8112` compares addresses, sizes and IRQ only. Mailbox, power,
reset and SART phandle relationships still need live FDT qualification; a matching
constant does not establish these or confer MMIO access.

`TcbObservation` decodes the common 128-byte NVMMU descriptor layout without
pointers, packed loads or writes. Unknown fields/flags remain untrusted data.
There is deliberately no TCB builder or arbitrary command/admin interface.
Linux and m1n1 agree on 64 tags shared between admin and I/O, tag-indexed linear
submission, descriptor offsets and DMA direction bits. Linux programs opcode
zero in the TCB; this is not the NVMe read opcode. CQEs do not by themselves
establish NVMMU invalidation or safe queue/TCB/data-memory reuse.

`namespace::Namespace` extracts the shared NVMe Identify Namespace codec from
the PCI controller. The existing controller uses it too; no second NVMe command,
PRP or completion implementation was introduced. The stricter codec checks
NCAP/NSZE/NUSE, byte-size overflow, selected format availability, unsupported
extended formats, metadata and protection information. Existing controller
models now supply NCAP, which was absent in their fixtures. This does tighten
acceptance of malformed/unsupported identity data in the existing PCI path.

`ReadOnly` accepts an owner-selected NSID, validated identify bytes and a fixed
extent. It rejects NSID zero/broadcast, thin provisioning for this first policy,
empty/overflowing/out-of-namespace extents, invalid windows and unsupported NLB
limits. INFO reports extent-relative geometry; READ checks the whole request
against extent, transfer window and owner-supplied transfer limit before checked
translation to namespace LBA. WRITE returns EROFS; FLUSH is a local no-op, as in
the existing read-only block service. Other opcodes and wire lengths are rejected.
The block client cannot supply NSID, PRPs, admin commands, firmware addresses or
an alternate extent. A trusted future owner must bind identify bytes to the
selected active NSID and verify identity freshness; these bytes are not attested.
No disk-wide authority should be passed to `fsd`: its current GPT selection is
client logic, not an enforcement boundary. Partition discovery/hash verification
can be an explicitly separate trusted read-only inspection operation; the data
service must expose only the separately reviewed designated extent.

`CommandState` is conservative software accounting, not a readiness token. Begin
records one global tag and finite checked deadline BEFORE possible publication.
Wrong/late/backward-time completions cause terminal retention. Successful or
failed CQEs remain completion observations with no reuse/reclaim transition.
Clock loss, firmware crashes and uncertain publication/invalidation must cause
retention too. It has no executor or polling loop; a future executor must sample
a monotonic clock at every wait/operation, enforce finite deadlines and retain
on uncertainty. No model result proves hardware DMA safety.

## Native ownership design and next prerequisites

The first native owner must be trusted userspace, owning ANS MMIO, NVMMU, SART,
RTKit mailbox, IRQ and coordinated PMGR/reset operations. Reuse `apple-rtkit`
only after its DMA/shmem contracts support SART-controlled firmware memory.
Do not graft ANS onto `controller::Hw`: PCI bus-master shutdown, ordinary SQ
tails, queue tags and teardown proofs do not describe this hardware. Longer-term
untrusted-driver mediation requires a separate kernel-enforced grant contract;
private read-only block clients do not isolate a malicious hardware owner.

Before Root activates any hardware executor:

1. Qualify actual J413 final FDT compatible/reg/reg-names, IRQ, mailbox, reset,
   both ANS/apcie0 power dependencies and SART identity against pinned sources.
   Record loader/firmware revisions and inherited controller/ASC/SART mappings.
   Inherited state starts unknown; neither boot status nor CC/RDY proves ownership
   or absence of prior DMA. Do not overwrite or free inherited resources.
2. Resolve the NVMMU TCB status-register disagreement: Linux uses `0x28120`,
   pinned m1n1 uses `0x29120`. This patch chooses neither for live access.
   Review the applicable ANS2 reset/boot, queue sizing/stride, completion ordering,
   invalidation acknowledgement and stop/drain semantics before any MMIO writes.
3. Implement exclusive native grants, bounded mailbox/firmware shared-memory
   requests and SART allowlists, protected queue/TCB/PRP/data allocations and
   retention through owner exit/crash. Track inherited versus allocated firmware
   memory independently. RTKit idle/quiesce or a CQE alone is insufficient to
   release all mappings. Keep firmware/vendor command `0xd8` inaccessible to block
   clients; its SART DMA cannot be reduced to ordinary NVMe PRPs.
4. Review a concrete read-only physical test scope and watchdog/recovery path.
   Root alone performs hardware: obtain controller/active-namespace identity,
   read-only partition inventory and bounded independent hash comparisons first.
   Never infer physical identity from the reference constant or model fixtures.
5. Separately review the concrete partition layout for the user-selected dedicated
   dross filesystem, preserving macOS, boot policy and Recovery. No partitioning,
   formatting or writes are authorized by this patch. After authority and layout
   review, writes/flush/reboot/interruption tests need a later implementation.

## Pinned sources

Protocol facts only; no C implementation copied. ANS module uses GPL-2.0-or-later
consistent with pinned m1n1 licensing. Linux ANS is GPL-2.0; Linux RTKit/SART have
MIT alternatives. Source licensing still needs review for future implementation.

- [apple.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/nvme/host/apple.c) — SHA-256 `3ded028b0b091a545c48560d0b3310c5871adc305c9680e77a9a49f2cf0b4c45`.
- [m1n1-nvme.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/nvme.c) — SHA-256 `a6c7d75b0d2699c11df5d23ceb1282d9e0b497f2d6c825eb24e90961b975349d`.
- [m1n1-sart.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/sart.c) — SHA-256 `8c2225a9a86cbb041915ccc5fb800dda6688f998aac86ce1b70fcbd92c950d27`.
- [m1n1-sart.h](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/sart.h) — SHA-256 `92ad1bba948b5234582bbbf471f6037a24dad1114be7b8d66039532da3fc1c58`.
- [rtkit.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/rtkit.c) — SHA-256 `26bfb36ca7bf1a1c0498a3a216f6962b1bc039fd2212b0454f8dffc0816a1388`.
- [sart.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/sart.c) — SHA-256 `6cbf5c48e4843aac8915923124a8b78e6d885f20698ddeefdc52dcfac766444a`.
- [t8112.dtsi](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112.dtsi) — SHA-256 `3381bd11d9da9c7bb3ee6e26cd5758c627ffb3c5809da38ad265ddb888d5b3cd`.

- [nvme.h](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/include/linux/nvme.h) — SHA-256 `f99170c26f7d5ba16670759878b7d1655aced92f5184ce92db992c65b7e5fa1c`. Shared identity field layout (`nvme_id_ns`, `nvme_lbaf`).

## Verification

From the assigned repository worktree:

```sh
cargo test --manifest-path dross/Cargo.toml -p nvmed --lib --target aarch64-apple-darwin --target-dir target/ans-build
cargo check --manifest-path dross/Cargo.toml -p nvmed --lib --target aarch64-unknown-none --target-dir target/ans-build
cargo build --manifest-path dross/Cargo.toml -p nvmed --features native --bins --target aarch64-unknown-none --target-dir target/ans-build
```

The native binaries built here are the existing PCI driver/check program; no
ANS executor is linked or activated. Host tests cover source-derived descriptor
vectors, malformed identity, every accepted tag, terminal uncertainty and
namespace/extent/window/protocol boundaries alongside existing controller tests.
Commands, source hashes, initial fixture failure and final logs are retained in
`results/apple-m2/20261110-preflight/internal-ssd/` in the primary checkout.

## Integration scope

The passive namespace decoder is retained for ANS planning. The existing
standard NVMe controller keeps its prior Identify behavior in this integration;
the stricter shared-decoder runtime change from d10e9fba remains held pending
independent compatibility qualification. No ANS executor is added.
