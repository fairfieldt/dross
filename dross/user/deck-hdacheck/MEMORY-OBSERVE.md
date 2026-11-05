# Cold HDA memory-decode observer

The separate `deck-hda-mmio-observe` binary performs at most two explicit PCI
command-word stores, then read-only controller observation. It is not the
original read-only9338/image122 fixture. Those revision2 artifacts remain
immutable. Native126 accepted the bounded command0400/0402 readbacks and
READ-only GCTL0/WAKEEN0/STATESTS0/GCTL0 observations after all four cold
graphics checks. This is cold-state diagnostic evidence, not an inactivity
or power-readiness acknowledgement. The binary is not a canonical default.

No full HDA initialization, codec/engine/interrupt-controller/reset operation,
DMA/IRQ allocation, PMCSR write, PCI D3 or S3 authority is implemented. No
inactivity or pending-DMA-drain proof is claimed. In particular, observing
CRST0 or a set of familiar zero controls cannot replace a reviewed power owner.

A cold diagnostic image launches the exact separate module as a long-lived
native service on CPU0, with init's automatic private PCI connection:

```
native deck-hda-mmio-observe %cpu=0
```

There is no CLI write register/value, bootstrap ready/control/System capability
or `native-check` invocation. Schedule the one-shot
cold scan after the normal initial graphics checks and before any supplier
GPU/PCI/ACPI PM change. No concurrent PM or process termination is allowed;
retain the process/PCI server until planned full reset.

The existing exact0401/1002:1640/rev00/class040300/subsystem1e44:1776/raw80
identity, unchanged32-bit nonprefetchable16KiB BAR0 and strict known
nonoverlapping capability checks are reused. Full cap headers/offsets,
PMC/PCIe/MSI layout bits and vendor payload are retained and compared across
fresh captures, along with current command, PMCSR, PCI status, MSI control,
PCIe device status and link status.

Two initial fresh captures must agree. Require command exactly0000 or0400,
D0, PME_Enable/PME_Status0, MSI Enable0, no MSI-X or unknown standard-cap shape,
no pending INTx or PCI parity/SERR/abort flags, PCIe TransactionsPending0,
PCIe error flags0 and no link training. InitialBME1 is refused; the fixture
does not clear it to manufacture eligibility. An existingMSE1 belongs to the
original nonmutating observer, not this narrow mutation candidate.

From command0000, the first store is naturally aligned config04/width2/value0400:
mask this function's INTx while MSE/BME remain0. It is skipped if already0400.
After exact readback and repeated fresh guards, config04/width2/value0402
enables only MSE, retaining INTxDisable1/BME0. Guard captures occur again after
phase logging and immediately before each store, as well as after each reply.
No writes to controller MMIO, codec, PMCSR, BARs, MSI/MSI-X, ports or IRQ
routing occur. Native transport separately enforces literal0401/04/width2/
0400-or0402 and a maximum of two attempts. Its write acknowledgement must be
exactly16 zero bytes without handles; actual config readback is still required.
The server's existing CONFIG_WRITE path uses true16-bit ECAM stores and
refuses public mutation outside PPM Running. Adjacent W1C PCI status is not
replayed or cleared.

Only after successful guards/readbacks does the observer map BAR0 VM READ.
Every map/MMIO access is wrapped by another complete fresh PCI qualification,
including exactCommand0402, BME0, INTxDisable1 and MSIoff. GCTL is the first
MMIO read. CRST0 limits reads to GCTL/WAKEEN/STATESTS and a GCTL recheck;
reset-default register values are not read as live-engine evidence. CRST1
uses the existing bounded version/count/standard-control scan; unknown
auxiliary engines still refuse completion. RUN/enables and raw wake/status
values are reported without modification or an inactivity verdict.

A single5s monotonic deadline covers qualification, optional stores, readbacks,
and the entire snapshot. The internal scanner receives that same deadline;
it is not restarted after MSE enable. Every operation checks the budget, and
a current1s PCI reply may complete past it. Expiry prevents later operations
or a successful completion. LIST and OPEN have one separate1s reply bound
each before the scan. Logging/scheduling are outside a device reply bound;
phase logs are followed by fresh guards/deadline checks before dispatch.

The exact endpoint is duplicated before OPEN. After any uncertain write,
transport error, failed readback, drift or timeout, all mutation/MMIO traffic
stops permanently. A timed-out store may have executed. The quiet endpoint,
lease and memory handle/mapping are retained; there is no retry or command0
cleanup that could reenable INTx. Even successful completion seals further
device traffic and retains ownership until full reset. The fixture performs
no Drop/EOF cleanup or deliberate exit. External process death would close
its handles and invoke pcid's normal EOF cleanup; that is not a validated
recovery path and violates the test's keep-alive contract. Pre-claim
bootstrap/dup failures may exit; every path after endpoint retention instead
enters the retention loop.

Logs use `deck-hda-mmio-observe`, with an explicit configuration-mutation
claim, planned CONFIG_WRITE phase and value, confirmed captured facts,
read-only BAR mapping, GCTL/register observations and terminal
`config-mutation cold snapshot` or `mutation/observation refused`, followed by
retention. Planned/elapsed timing is not an acknowledged transition. There
is no ready/PPM acknowledgement or kernel PM invocation.

Primary source context and the accepted source-only design are archived at
results/deck-20261104/{hda-retained-owner-audit-1,hda-mse-observation-plan-1}.
Linux's initialized `pcim_enable_device`/HDA MSI/master lifecycle is broader
and is not copied: this candidate uses only the narrow PCI command-bit
semantics. Source references are in the plan. Native122 established D0 and
command0, then correctly refused before mapping; it did not establish the
MSI/pending/controller state required by this candidate.

Validation from `dross/`:

```
cargo test -p deck-hdacheck --target-dir target/deck-hda-candidate-host
cargo clippy -p deck-hdacheck --lib --tests --no-deps --target-dir target/deck-hda-candidate-host -- -D warnings
cargo clippy -p deck-hdacheck --bin deck-hda-mmio-observe --features native --target x86_64-unknown-none --no-deps --target-dir target/deck-hda-candidate-native -- -D warnings
cargo build -p deck-hdacheck --bin deck-hda-mmio-observe --features native --release --target x86_64-unknown-none --target-dir target/deck-hda-candidate-native
```

The22 candidate tests exercise the actual sequence with injected write/reply/
readback faults, state changes, shared-deadline expiry, per-MMIO guards and
one-way stopping. They include the same native command allowlist/ACK parser
and actual pcid subword store on CPU RAM, preserving adjacent status. The
original14 read-only scan regressions also pass. These tests do not establish
hardware readback behavior or controller inactivity.

Native126's source/ELF and image are frozen under
results/deck-20261104/{hda-mse-observer-1,hda-mse-observation-image-126-1,boot126}.
Its sequence completed in about16ms, including checked command0→0400→0402,
with D0, MSIoff, BMEoff and INTx masked. No controller/reset/codec write or
readiness authority was added. The separate retained owner and its accepted
D0 NoWrite NoHold lifecycle are documented in RETAINED-OWNER.md.
