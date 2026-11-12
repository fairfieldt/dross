# Filtered input for offline resource enrichment

`dcp_resources.py` consumes a small private technical descriptor supplied by
Root. It does not open raw snapshots, contact hardware, prepare an FDT or
construct a driver. No native descriptor was supplied to or accessed by this
task. Current tests use synthetic values only. Root can provide the descriptor
below after offline filtering of its saved, stable native57 ADT.

## Input contract, schema 1

The JSON file is at most 64 KiB. These are the exact top-level keys:

```
{
  "schema": 1,
  "kind": "dcp-resource-input",
  "m1n1_revision": "cf37927d6bf47c502136e7d2c9e61f946b0b8745",
  "board": {"model": "Mac14,2", "target": "J413"},
  "claimed_source_snapshot_sha256": "64 lowercase hex characters",
  "root_address_space": "physical",
  "nodes": [
    {"path": "/", "properties": {"#address-cells": "02000000", "#size-cells": "02000000"}},
    {"path": "/arm-io", "properties": {"#address-cells": "02000000", "#size-cells": "02000000", "ranges": "RAW_PROPERTY_HEX"}},
    {"path": "/arm-io/dcp", "properties": {"reg": "RAW_PROPERTY_HEX"}}
  ]
}
```

The uppercase placeholders are explanatory, not valid input. Root must provide
exact captured bytes as lowercase hex; do not create missing widths/ranges.
Include all available selected hardware properties and their actual ancestor
nodes. An absent property is omitted; an empty property is the empty string.
Do not pad, reinterpret or normalize raw values. If evidence cannot establish
that the root address space is physical, do not assert it and do not run this
schema as if it did. This is a caller assertion, not runtime attestation.

The permitted paths are exactly `/`, `/arm-io`, and these `/arm-io` children:
`dcp`, `dcp0`, `dart-dcp`, `dart-dcp0`, `dart-disp0`, `aic`,
`interrupt-controller`, `pmgr`. Include exactly one of `dcp`/`dcp0`.
This intentionally excludes dcpext and unrelated device data. A native name
outside this set needs a reviewed contract update rather than a guessed alias.

Each properties object admits only:

- `#address-cells`, `#size-cells`, `ranges`, `reg`;
- `AAPL,phandle`, `#interrupt-cells`, `interrupt-parent`, `interrupts`;
- `clock-gates`, `clock-ids`, `power-gates`.

Other keys are rejected, including serial/MAC/calibration data. Each raw
property is at most 4096 bytes. Node count is bounded by the path allowlist;
duplicate JSON keys and duplicate paths fail closed. Do not send the full ADT
or its private descriptor to this interface. Root retains those originals.
The snapshot hash remains private and is labelled **claimed** provenance.

## Implemented interpretation

The m1n1 pin and source hashes are in `dcp-handoff-sources.json`.
`adt.py::_reg_struct`, `parse_prop(ranges)` and `get_reg`/`translate` supply
the supported layout: explicit address-cells=2 and size-cells=2, represented
as little-endian u64 fields. `reg` entries are `{address, size}`; each range
is `{child address, parent address, size}`. The tool supports at most 32 reg
entries and 64 ranges per bus. Other/missing cell widths remain unresolved;
there is no generic FDT/PCI cell decoder or default physical-address fallback.

For each reg entry, the output records its input node, tuple index, bus address,
byte length, translated address if qualified, and source `reg` byte offset.
Every translation step records the bus `ranges` byte offset. The entire reg
extent must fit one non-overlapping range through every ancestor up to root.
Overflow, zero-sized extents, malformed tuples and overlapping ranges fail
closed. Missing/empty/unmatched ranges or a reg crossing a range boundary
remain unresolved. These are deliberately stricter than m1n1's point-only,
first-match translation; they avoid promoting an unqualified bus address to
physical device authority.

Interrupt, phandle, clock and power properties are preserved as typed opaque
raw-hex dependencies with `resolved=false`. They are not converted into a
stock GIC IRQ, AIC vector, DART SID or power/reset command. Pinned adt.py itself
warns its generic interrupts array is wrong for some multi-cell controllers.
Actual controller-specific decoding still needs Root's exact selected
properties and source review. Register tuple indices are not assigned guessed
mailbox/ASC roles. Existing six segment/five carveout evidence remains in
Root's earlier private descriptor; this increment neither reads their backing
nor substitutes those extents for a resource capability.

## Output and next step

Root runs this only on the filtered file:

```
python3 -B dross/aarch64/apple/dcp_resources.py --input PRIVATE_FILTERED_JSON --private-out NEW_PRIVATE_DIRECTORY
```

The trusted private parent must already exist. A new directory is 0700;
`input.json` and `resources.json` are exclusively created 0600 files. The input
is retained unchanged; the result records its SHA-256. stdout is a fixed
allowlisted receipt with no addresses, input hashes or paths.

The output is evidence schema 1, not a kernel/common-display ABI. It always
sets `ownership_open=false`, `runtime_usable=false`, `live_fdt_enriched=false`,
and lists the remaining role, interrupt, mapper/memory-custody and firmware/
session-handoff requirements. Successful numeric translation does not satisfy
those requirements. The sole current consumers are Root's offline review
and host tests; no mappings, rights, mailbox access, driver readiness, live FDT
changes or public raw fields are added. No boot module or native adapter is
extended to consume this descriptor yet.

Root's next input is the exact filtered ancestor/node/property set above.
After that is reviewed, the next increment can qualify actual resource roles
and controller-specific references while retaining inherited backing.

Host checks:

```
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/aarch64/apple -p test_dcp_resources.py -v
"$DCP_TOOLS/venv/bin/python" -B dross/aarch64/apple/check_dcp_resource_sources.py --m1n1 "$DCP_TOOLS/vendor/m1n1"
```

The latter checks the actual hash-pinned m1n1 ADT definitions and compares
synthetic `get_reg` results. It imports no setup/ProxyUtils and uses no target.
