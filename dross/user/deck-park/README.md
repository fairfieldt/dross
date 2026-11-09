# Deck firmware storage park owner

`deck-park` stops the two firmware-owned storage controllers observed in
`results/deck-20261104/boot76/native-latest-log.txt`, then keeps their PCI leases
and BAR mappings alive. It never submits storage commands, reads media, creates
queues, allocates a DMA domain or IRQ, or restarts a controller. Native boot83
passed complete quiesce/interrupt/BME proofs for both controllers and retained
their owners. Evidence is `results/deck-20261104/boot83/native-latest-log.txt`.
Actual platform S3/restore and ISA shutdown remain outside this acceptance.

Supported inventory is deliberately exact:

| Function | Identity/class | Required BAR layout |
| --- | --- | --- |
| `01:00.0` NVMe | `2646:500d`, `010802` | memory BAR0,16KiB |
| `02:00.0` SDHCI | `1217:8621`, `080501` | memory BAR0,4KiB; BAR1,2KiB; one slot at BAR0 |

Addresses come from pcid, never fixed physical constants. Both inventory rows
must match before any function is opened. Identity, header, power state,
capability layout and memory decoding are checked before controller writes.
Unknown identities/layouts refuse. BAR1 vendor registers remain untouched.

For NVMe, a running controller receives normal shutdown notification, with a
5-second deadline for `CSTS.SHST=complete`. An existing shutdown is also allowed
to finish, including when firmware has already cleared `CC.EN`. Timeout never
falls back to forced reset. Only after normal shutdown completes does the owner
clear `CC.EN`, requiring posted readback and `CSTS.RDY=0` within2 seconds. An
already-disabled, ready-zero controller is never enabled. Fatal/inconsistent
states refuse. No firmware queue address, doorbell or data register is accessed.
This protects against interrupting the controller's cache flush; it does not
provide filesystem/storage services or validate earlier firmware I/O.

For SDHCI, command/data inhibit, DAT-line-active, read/write activity and powered
card DAT0 busy must all become idle within1 second. Active/busy cards are never
reset. Interrupt and wake sources are masked and checked. `RESET_ALL` must clear
within100ms, leaving SD bus power, internal/card clocks, data engines and
interrupt enables off. Only observed defined W1C interrupt status is cleared;
reserved status refuses. Version4.00 is qualified only for a legacy-mode slot:
host2 zero, SDMA or 32-bit ADMA2 selected, card-detect test off, no UHS2/ADMA3/VDD2/HS400
capability or CQE interrupt state. Either the slot is empty and unpowered, or (as firmware
leaves the Deck's slot with a card in) a powered card is idle right now: no command or data
inhibit, no transfer, DAT0 high. Anything in flight refuses without a write; no card
command is ever sent, so the card's contents are untouched. The reset and final pre-BME checks also require that mode
remain inactive. Later versions and extended engine modes are unsupported.

After engine-stop proof, PCI INTx is masked, MSI/MSI-X are disabled by pcid and
read back. NVMe `INTMS` is not accessed: PCI delivery control plus the
controller-stop proof provides the required interrupt/DMA boundary. Success
records the actual command/MSI/MSI-X control words; failed checks log the exact
register, mask, expected and actual values. A final engine-stop proof precedes
the BME clear and
exact command readback. Other command bits remain unchanged. Any error stops the
sequence and retains all acquired owners. The owner remains idle and retains
capabilities during the coordinated suspend boundary; no resume/re-enable
operation exists. Retention across actual platform S3 is not yet accepted.

`00:14.3` AMD `1022:790e` ISA remains untouched and is reported as unsupported.
An i8237 all-channel mask does not establish that this AMD bridge has no other
DMA path. It is a strict S3 preflight blocker until its engine shutdown has
primary-source justification and verified readbacks. Storage readiness does
not assert whole-platform readiness.

## Launch and private readiness

Load the ELF as `deck-park` and let init supply its usual private `pci` connection:

```text
channel storage-ready
native deck-park @storage-ready=ready
require storage-ready 12000 6465636b2d7061726b2073746f726167652d72656164790a
```

The exact successful acknowledgement is `deck-park storage-ready\n` (24 bytes).
It is sent only when both storage functions are inactive with BME off. Failure
sends no success acknowledgement, logs the failing step and remains alive.
Do not use `native-check`: this owner deliberately never exits. Launch it before
PCI Freeze and keep it alive until reset. The pcid private `PPM1` interface and
system suspend coordinator are separate; this owner never invokes either.

An optional separate channel supplied as bootstrap `park` accepts the exact
8-byte request `DPK1GET\n`, without handles, and returns cached32-byte health:

| Bytes | Meaning |
| --- | --- |
|0..4|`DPK1`|
|4..6|version1, LE u16|
|6..8|length32, LE u16|
|8..12|successfully parked mask, LE u32: NVMe1, SD2|
|12..16|failed/not-parked storage mask, LE u32|
|16..20|unsupported mask, LE u32: ISA4 always|
|20..24|error enum code, LE u32; zero means storage proof passed|
|24..32|completion time since boot in microseconds, LE u64|

Health performs no PCI/MMIO reads, including during Frozen/Restored. There is no
resume, thaw, release or verification command. A closed/malformed control peer
never releases devices. The process retains one unused duplicate of the same
PCI endpoint so SDK timeout cannot cause owner EOF and pcid's fallback BME
clear. After timeout the active SDK copy is quarantined; the quiet twin is never
used for I/O. Process termination/reset remains outside this retention guarantee.

## CPU validation

From `dross/`:

```sh
cargo test -p deck-park --target-dir ../target/deck-park
cargo build -p deck-park --release --features native \
  --target x86_64-unknown-none --target-dir ../target/deck-park
```

Twenty-five host tests cover shutdown/reset ordering, timeouts, already-disabled
but flushing controllers, busy cards/engines, malformed capabilities, unknown
identities/layouts, interrupt/readback failures, post-IRQ engine reactivation,
exact failure diagnostics, BME clear rejection, reserved W1C protection, command
bit preservation, qualified4.00 mode/refusal and cached private health. Native cross-compilation passes.
These are CPU results, not hardware acceptance.

## Accepted native quiesce

Frozen `storage-07ed1a12` passed on the physical LCD Deck in boot83:

- NVMe: normal shutdown `CC=00464001`, `CSTS=9`, then disable
  `CC=00460000`, `CSTS=0`. Checked command`0406→0402`, MSI control`0186`
  (enable clear) and MSI-X control`0008` (enable clear). Elapsed23903us.
- SD: version`0603`, caps`25f8c8bf/00002077`, empty present-state`01f80000`,
  power0, clock2 (stable status only), reset0, host/host2 zero. Idle/reset and
  zero interrupt enables passed, then command`0406→0402` and MSI control`0180`
  (enable clear). Elapsed15187us.
- Both functions stayed owned/inactive, `storage-ready` was accepted, and
  cached health reported parked3, failed0, unsupported4, error0. ISA stayed
  untouched. No storage queue, data command or media access occurred.

Exact binary SHA256:
`07ed1a1231f40b14ea99005746e0cf4b7724ecd8ea8c434109dbfa0cb18e0b5b`.
Source archive SHA256:
`17f315316a922fcec5ff8915413c4499892961810128f132654699ef568ee0b7`.
Proof is at `results/deck-20261104/boot83/native-latest-log.txt`, lines235–256.
This run did not enter S3 and does not accept PCI restore, card-present v4
parking, ISA quiesce or a storage data driver.

Earlier boot78 verified NVMe shutdown but stopped at an unlocalized extra
interrupt readback. The unnecessary INTMS expectation was removed entirely,
with no guessed valid-bit mask. Boots81/82 then passed NVMe and refused the
unqualified SD4.00 version before controller writes. The final qualified case
uses primary Linux register-mode/part-driver justification and the same
engine/reset/interrupt/BME proofs.
