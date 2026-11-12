# Historical sidecar qualification

`dcp_sidecar_qualify.py` consumes the filtered input, resource result, and Root's
bounded historical sidecar. It does not read raw snapshots, follow session-file
references, contact hardware or produce a driver/live FDT. Its output remains
a private evidence capsule, with no authority or runtime consumer.

## Baseline and independently reviewed source

The task actually merged Root `dbdd9f1918060ad7aa0481e5d9ee984d78946850` into
its existing branch. The four conflicts were resolved to Root's reviewed
versions. The merge tree is exactly Root dbdd; obsolete branch deltas were not
reintroduced. The successor adds only this offline qualifier, tests, pinned
source receipt/checker and documentation.

The Root filter `dcp_sidecar.py` is hash-bound to dbdd in
`dcp-sidecar-sources.json`. The public m1n1 cf37927d sources were copied from
Git objects into the task's OWN cache, with every extracted blob verified
against the pinned Git tree and all pre-existing source SHA-256 pins checked.
All source-consuming scripts use that owned cache, not Root target paths.
Temporary dependencies and the compiled CPU model also live under OWN target.

Source review confirmed:

- Global phandle matching enumerates the raw parser's entire historical node
  dictionary, while first children retain its insertion order and direct-child
  relationship. The qualifier binds reported parent/specifier bytes to the
  original filtered input and preserves missing/ambiguous targets. The current
  filter reports DCP/DART references; a selected PMGR reference not reported by
  it remains explicitly missing, never inferred globally unique.
- `aic.c` chooses compatible profiles. Its `aic-iack-offset` destination is
  **uint64_t event in aic.h**, so the property is exactly eight bytes. The
  optional config/capability offsets are four-byte fields. Profile and static
  offset containment can be described historically; hardware IRQ capacity,
  named DCP interrupt index roles, routes and ACK operations remain closed.
- `dcp.c` obtains DCP SID from the ordered first child; `dart.c` checks known
  compatible layouts (T8020/T6000 have 32 SIDs; T8110 has 256). First-child
  identity, exact u32 SID and supplied vm-base width are checked. The raw
  historical VM property is not an effective live window: locked-state masking
  and live table/stream state were not observed. Display SID zero remains
  cold-source policy, not a live observation.
- The filter's PMGR packed48 offsets agree with the pinned struct: id1=3,
  id2=26, parents=4, addr_offset=10, psreg_idx=11, group/offset word=16.
  A compiled CPU model from that exact public C struct independently checks
  size/offsets and the 24-bit-offset/high-byte-group encoding. Both u8/u16 ID
  selection, ps-regs/ps-groups selection, raw rows, source locations and parent
  closure are rechecked. Cycles, missing/ambiguous matches and unresolved PS
  links stay explicit. Virtual records never acquire a power-register recipe.
  Die-zero, aligned four-byte source recipes must fit a selected PMGR reg;
  other dies remain unqualified. No PS address is published as an I/O grant,
  and no power operation is permitted even for a valid historical recipe.
- The ordered ASC child's segment bytes must decode exactly to the retained
  segment facts, including unknown bits and remap distinctions. Five carveout
  roles and unique source-property locations are checked without payload reads.

The filter's visited set bounds cyclic parent traversal but does not establish
acyclicity; the qualifier performs a separate cycle/missing-parent check. Its
flags never promote the filter's current/live false assertions into live proof.
Duplicate global references, conflicting profiles, wrong SID/width, altered
record fields, input/snapshot identity mismatches, and escalated live/authority
claims are rejected or retained unresolved rather than guessed.

## Remaining concrete blockers

The sidecar does **not carry the BootArgs RAM envelope** used by its producer,
and carveout locations do not include the raw 16-byte source values. The
filter's CLI validates its saved boot/ADT inputs before filtering, but that
producer execution is distinct from independent verification of this sidecar.
Therefore this qualifier keeps independent backing RAM bounds false. It does
not infer RAM from Mac14,2, copy the prior approved 24 GiB envelope into evidence,
or treat the framebuffer `bounded_in_ram` flag alone as proof.

Current AIC capacity/routing, exact mailbox interrupt index roles, effective
DART mapping/table custody, firmware callback actor and active session handoff
remain unknown. The session reference is retained as opaque historical
provenance and is never opened or runtime-attested. Carveout/segment aliasing,
VRAM/framebuffer containment and all transport/swap/callback backing require
review before any ownership or release contract. Unknown state retains backing.

## Minimal next Root passive gate

Use the **same saved native57 metadata**, offline. Supply a reviewed sidecar
successor that explicitly carries the decoded BootArgs RAM envelope with raw
field locations, and each of the five original 16-byte carveout values bound
to its existing location and claimed snapshot identity. This is enough to
independently validate backing range bounds without new physical reads. Do not
silently default or widen RAM. Include the PMGR global reference only if that
reference is needed for the next inventory consumer; otherwise leave it missing.

That gate does not solve IRQ capacity, callback ownership or live custody.
Resolving those requires a separately reviewed source/role/handoff contract;
this task proposes no MMIO, IRQ registration, power/reset, mailbox consumption,
DART changes, coprocessor operation or new hardware capture. Live FDT enrichment
and display ownership stay closed regardless of historical qualification.

## Root-only offline invocation

```
python3 -B dross/aarch64/apple/dcp_sidecar_qualify.py --input PRIVATE_FILTERED_INPUT --resources PRIVATE_RESOURCES --sidecar PRIVATE_SIDECAR --private-out NEW_PRIVATE_DIRECTORY
```

All three input files are bounded and copied byte-for-byte to a new 0700
private directory with 0600 files. Public output is fixed historical-only
status and closed booleans. Addresses, IDs, raw bytes, paths and hashes remain
private. No private reference is opened, and no permission is derived from a
capsule field. Historical snapshot identity and the complete derived resource
result are checked through the previous capsule implementation.

CPU verification:

```
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/aarch64/apple -p test_dcp_sidecar_qualify.py -v
python3 -B dross/aarch64/apple/check_dcp_sidecar_sources.py --m1n1 OWN_PINNED_SOURCE_CACHE --build-dir OWN_TARGET/model
```

The checker hashes the filter and public files before compiling the packed
layout model. Rejection tests cover identity/reference tampering, live claims,
SID/width/child-order errors, PMGR selection/parent cycles/missing rows,
virtual records, group layouts, out-of-bounds recipes, segment mismatches,
private permissions and unchanged inputs. No hardware model or tool is used.
