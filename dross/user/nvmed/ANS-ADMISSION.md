# Dormant ANS2 inherited observation admission

This supersedes the five-page, version-1 probe description in ANS-INHERITED.md.
No device, proxy, port or lease was opened. No current-state observation is
claimed. The kernel producer remains uncalled, init has no route or activation
switch, and no production custody/clock guard server exists.

## Historical technical qualification

Root permitted exactly one private filtered native57 JSON input. It describes a
stable historical m1n1 ADT, not a current-state record or prepared-FDT receipt.
`ans_qualify_filtered.py` reads at most 32 KiB, admits only the six specified
technical node paths and property keys, rejects unknown/private properties,
validates little-endian cell widths/phandles/IRQs and translates only the selected
register roles through bounded arm-io ranges. Overlapping ranges with the same
translation are valid in this real ADT; conflicting translations and crossing
extents are rejected. Unselected PMGR/ANS registers stay inert and unexamined.
There is no memory, MMIO or proxy interface in this qualifier.

Pinned m1n1 `adt.py` uses little-endian 64-bit address/size cells for this bus;
`get_reg` applies parent `ranges`. `asc.c` uses ANS reg[0] as CPU base and adds
0x8000 for mailbox; `nvme.c` uses reg[3] for M1–M3 without `nvme-secure-bar`.
The historical input has no secure-bar property. Translated roles agree with
Linux067c T8112 while the overall windows differ:

| Role | Translated base | Historical ADT span | Canonical Linux span |
| --- | --- | --- | --- |
| NVMe, ANS reg[3] | 0x27bcc0000 | 0x60000 | 0x40000 |
| ASC CPU, ANS reg[0] | 0x277400000 | 0x6c000 | 0x4000 |
| ASC mailbox subview | 0x277408000 | inside reg[0] | 0x4000 |
| SART reg[0] | 0x27bc50000 | 0xc000 | 0x10000 |
| PMGR reg[0] | 0x23b700000 | 0xcc000 | 0x14000 |
| AIC reg[0] | 0x23b0c0000 | 0x20000 | 0x8000 + event subview |

Only each proposed 4 KiB page's intersection is qualified; neither full span
is silently substituted for the other. Mailbox is recognized but never granted.
ADT interrupts `[718,717,720,719,724]` must not be assigned Linux names by index;
the canonical FDT supplies mailbox naming and NVMe IRQ724. No IRQ is granted.

Root explicitly authorized the canonical J413 DTB, SHA-256
`b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577`.
It was manually hash-checked and copied into this task's cache BEFORE any script
used it. Scripts use only that own-cache copy. The filtered derived descriptor
is 0600 under the task's private 0700 directory; it says power/clock state
unobserved, custody unestablished and same-boot binding absent. Public evidence
contains commands/hashes and fixed result labels, no raw private snapshot.

The identifiers gate125 and clock IDs333/332/334 do not supply live clock state.
The filter omits PMGR `devices`/`ps-regs` tables, so no ADT gate-to-register mapping
is inferred from the integer125. Linux's named PMGR closure is independently
source-qualified; this does not establish the state of additional clock writers.

## Source-qualified read set

The capsule now has four page roles: `control`, `boot`, `asc`, `sart`.
NVMMU, queue-address, AQA and VS reads have been removed from this first packet.
Only these control reads remain:

| Page | Offset | Primary read use |
| --- | --- | --- |
| control | 0x0 and 0x4 | Linux apple.c reads CAP with readq |
| control | 0x1c | Linux/m1n1 CSTS reads |
| boot | 0x300 (controller 0x1300) | Linux boot-status polling |
| asc | 0x44 | Linux/m1n1 CPU_CONTROL reads |
| sart | 0x00..0x3c, 0x40..0x7c, 0x80..0xbc | Linux SARTv3 get_entry config/address/size |

`allowed` is shared by the model and actual native adapter. There are 53 allowed
word offsets and exactly two passes (106 register reads), with no polling loop.
Neither disputed NVMMU status offset, invalidation, mailbox/FIFO/control/ACK,
CQ memory, doorbells or inherited pointer payload is read. All observations
still return `InheritedUnknown`, including disabled/empty-looking state. A
software deadline cannot bound a nonreturning hardware transaction; Root's
accessibility/watchdog review remains essential before opt-in.

## Guard and capsule contract

Version2 rejects old five-page capsules and requires four exact physical RO
resource caps plus a `guard` IPC cap. The latter is READ|WRITE|WAIT|TRANSFER,
without DUPLICATE, and must be delivered by the trusted broker. OBJECT_INFO
shape alone does not authenticate a server. Init/broker routing is deliberately
absent until the actual custodian and source review exist.

The twelve metadata keys are profile/version, boot/custody epochs, and four
big-endian digest words each for the actual final FDT and ADT. Missing, duplicate,
legacy or malformed lanes are rejected; integers/digests are binding data, not
an authorization or a claim of readiness. The kernel producer hashes the exact
bounded FDT bytes with the existing sha2 crate, rejects trailing bytes and
validates the full five-domain source closure. `/chosen` must carry
`dross,ans-boot-epoch` (one big-endian u64) and `dross,ans-adt-sha256` (32 bytes).
The source-qualified canonical DTB has no such handoff and fails this bound path.
These tags must come from reviewed same-boot handoff work; this patch does not
create them, call prepare or attest a prepared pointer.

The guard request is 104 bytes: little-endian u64 magic, sequence, deadline-ms,
boot, custody, FDT[4], ADT[4]. Reply is 168 bytes: magic, sequence, observed-ms,
expires-ms, clock-scope, actual owner epoch, the same ten binding words, then
five u64-encoded raw PMGR words. All five power words must fit u32. The closure
order is pcie_ref@198, imx@1a8, apcie@348, ans@428, apcie_st@450. Parent links
are checked against Linux067c, not guessed from numeric ADT IDs.

For each guard check, actual/target nibbles must both be ACTIVE (0xf), with
RESET31, AUTO_ENABLE28, PARENT_OFF11 and DEV_DISABLE10 clear. Pinned m1n1
`pmgr.c` defines these bits. Sticky WAS_CLKGATED9/WAS_PWRGATED8 are observed
without writing/clearing them; the complete five-word baseline must remain identical across guard replies. An active PMGR word does NOT prove all clocks
or buses are safe. The guard server may issue clock-scope0x067c8112 ONLY after
reviewing all relevant clock dependencies and holding real exclusion over
PMGR/reset plus the clock-ID writers. The filtered snapshot cannot establish
that. There is currently no server entitled to issue it.

The same Gate instance covers native pre-map checks, the four map preparations,
every register access and the terminal check: no sequence reset or renewed
100 ms budget between stages. Replies must have matching source/custody epochs,
FDT/ADT hashes, fresh monotonic timestamps, strict request sequence and expiry
within the single deadline. Missing guard, stale evidence, lost custody, unknown
clock scope, inactive/transitional power, short replies, channel handles or
peer closure stop the path before its next device read. Guard IPC waits are
at most 2 ms and also bounded by the overall 100 ms deadline. There is no retry.

The kernel producer also requires this Source contract before delegating any
RO page; no Source implementation is registered in the kernel. It cannot fall
back to an FDT-only grant. Its metadata is staged for a future broker route,
which must add the authentic exclusive guard endpoint. The existing init and
boot paths call neither the producer nor this program.

This is a contract/client/checker increment, not a completed custody authority.
No snapshot can replace kernel-backed writer exclusion. The broker must retain
custody across the CPU's check-to-read interval, client/peer loss, timeout and
probe exit; it must not restore clock/reset mutation while a read could still
be in flight. Guard identity/epoch publication and close ordering require review
with actual owner/handle hooks. These model tests do not establish DMA safety.

## Exact next Root packet prerequisites

Before source review authorizes any opt-in, Root needs:

1. Same-boot kernel/source identity and a kernel/loader-owned boot generation;
   exact final-FDT bytes/hash and the ADT bytes/hash actually consumed in that
   handoff; verified same-session prepared-result pointer provenance if such a
   pointer is involved. Historical native57 or a static canonical DTB cannot
   supply this. Keep any prepared FDT receipt separate from the ADT record.
2. A freshly qualified bounded technical role record matching the four page
   intersections and complete FDT power-parent closure. Reuse the historical
   input only for offline source/address comparison, never live-state admission.
3. Source-qualified clock/gate ownership coverage for IDs333/332/334 and gate125,
   or a reviewed equivalent Linux PMGR dependency proof. Missing PMGR device/
   ps-reg tables may be supplied as a narrowly filtered technical record; do not
   scan private dumps or infer a register from the ID alone.
4. Actual kernel-backed exclusive custody of every ANS/ASC/firmware, SART/NVMMU,
   reset, PMGR and clock writer, including aliases and peer-close/exit paths.
   A reviewed server must implement Source, authenticate the guard endpoint and
   hold that custody through the entire read window. Merely matching a profile
   number or returning a client-created Snapshot is insufficient.
5. Fresh under-custody raw power/clock observations, no reset/disable/auto race,
   proof that these inherited read locations are accessible, and a reviewed
   watchdog/recovery plan. Any prerequisite failure produces a refusal packet;
   do not start ANS, power/reset it, consume firmware messages or repair state.
6. A source-reviewed atomic broker route for version2's four RO caps, exact
   binding and exclusive guard endpoint, with real RW-map rejection and bounded
   failure/close traces. Then request one bounded read-only observation run.

No Identify, command/TCB publication, firmware buffer adoption, SART/NVMMU store
or reclaim is part of that physical packet. Dedicated dross filesystem planning
and the separate partition-layout review still preserve macOS and Recovery.

## Pinned source evidence

- [adt.py](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/adt.py): SHA-256 `c5afaa78c0181c127056e33dc3b15510dc85721543b74791d8e7580de0195d77`.
- [kboot.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/kboot.c): SHA-256 `a50da548d43e690869c7ffea71b105bebd56f9d12e1b13c731a517f149393d78`.
- [pmgr.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/pmgr.c): SHA-256 `fc7e81f4b694fa0ee63c9395102ff00aace418faf1957e6a57b183ca163da816`.
- [asc.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/asc.c): SHA-256 `15168596b55ac0088cbea265750f97f89b44293a516882149b740c2d3f4c90b2`.
- [nvme.c](https://raw.githubusercontent.com/AsahiLinux/m1n1/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/nvme.c): SHA-256 `a6c7d75b0d2699c11df5d23ceb1282d9e0b497f2d6c825eb24e90961b975349d`.
- [apple.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/nvme/host/apple.c): SHA-256 `3ded028b0b091a545c48560d0b3310c5871adc305c9680e77a9a49f2cf0b4c45`.
- [pmgr.dtsi](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-pmgr.dtsi): SHA-256 `c5b1b0e75c72dcf56260a9bb25892be06a8d2942788554181161be5add4f6069`.
- [soc.dtsi](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112.dtsi): SHA-256 `3381bd11d9da9c7bb3ee6e26cd5758c627ffb3c5809da38ad265ddb888d5b3cd`.
- [sart.c](https://raw.githubusercontent.com/torvalds/linux/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/soc/apple/sart.c): SHA-256 `6cbf5c48e4843aac8915923124a8b78e6d885f20698ddeefdc52dcfac766444a`.

Commands, CPU logs and source hashes are retained in primary `results/apple-m2/20261110-preflight/internal-ssd/next-inventory/native57-admission/`. Private filtered descriptors are separate; no raw snapshot is copied to public evidence.
