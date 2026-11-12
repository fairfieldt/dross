# Internal DCP evidence capsule and next inventory gate

`dcp_capsule.py` prepares a private, snapshot-specific evidence proposal from
Root's filtered input and derived resource result. It grants no authority and
is not a boot/module/kernel/common-display ABI. The current consumer is Root's
offline source review. No driver or compositor consumes this capsule.

Only the two explicitly authorized technical JSON files were reviewed by this
task. No raw ADT, BootArgs, other private files, target or lease was accessed.
All tests use synthetic metadata. Source references and exact SHA-256s are in
`dcp-capsule-sources.json` for m1n1 cf37927d. They qualify a source-consumer
profile, not the running firmware/session or whether its initialization ran.

## Implemented source qualification

- `src/dcp.c::dcp_init` passes the configured internal DCP path to `asc_init`.
  `src/asc.c::asc_init` takes **reg[0]** as CPU base and uses **base+0x8000** as
  the mailbox layout base. CPU control is offset 0x44, four bytes. The highest
  mailbox receive word is mailbox offset 0x838, eight bytes, so the source
  envelope ends at reg-relative 0x8840. The selected reg[0] must translate
  uniquely and contain that entire envelope. Subregion descriptions have no
  I/O rights; they are not generic MMIO maps or permission to read any offset.
  The extra internal DCP tuple has no role justified by this consumer and
  stays unassigned. No display-pipe/framebuffer role is guessed for it.
- The internal configuration in `src/display.c` names DCP, dart-dcp and
  dart-disp0. `dcp_init` uses DCP DART **instance 0**, with a SID read as u32
  from its ordered first child, then initializes display DART instance 0 with
  SID 0. `src/dart.c::dart_init_adt` uses reg[instance] and selects layout from
  compatible (`dart,t8020`, `dart,t6000`, `dart,t8110`). Current evidence lacks
  these compatibles and mapper-child data. Therefore reg[0] is only a
  source-consumer description; type, SID, VM window and live tables stay
  unqualified. Display SID 0 is a cold-source policy, not observed live state.
  Extra DART tuples are not assigned a guessed role.
- `interrupt-parent` and `AAPL,phandle` are matched in the selected evidence
  graph. Missing/duplicate targets remain unresolved, with exact candidate
  paths. This is uniqueness **within selected nodes**, not proof of global
  ADT phandle uniqueness. Declared #interrupt-cells bounds specifier grouping;
  byte offsets and raw controller-local cells are retained privately.
  No number is converted to a generic IRQ/GIC tuple, AIC route or named ASC
  mailbox interrupt. The selected controller lacks compatible/version and
  capacity evidence, so controller profile and interrupt roles remain false.
  m1n1 ASC code polls; it does not supply named interrupt ordering. `aic.c`
  selects compatible and reads dynamic capabilities. This task does neither.
- `pmgr.c::pmgr_adt_find_devices` consumes **clock-gates** as u32 IDs;
  `pmgr.h` gives device bits 15:0 and die bits 31:28. The proposal preserves
  all other bits explicitly. It does not resolve a PS address or mode command.
  PMGR device records, parent closure, ID format and ps-regs/ps-groups links
  are absent. `power-gates` is not substituted for clock-gates; equal captured
  bytes do not establish equal semantics. `clock-ids` also stays opaque.

The capsule recomputes enrichment from selected bytes and requires the derived
result to match **every core field exactly**, including types, addresses,
range provenance, overlap audits and closed state. It also checks the input
file hash against the derived result. Stale/mismatched/tampered results,
wrong versions/boards, malformed references and attempted authority escalation
are rejected. A short or unresolved source-layout extent stays unresolved.
No source byte is normalized, discarded or overwritten.

## Backing and lifetime

The capsule contains no actual backing/session proof. It lists the pinned
T8112 carveout role requirements from kboot.c: 49 asc-firmware, 50 dcp_data,
57 region57, 94 region94, 95 region95, plus inherited VRAM/framebuffer,
iop-nub segments, DCP/DISP DART tables, RTKit/AFK transport buffers and
outstanding swap/callback backing. Root's prior counts alone do not establish
those extents, references or live custody. These are required evidence, not
permission to inspect backing payloads or page tables.

It is valid only as a description of the caller-claimed snapshot. Reset,
chainload, firmware replacement or mapping/owner transition invalidates any
live interpretation. A session receipt and active actor/callback ownership are
not attached. Unknown/expired state and owner loss retain uncertain backing;
there is no implicit reclaim or generic RTKit-ACK stop proof. Existing checked
RTKit/mailbox/memory abstractions remain the future implementation boundary;
no replacement transport framework or initialization sequence is added here.
`dcp_init`, DART/PMGR/AIC init and kboot preparation perform device actions and
are source references only, never passive probe recipes.

## Precise next Root gate: offline filtered sidecar, no new physical probe

First use the already saved stable native57 metadata and Root's existing
receipts. Root should produce a **new private technical sidecar for review**,
not add unrecognized fields to input schema 1. The present capsule does not
accept or act on the sidecar yet. Keep the whole sidecar bounded to 64 KiB;
report missing/over-budget evidence explicitly rather than truncate it.

1. For selected phandle references, provide a global ADT lookup match count
   and exact target path/ordinal, without unrelated node properties. For AIC,
   provide captured compatible bytes and `aic-iack-offset`, plus any present
   `extint-baseaddress`, `cap0-offset`, `maxnumirq-offset`; retain declared
   #interrupt-cells and raw DCP interrupt entries. Identify a pinned consumer
   proving interrupt **index roles** before naming them. Missing live capacity
   or routing evidence remains a blocker; do not read AIC MMIO to fill it here.
2. For dart-dcp and dart-disp0, provide compatible and vm-base bytes if present,
   and the ordered first-child identity/ordinal plus its raw reg/SID bytes.
   Preserve missing values; do not guess a SID or treat a mapper child reg as
   an MMIO address tuple. For the DCP ASC first child, provide the ordered
   iop-nub identity and only its technical segment-ranges already captured.
3. For each clock-gate ID, Root should filter the matching 48-byte PMGR device
   record and recursive parent closure, retaining original record ordinals/
   byte offsets. Include the first-two-id1 selection evidence for u8/u16 ID
   interpretation, and exact relevant ps-regs rows or the ps-groups fallback
   with presence evidence. Preserve unknown fields and names needed to qualify
   DISP0_CPU0 only. No full table dump or PMGR register read is needed here.
4. Supply only the previously decoded five carveout extents, inherited VRAM/
   BootArgs framebuffer facts and six segment records, each with raw-property
   location and caller-claimed snapshot identity. Keep DCP/DISP/piodma mapping
   distinctions and unresolved aliases. Do not copy firmware/table/pixel
   payloads. Attach Root's existing session/chainload/stability receipt by
   private reference/hash, and say which actor, if known, services firmware
   callbacks. If unknown, leave it unknown; do not consume a mailbox to learn it.

This gate can qualify more **inventory** using saved metadata. It cannot open
live FDT enrichment, mappings, IRQ registration, power, firmware/mailbox or
display ownership. Source/role and handoff review remains necessary afterwards.

## Root-only offline command and CPU checks

```
python3 -B dross/aarch64/apple/dcp_capsule.py --input PRIVATE_FILTERED_INPUT --resources PRIVATE_DERIVED_RESULT --private-out NEW_PRIVATE_DIRECTORY
```

A trusted private parent must exist. The tool creates 0700/0600 outputs and
preserves both input files byte-for-byte. Addresses, IDs and hashes stay in
the private capsule. stdout is fixed status/closed booleans only. Real input
and derived result paths are supplied by Root; no snapshot path is requested.

```
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/aarch64/apple -p test_dcp_capsule.py -v
python3 -B dross/aarch64/apple/check_dcp_capsule_sources.py --m1n1 PINNED_M1N1_SOURCE
```

Tests reject stale/tampered/authority-bearing results, malformed phandles or
specifier layouts and short ASC layouts; ambiguity remains explicit. They
also exercise private permissions, unchanged raw inputs and snapshot lifetime
requirements. The CPU source checker verifies actual pinned hashes, register
index/offset/extent definitions, mapper SID consumption and PMGR masks.
