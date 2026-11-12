# Root-owned DCP metadata capture

The tool is `dcp_handoff.py`. It is offline by default and contains no proxy,
serial, GPU, mailbox, MMIO, device initialization or preparation imports.
`capture_normal_ram()` is an injected reader hook for Root's separately reviewed
native wrapper. Nothing here opens a port, obtains a lease or runs hardware.
Internal panel only; neither an ADT DCP node nor an inherited picture establishes
ownership or proves that the picture is routed through that DCP.

## What the installed sources establish

Exact installed source hashes are in `dcp-handoff-sources.json`:

- [m1n1 cf37927d](https://github.com/AsahiLinux/m1n1/tree/cf37927d6bf47c502136e7d2c9e61f946b0b8745),
  `proxyclient/m1n1/tgtypes.py`, `adt.py`, `proxy.py`; `src/kboot.c`, `memory.c`,
  `adt.h`, `firmware.c`, `display.c`.
- [Linux 067c5c24](https://github.com/torvalds/linux/tree/067c5c24cef23d913b67eaaf71ae67e7169a6620),
  `t8112.dtsi`, `t8112-j413.dts`, `t8112-jxxx.dtsi` under
  `arch/arm64/boot/dts/apple/`. The host-setup script fetches **torvalds/linux**,
  not AsahiLinux/linux or aurora-silicon/linux at that revision. The earlier
  OWNERSHIP.md note about unavailable raw DCP files tried the wrong repositories.

BootArgs r1/r2/r3 have sizes **384/736/1152**. All are little endian:
revision/version at 0/2 (u16); virt_base/phys_base/mem_size at 8/16/24 (u64);
video at 40 is six u64 values (base, display, stride, width, height, depth);
devtree at 96 (u64), devtree_size at 104 (u32). The final u64 is mem_size_actual.
Command-line spans and padding are never interpreted or printed. Version is
recorded, not used to grant compatibility; revision selects only this layout.

`devtree` names the **Apple ADT**, not an FDT. Translation is
`devtree - virt_base + phys_base`; the tool rejects subtraction underflow and
u64 overflow rather than wrapping. `memory.c` aligns phys_base down to 4 GiB
for the physical RAM base. `mem_size_actual` takes precedence; otherwise the
span is mem_size + phys_base - aligned_base. The declared span must fit an
**independently approved normal-RAM allowlist**, and the normal boot mapping
must fit that span. This allowlist cannot be derived from the same unchecked
BootArgs pointer. Root must stop if it lacks a trusted RAM envelope.

`kboot_prepare_dt(input)` frees/reallocates a separate static `dt`, calls
`isp_init`, and calls setters for serial number, MAC addresses, Wi-Fi,
Bluetooth, display, GPU, etc. Display setters can initialize/tear down DART
objects and add mappings. It finally packs and prints `FDT prepared at %p`.
The original input upload remains a base template, not the prepared output.
There is no passive prepare operation. **Do not invoke prepare to capture.**
`kboot_boot()` has additional device effects and sets next_stage.args[0] only
inside boot; calling it to discover the FDT pointer is also excluded.

The installed source-only T8112 DTS has simple-framebuffer and no internal DCP
node/alias. m1n1 DCP setters return early if the DCP alias does not exist; they
do not synthesize that node. Host tests parse a freshly built pinned-source
DTB and observe its absence, independently of a synthetic ADT that has DCP.
No actual personalized DTB was read in this task. The installed DTB file no
longer matched the historical preflight hash/size; it was left untouched.

The historical 49927-byte base DTB hash remains in the manifest as provenance.
The separate `source_fixture` entry hashes the owned source-only build without
the repository's input overlay. This clean source build reproduces the historical
49927-byte SHA-256 exactly. Neither is described as a live handoff.

For 13.5.0, pinned `firmware.c` maps exact OS iBoot `iBoot-8422.141.2` to
{13,5,0}; this pin's `dt_set_dcp_firmware` uses compat {13,5,0}. It also maps
other actual releases into compatibility profiles. The older Aurora fallback
for actual 13.5.0/compat 13.3.0 is not evidence that this pin emits that pair.
The collector compares the first-NUL text of `/chosen/firmware-version`
against that exact 13.5 identifier, accepting an all-zero suffix within a
nonempty property of at most 256 bytes. Unterminated, oversized or nonzero
after-NUL data fails closed. Unknown valid C strings remain unrecognized;
`system-firmware-version` never substitutes for the OS property. Original
raw property bytes are retained unchanged. This follows firmware.c
`firmware_init`/`detect_firmware` C-string matching, with a stricter zero-tail
check. The collector records only the match boolean; arbitrary firmware/serial strings remain in private raw ADT.
Numeric FDT version tuples, if present, are retained privately without
truncating 4/5-cell beta suffixes. No missing version is defaulted.

## Narrow read plan, for Root review

Root uses its already admitted installed proxy and checks its runtime/build
identity against its host-tools manifest and the above source hashes. No
m1n1.setup, ProxyUtils, AGX/DCP helpers, model, DMA allocator or firmware import
may be used for capture. Do not enter a second proxy while a guest is running.
The hook receives only `readmem(address, size)`, not a general proxy object.
The Root adapter must disable proxy data/debug dumps, use a bounded transport
read timeout and an independent whole-capture deadline. The Python hook bounds
addresses, bytes and read count, but cannot interrupt a blocked injected reader.
Failure/timeout closes capture admission, not firmware or display state.

1. Obtain the BootArgs address/revision through the existing reviewed proxy
   metadata path. Before any dereference, check its entire revision-sized
   extent against Root's independently established normal-RAM envelope.
   Unknown revision, missing envelope or a pointer outside it stops capture.
2. Call `capture_normal_ram(readmem, address, revision, normal_ram)` to read
   BootArgs and its ADT. It validates J413/Mac14,2 using exact ADT bytes.
   The ADT cap is 2 MiB; node/property budget 32768; nesting depth 32;
   duplicate nodes/properties, invalid extents, truncated trees and nonzero
   trailing data fail closed. After a complete tree, a bounded all-zero
   allocation suffix is accepted, matching the pinned adt.py CLI rebuilt-prefix
   and zero-remainder checks. BootArgs devtree_size still bounds the entire
   allocation; no bytes are trimmed before parsing or stability comparison.
3. If Root's already reviewed boot flow has just **successfully completed its
   existing** prepare call, it may supply `prepared_fdt_address` from that
   run's `FDT prepared at` result. Capture before the existing boot method,
   without calling prepare/boot again. Bind this pointer to the exact proxy
   session, successful return and build/source identity in a **private**
   attestation. Do not take it from a prior boot log or use the uploaded
   input address. No static-symbol guesses or scanning RAM for magic values.
   Missing trustworthy output pointer means omit FDT and record that omission.
4. The hook reads 40 FDT header bytes, validates magic/size, bounds the whole
   FDT in approved normal RAM, then reads the whole blob twice. It checks
   the header and full copies agree. It rereads BootArgs and ADT and requires
   equality. Maximum is seven metadata reads, under 8 MiB + 2344 bytes.
   Without FDT it is four reads, under 4 MiB + 2304 bytes. Equality is only
   capture stability, not a coherent DMA snapshot or quiescence proof.
5. Call `save_private(new_directory, {bootargs, adt, fdt}, descriptor)` using
   the hook's blobs (omit its descriptor key from the blobs argument).
   Use an existing trusted parent under `~/.config/dross/` for real captures.
   New directories are 0700, raw blobs/descriptor 0600, with no overwrite.
   Hashes/sizes of full snapshots plus collector/source-manifest hashes go
   only into the private manifest. Raw ADT contains serials, MAC/calibration
   and other machine data: never attach it to public results or print it.
6. Emit only `receipt(descriptor)` to the public evidence record. This builds
   an allowlist of presence/status/next-step fields, never arbitrary node
   values, raw bytes, whole-tree hashes or private paths. Errors from the
   offline CLI are fixed text. Root's adapter must likewise redact transport
   exceptions and console captures before publishing its receipt.

No reads follow register bases, IOVAs/remaps, carveout/segment backing, scanout
pixels, mailbox RX or table roots. The hook validates the descriptors' RAM
extents but does not read their contents. It leaves all backing live.
The caller must preserve failure evidence privately and retain uncertain
state. The tool does not restore, release or reset anything after failure.

## Descriptor and missing-DCP enrichment

Private schema 1 is an **evidence descriptor**, not a kernel ABI, resource grant
or shared portable control API. `ownership_open` and `fdt_resources_resolved`
remain false, and `fdt_stage` remains `unattested` even when a blob was supplied.
The Root session attestation is separate. The only current consumers are the
offline inspector/tests and Root's review; no runtime endpoint is added.

The descriptor distinguishes three independent facts: ADT internal DCP exists;
an FDT was supplied; the FDT has an internal `apple,t8112-dcp` match. Absence in
an FDT does not imply absent Apple hardware. `dcpext` is not an internal match.
The ADT `/vram` external-property presence is recorded privately, because a
BootArgs picture and an ADT DCP node alone do not identify the active route.

Concrete follow-up from **saved private metadata**, without new hardware reads:

- Resolve `/arm-io/dcp` or `/arm-io/dcp0` register tuples through actual ancestor
  `ranges` and address/size cell widths using pinned ADT definitions. Current
  descriptor labels these values `parent_address`; they are not physical MMIO.
  Save the resolved controller/ASC/mailbox and AIC interrupt specs with byte
  offset, source property and ancestor-translation provenance. Never invent
  a generic GIC interrupt or PCI resource.
- Decode the raw `/chosen/carveout-memory-map` physical `{u64 base,u64 size}`
  entries 49,50,57,94,95 as `asc-firmware`, `dcp_data`, `region57`, `region94`,
  `region95` per pinned kboot's T8112 mapping table. The present descriptor
  already bounds these five entries against BootArgs RAM. Record missing
  entries and aliases/overlaps rather than inventing memory. No payload reads.
- Decode `/arm-io/dcp/iop-dcp-nub` (or dcp0/iop-dcp0-nub) segment-ranges using
  pinned `adt.h`: packed `<QQQII>` physical/IOVA/remap/size/unknown (32 bytes).
  Current parser caps 128 records and validates physical extents. Keep unknown
  flags and mapping distinctions; a record is not permission to remap it.
- Cross-reference `/arm-io/dart-dcp`, `/arm-io/dart-disp0`, DCP mailbox/ASC,
  PMGR clock/power/reset relationships, `/vram` and inherited BootArgs video.
  Pinned kboot expects distinct DCP/disp0/piodma windows and memory roles;
  do not substitute generic SID values from source for captured routing.
  Retain raw ADT privately if a field's meaning remains unresolved.
- Produce a second reviewed **offline** typed descriptor with fields for
  source identity, exact firmware tuple, physical resources/AIC references,
  inherited memory-role extents and IOVA windows, with a per-field source and
  unresolved list. Add no live FDT node simply to satisfy the current parser.
  A future boot-loader enrichment step can publish that descriptor as a
  read-only boot module, reserve every inherited backing extent, and hand only
  bounded read rights to a trusted inventory consumer. It must validate schema,
  lengths, chip/board/firmware, duplicate roles, ranges and lifetime before use.
  Enabling a driver requires a separate owner/handoff and callback protocol.
  No such descriptor module or authority is implemented in this increment.

## Reproduce host checks

From the owned checkout root, with bytecode disabled:

```
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/aarch64/apple -p test_dcp_handoff.py -v
```

`check_dcp_handoff_sources.py` takes `--m1n1`, `--linux-dt`, `--base-dtb`.
It checks the recorded file hashes, independently parses synthetic BootArgs
and ADT with pinned Construct definitions (no setup/ProxyUtils), and parses
the pinned source-only Linux fixture through the existing `phone/fdt.py`.
Build that fixture in the owned target directory with the host-setup clang
preprocessor command followed by dtc, omitting its j413-input overlay.
Exact commands and logs are retained in this task's evidence directory.

For saved host files only, the CLI is:

```
python3 dross/aarch64/apple/dcp_handoff.py --bootargs PRIVATE_BOOTARGS --adt PRIVATE_ADT --revision REV --normal-ram BASE:BYTES --private-out NEW_PRIVATE_DIRECTORY
```

Optional `--fdt PRIVATE_FDT` parses a saved FDT; it does not attest its stage.
No native command is offered here. The concrete Root adapter and invocation are in [DCP-NATIVE-ADAPTER.md](DCP-NATIVE-ADAPTER.md).
Root supplies the existing reviewed carrier,
RAM envelope, session attestation and transport deadline after reviewing this
read plan. Ownership remains closed regardless of parser success.
