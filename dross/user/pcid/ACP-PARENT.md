# Fixed cold ACP parent receipt

Native135 accepted the cold parent receipts in the bounded observation below.
This provider operation itself supplies no ACP BAR access, command preparation,
bridge lease or power authority. Existing deck-acpcheck/native130 and its ELF stay
unchanged. This isolated branch starts at663fcfa and does not include the
unaccepted storage-D3 provider from132;132's storage/ENTER phase remains unknown.

Native135 ran exact provider e946486f with the separate fixture f9d3e5f. All four
initial cold graphics checks passed, then APR phases1..4 returned fresh positive
same-nonce/sequence-correlated replies with 22 stable parent fields, Running/
epoch0/saved0, fixed path0041→0405 and BAR80380000/40000. The fixture's two
COMMAND16 preparations and one1428 read completed with raw 0. Root independently
ordered parent3.end≤read-before≤read-after≤parent4.start and observed the retained
keeper. Root verified normal Stock return with BootCurrent0000 and no BootNext without resetting it.
There was no separate post-probe Vulkan or bulk Ethernet test. Evidence:
results/deck-20261104/boot135/{diagnostic-result.json,native-ACP-status-proof-log.txt}.
These receipts prove sampled cold configuration/ancestry only; raw 0 is a
power FSM value and supplies no engine-idle, clock-owner, ACP park, D3 or S3
authority. The runtime source/ELFs remain exact 56e278a/frozen2; this update is
docs only.

`acp_parent::Observer::route` is wired before the normal PCI request decoder on
the **same current0405 owner's client channel**. Ordinary requests and PPM1 do
not match its APR1 discriminator and keep their existing handlers. There is no
new public PCI opcode, SDK method, bootstrap key, init directive or kernel API.

The new read-only Host exposes only clock and config-read methods. Native calls
the existing Pcid::read ECAM helper; its logical byte/word fields are extracted
from aligned32-bit loads. No BAR or MSI-X table access, write, OPEN/RELEASE,
IRQ/Domain/IOMMU method, bridge lease or power operation is reachable through
this Host. Rejected request attachment aliases are closed by native dispatch;
the provider's original owned resource handles and metadata are not changed.

## Authority and limits

The actual provider Function0405 must belong to the requesting client with no
Domain or IRQ handles. Its retained Info and live config must qualify
1022:15e2/rev50/class048000/rawheader80/subsystem1e44:1776, assigned32-bit
non-prefetch BAR0/40000 and no other BAR resources. The fixed leaf cap headers,
PMCSR0008, disabled MSI0080, status0010 and no pending/error/training guards are
checked before and after each sample. No client-supplied owner, BAR address,
capability offset, BDF/range or generation field exists.

Provider state must be Running with suspend epoch0 and saved count0. A completed
global cycle's Running/count0 is insufficient if epoch is nonzero. A retained
storage cycle's Running is also insufficient. Refusal poisons only this ACP
observer session; it never changes global PCI power state or another client.

This is trusted cold-fixture authority, not authenticated executable identity.
There is no invented lease/topology generation. The fixture must retain a quiet
duplicate of the same actual endpoint before OPEN, preventing EOF-driven owner
release, and must exclude explicit RELEASE/re-OPEN, Domain/IRQ operations, PM
coordinators and ancestor mutations. The one observer remains bound to that
client/nonce and first sampled path; a different later owner cannot restart it.
Generic unowned CONFIG_READ stays forbidden. Normal owned endpoint EOF cleanup
is unchanged; the trusted fixture's quiet duplicate prevents entering it.

The receipt is a bounded configuration sample from PCID's enumerated bridge
roster, not a rescan or atomic lifetime pin. It does not detect arbitrary new
hidden functions and cannot stop asynchronous firmware changes after a reply.
No PCI-D0 result establishes ACP's independently controlled clocks or authorizes
an internal register load. The separate conditional PGFSM plan and its source/
image/hardware approval remain necessary.

## Wire and four fresh phases

Request32 bytes (all LE): APR1 at0, u32phase at4, u64nonzero nonce at8,
u64sequence at16, eight reserved zero bytes at24. No attached handles.
The only phases are1 before command preparation,2 after exact0400 readback,
3 after exact0402 readback/before the one proposed internal read,4 after that
sample. The leaf command word must be respectively0000/0400/0402/0402.
Sequence must equal phase and advance exactly1,2,3,4 with one unchanged nonce.
This receipt code performs none of those writes or the proposed load.

Each accepted phase takes a **fresh** sample; there is no cached-success replay.
Replay, wrong ordering/nonce, malformed framing, handles, state/guard/clock
failure, or undeliverable reply permanently refuses later ACP observer requests
on that session. They do not suppress normal PCI client service. Native response
publication failure calls the same memory-only local failure hook.

APA1 reply272 bytes:

| Offset | Field |
| --- | --- |
|0/4|magic APA1|
|4/4,8/8,16/8|echo phase,nonce,sequence|
|24/4|signed status0 or negative acp_parent::Error|
|28/2,30/2|fault BDF/offset;ffff/0 on success|
|32/8,40/8|sample start/end monotonic nanoseconds|
|48/8|actual provider suspend epoch (success0)|
|56/8,64/8,72/4|retained assigned BAR0 start/size/flags|
|76/2,78/2|fixed parent0041/leaf0405|
|80/1,81/1,82/2|MCFG first/last bus, enumerated bridge count|
|84/2|fixed parent field count22|
|86/1|provider0 Running or1 non-Running|
|87/1|reserved0|
|88/4|provider saved-function count (success0)|
|92/4|reserved0|
|96/88,184/88|first/last u32 fields in the fixed READS order|

Strict Reply::decode checks length/zero handles/magic/known error/status shape,
reserved bytes, fixed targets and field count. Positive replies also undergo
the same parent/schema/window validation and success metadata checks as the
provider, then accepts(request) supplies exact correlation. Consumers must use
both and preserve their own leaf/config and deadline checks. A lost reply never
authorizes a later stage. One request may be outstanding; no retries/late-channel
reuse are implied.

## Exact parent and routing checks

0041/00:08.1 is fixed1022:1648/rev00/class060400/rawheader81, bridge SSVID
1022:1648, PM50→PCIe58→MSIa0→SSVIDc0→0. The fixed headers/version/PM capability
are qualified before payload reads; no unknown pointer is followed.

Logical READS, in wire order:

```
000/4 008/4 00e/1 004/2 006/2 034/1
050/2 058/2 0a0/2 0c0/2 0c4/4
052/2 054/2 05a/2 062/2 064/4
068/2 06a/2 018/4 020/4 01e/2 03e/2
```

Require D0,MSE, root route00→04..04, no secondary reset/link-disable/retrain/
training/transaction-pending or known primary/secondary/PCIe error indication.
The qualified root port must advertise DLL-active reporting with DLLLA set,
known nonzero negotiated speed/width within its advertised maximum. Parent
BME/I/O/IRQ state is preserved; BME need not be0 on this shared live bridge.

All retained type1 bridge-roster entries (at most32) receive only standard
ID/class/rawheader/18 bus-routing reads. Require matching cached identity/class,
valid type1 header, bounded primary/secondary/subordinate and exactly0041 as the
sole enumerated route covering bus4. Hidden/changed enumerated entries and
overlapping/renumbered routes refuse. No generic minimum-span parent chooser,
dynamic vendor scan, BAR probe, or new bridge ownership is used.

Decode the ordinary memory window from20/dword with both type nibbles0:
base=(low16&fff0)<<16; end=((high16&fff0)<<16)|fffff. The whole current assigned
BAR interval must fit without overflow, disablement or gap. A prefetch window
does not substitute for this fixed non-prefetch BAR. Do not use a historical
address as live proof. The actual boot70 schema's80000000..803fffff window covers
native130's80380000..803bffff BAR, but every request reads the live fields.

Each sample re-reads leaf guards, all parent fields and retained-roster routing
at both boundaries. Differences refuse. All later phases also match the first
phase's parent fields, route roster and assignment. This remains sampled proof:
PCID's own event loop is serialized, while firmware is not locked by a receipt.

The provider sampling budget is a fixed500ms of monotonic time inside the
consumer's at-most1s RPC and shared5s experiment budget. Before/after every
config load it checks deadline and clock regression; deadline overflow refuses.
The bound cannot cancel a CPU load stalled in a nonresponsive configuration
target. There are no arbitrary waits or retries.

## Provenance and validation

`src/acp_parent/stock0041-config.bin` is the existing cached boot70 fixture from
results/deck-20261104/framebuffer-io-1/proof/captured-boot70/0041.bin, SHA256
b0377444edd1a93314c385fe62fb62e8ecec530be03c99696a2faef05bec7696.
It supplies a schema/CPU oracle, not fresh hardware authority. Tests pair it with
the unchanged deck-acpcheck Stock0405 fixture and the same native-routed policy,
Host interface, request encoder and response decoder. Runtime-free metadata is
copied from native Function.Info; no additional dependency/feature is added.

Pinned Linux5619b098e2fbf3a23bf13d91897056a1fe238c6d:
include/uapi/linux/pci_regs.h defines standard masks/widths; drivers/pci/probe.c
pci_read_bridge_mmio supplies ordinary-window arithmetic. Existing source plan:
results/deck-20261104/acp-pgfsm-observe-plan-1/PLAN.md. The preceding source-only
permission/alternative audit is in target/acp-parent-pci-audit-1 of the isolated
storage-leaf-d3 worktree; this implementation adopts root's narrower cold
epoch0/retained-endpoint contract and no general generation claim.

48 PCID CPU tests pass: the existing32 plus16 read-only observer/codec cases.
Coverage includes native discriminator fallthrough, exact four phases, current
owner and noDomain/noIRQ, cold admission, frame/handle/nonce/sequence/replay,
leaf/cap/BAR/parent/D0/IRQ/error/link/window guards, existing-roster ambiguity and
change, critical first/last and cross-phase change, lost reply publication,
deadline/clock wrap/regression and malformed positive receipts. The read-only
Host has no write/BAR/table/lease method to call. Existing PPM1 tests retain the
real IOMMU-ready requirement.

The successor also latches an existing same-client observer on any early owner,
Domain or IRQ refusal. Restoring metadata afterward cannot resume that session
or cause another Host read. Unrelated-client refusals do not poison the genuine
owner. The initial47-test source/ELF freeze remains unchanged.

If later merged with the independently implemented local storage-leaf trial,
its native cold-context adapter must additionally refuse any active local leaf
reservation: that separate trial intentionally leaves global Running/epoch0/
count0 unchanged. No leaf API is invented on this independent source branch;
the first ACP and leaf images remain separate.

Commands (from dross/, reusing isolated targets):

```
cargo test -p pcid --lib --offline --locked --target-dir /Users/fairfieldt/dev/dross-deck-storage-d3/target/storage-d3-host
cargo build -p pcid --bin pcid --release --target x86_64-unknown-none --offline --locked --target-dir /Users/fairfieldt/dev/dross-deck-storage-d3/target/storage-d3-native
```

The native provider builds successfully; physical acceptance is limited to135's
cold receipt/one-status observation described above.
Source, exact ELF and logs are frozen separately for review. Kernel/init,
existing generic PCI operations, power.rs, SDK and ACP fixture are unchanged.
