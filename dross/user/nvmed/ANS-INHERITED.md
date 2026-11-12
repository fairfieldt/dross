# ANS2 inherited-state observation increment

Superseded probe/capsule contract: [guarded four-page admission](ANS-ADMISSION.md). The collector fix below remains applicable.

This follow-up to d10e9fba is additive. Cherry-pick this follow-up commit only
onto the adopted passive foundation; it does not change the standard Identify
codec or PCI controller behavior. No hardware was contacted for this patch.

## Status offset: source decision

The pinned Linux T8112 DTS supplies `apple,t8112-nvme-ans2` with fallback
`apple,nvme-ans2`. `apple_nvme_of_match` selects `apple_nvme_t8103_hw` for that
fallback: linear SQ/NVMMU, 64 shared tags, no T8132-specific IOQ registration.
Linux `APPLE_NVMMU_TCB_STAT` is `0x28120`; its invalidation path uses that value.

Pinned m1n1 chooses `NVME_T8103` for M1–M3 when `nvme-secure-bar` is absent and
uses ADT ANS reg[3]. T8132/M4+ uses reg[9] and extra IOQ registration. m1n1's
`NVMMU_TCB_STAT=0x29120` is unconditional and is read after invalidation without
a generation override. The disagreement is therefore NOT explained by these
implementations' generation dispatch. This patch adopts the Linux definition
for T8112 (`T8112_NVMMU_STATUS`) as a source-based decision. The m1n1 difference
is an unresolved implementation discrepancy, plausibly a stale constant, not a
verified silicon erratum. No physical test here proves either address. Neither
status offset is in the passive read set, and invalidation has no executor.
A later invalidation/reuse path still needs independently reviewed semantics.

The TCB length fields also differ in width: Linux uses 16 bits and m1n1 uses
32 bits. The previous passive decoder reads only the common low 16-bit NLB
field; it does not authorize or encode either implementation's descriptor.

## Implemented interfaces

- `ans::layout::inspect` qualifies final-FDT J413/T8112 compatibles, untranslated
  `/soc` addressing, exact named ANS windows, SARTv3 and ASC4 mailbox resources,
  unique phandles, IRQ cells/names and links to ANS/apcie_st PMGR power/reset
  providers. The provider paths, labels, register offsets and cell arities are
  checked. It returns a non-Copy `Qualified` topology object, not live-power or
  hardware-owner authority. No arbitrary resource enumeration is exported.
- The dormant kernel `ans_inventory::resources` producer uses that parser to
  produce five physical READ|DUPLICATE|TRANSFER page caps (control, boot status,
  NVMMU address/count, ASC CPU control and SART). It never produces IRQ, mailbox,
  writable, power/reset or DMA caps. It is compiled but has no caller, device
  resource registration, init descriptor route or activation switch.
- Native `ans-inventory` receives a descriptor with exactly five resource handles
  named `control`, `boot`, `nvmmu`, `asc`, `sart`, plus `profile=0x8112067c` and
  `version=1`. `ProbeAdmission` checks every OBJECT_INFO type/right/span/base
  before any map/read. Derived memory must lack WRITE/EXEC; an attempted RW map
  must return AccessDenied before any register access. After that it uses READ
  maps only. The broker must construct this descriptor from the qualified kernel
  resources; text/profile values alone are not authentication.
- `inherited::observe` performs exactly two finite passes (130 reads total) with
  monotonic/deadline checks around accesses, maximum 100 ms in the native adapter.
  It reads ordinary controller/queue addresses, boot status, ASC RUN and the 16
  SARTv3 entries. It does not read mailbox FIFO/control/ACK, CQ memory, queue
  doorbells, invalidation or either disputed status register. An all-ones read,
  changed snapshot, read fault, deadline or backward clock fails without retry.
  MMIO can still fault/stall the CPU if power is unsafe; a software deadline
  cannot bound a nonreturning device transaction. Root must review inherited
  power/access safety and watchdog recovery before activating the probe.
- A successful observation always carries `Retention::InheritedUnknown`.
  Neither empty SART, ASC RUN clear, CC.EN/RDY clear, identical passes nor a
  matching boot constant admits reclamation, a new firmware owner, DMA or Identify.
  Snapshot words are observations, not ready flags or an atomic hardware snapshot.
  No firmware/queue memory is mapped or followed; inherited pointers stay inert.

The probe is trusted observation code. Page-granular READ authority is not a
hardware restriction to this program's selected offsets. It must not be handed
to an untrusted client as if reads of all neighboring registers were qualified.
On exit it drops its own MMIO views only; it has no DMA backing or firmware
mapping to free. Exclusive ANS hardware ownership, inherited firmware handoff,
SART firmware allocation retention and safe invalidation/reuse remain separate
native authority work, deliberately not represented by a forgeable ready flag.

## Captured evidence versus source fixtures

Existing `gpu-inventory-2.json` records installed m1n1 cf37927d, J413/Mac14,2,
T8112, bootargs revision 2, ADT digest and 24 GiB RAM at `0x800000000`. It does
not contain ANS or SART nodes/registers. The saved Wi-Fi `dtb-provenance.json`
explicitly says `personalized=false`. Neither is treated as a captured final
FDT or as live ANS readiness. Their paths, SHA-256 and relevant observations
are retained in `next-inventory/captured-evidence.json`.

The parser passes a complete J413 DTB rebuilt from the exact pinned Linux source
inputs; this is NOT live evidence. `tests/ans-reference.dts` is an explicitly
source-derived reduced fixture. Mutations cover IRQ, links, generation, sizes,
disabled node, power label/arity and address translation; malformed/oversized
input is rejected. Model and native execution remain separate.

## Root's next bounded collection and activation prerequisites

`aarch64/apple/ans-inventory.py` now delegates to `ans_native_capture.py`,
using Root's corrected `dcp_native_capture.py` transport, source verifier,
checked read schedule and independent subprocess supervisor. Before REQ_MEMREAD
it executes a bounded transport `REQ_NOP` feature negotiation, then proxy NOP,
chip ID and the non-dereferencing `get_bootargs`. It checks the returned pointer
against Root's fixed 24 GiB envelope at `0x800000000` BEFORE reading the two-byte
revision header. It never calls `get_bootargs_rev` or its implicit read8.
BootArgs/ADT extents are then checked, captured in 64 KiB chunks and repeated
for stability, with the shared maximum of 67 reads / 4,196,610 requested bytes.
There are no MMIO or payload reads, prepare/boot calls, mailbox operations or
port scans. Per-call bounds are 3 seconds; the independent worker deadline
(default 20 seconds, maximum 60) also includes imports/open/close and kills only
its own host worker process group. These are host transport bounds, not a
hardware/DMA stop proof.

Root can run with its verified same-session proxy and private provenance:

```sh
python3 -B dross/aarch64/apple/ans-inventory.py --tools OWN_PINNED_HOST_TOOLS --port VERIFIED_PROXY --source-identity ROOT_COMMIT --session-receipt PRIVATE_SAME_SESSION_RECEIPT --private-out NEW_PRIVATE_DIRECTORY
```

The new output directory is 0700; worker source/serial diagnostics, raw
BootArgs/ADT, caller receipt and detailed register observations are 0600.
Only the supervisor prints constructed status/presence booleans. Raw serial,
MAC, calibration data, addresses, paths and exceptions never enter its public
receipt. The receipt identifies caller-supplied provenance, not runtime build
attestation or hardware-owner authority. The installed source/binary pins and
source commit are checked/recorded through the common verifier; the ANS hook
also records its own source hash in the private descriptor.

The former `--final-fdt-address` option is removed. This collector captures ADT
only, labels FDT `not-captured`, and rejects prepared/final FDT pointer config
before source verification or serial construction. BootArgs' ADT address is
never treated as a prepared-FDT address. Any later prepared-FDT capture must
require Root's verified prepare-result pointer and matching source/session
provenance from that SAME live session; an arbitrary address or a receipt from
an earlier boot is insufficient. This patch performs no extra prepare and
admits no prepared pointer, even one asserted by a caller. Keep any existing
prepared-FDT artifact/provenance separate from the ADT record.

CPU tests exercise the actual ANS adapter through fake transports and worker
processes. The shared pinned-wire regression imports the hash-pinned actual
m1n1 proxy and a fake serial object: retained DISABLE_DATA_CSUMS mode, both
negotiated feature modes, corrupt sentinel rejection, and the original missing-
handshake negative control all run without opening a device.

Before activating the dormant native producer/probe, Root must review the actual
final FDT, ANS/SART ADT windows and inherited power/clock/reset accessibility,
select the same-boot scope and watchdog recovery path, then add the kernel
producer call and descriptor broker route deliberately. The probe's bootstrap
wait is 2 seconds; it has no waiting queue or host event during device reads.
No native owner, RTKit mailbox receive/ACK, firmware shared memory or Identify
is activated by this patch. After observation, the next ownership patch must
bind exclusive hardware grants and inherited allocations/lifetimes to a real
kernel-enforced owner epoch before queue/TCB publication. Retain all unknown
firmware/SART backing until a separately proven stop boundary.

The dedicated dross filesystem remains the chosen plan. A concrete partition
layout preserving macOS, boot policy and Recovery still requires separate review.
There are no disk commands, partition changes, writes or formatting here.

## Repeatable CPU checks

```sh
cargo test --manifest-path dross/Cargo.toml -p nvmed --lib --target aarch64-apple-darwin --target-dir target/ans-next/build
cargo check --manifest-path dross/Cargo.toml -p nvmed --lib --target aarch64-unknown-none --target-dir target/ans-next/build
cargo build --manifest-path dross/Cargo.toml -p nvmed --features native --bins --target aarch64-unknown-none --target-dir target/ans-next/build
cargo build --manifest-path dross/Cargo.toml -p nvmed --example ans-layout --target aarch64-apple-darwin --target-dir target/ans-next/build
python3 dross/user/nvmed/test-ans-inventory.py --validator target/ans-next/build/aarch64-apple-darwin/debug/examples/ans-layout --out target/ans-next/fixtures
python3 -B dross/aarch64/apple/test-ans-inventory.py
python3 -B -m unittest discover -s dross/aarch64/apple -p test_dcp_native_capture.py
OWN_WIRE_VENV/bin/python -B dross/aarch64/apple/check_dcp_transport_wire.py --m1n1 OWN_PINNED_M1N1_SOURCE
```

AArch64 kernel cargo-check additionally uses `DROSS_A64_INIT` pointing at a
task-owned one-byte compile-only fixture, not a bootable image. Exact commands,
outputs, source hashes and pinned DTB inputs are in primary
`results/apple-m2/20261110-preflight/internal-ssd/next-inventory/`.

## Pinned implementation references

- [apple.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/nvme/host/apple.c): SHA-256 `3ded028b0b091a545c48560d0b3310c5871adc305c9680e77a9a49f2cf0b4c45`.
- [m1n1-nvme.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/nvme.c): SHA-256 `a6c7d75b0d2699c11df5d23ceb1282d9e0b497f2d6c825eb24e90961b975349d`.
- [sart.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/sart.c): SHA-256 `6cbf5c48e4843aac8915923124a8b78e6d885f20698ddeefdc52dcfac766444a`.
- [t8112.dtsi](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112.dtsi): SHA-256 `3381bd11d9da9c7bb3ee6e26cd5758c627ffb3c5809da38ad265ddb888d5b3cd`.
- [mailbox.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/mailbox.c): SHA-256 `7118665416413db24701ba5aad9ed124756d39b5ba24c1b5e0f9221928266482`.
- [t8112-pmgr.dtsi](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-pmgr.dtsi): SHA-256 `c5b1b0e75c72dcf56260a9bb25892be06a8d2942788554181161be5add4f6069`.
- [proxy.py](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/proxy.py): SHA-256 `14bccbdd4ea02acb45838ad5d19ab81af0aedab577f2c66e35dbafa5be6b486e`.
