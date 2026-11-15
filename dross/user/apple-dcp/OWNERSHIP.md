# Internal T8112 display increment

This branch adds offline inventory and decoding only. The consumer is the
`inspect` host example, intended for Root's saved DTB and copied record captures.
There is no running DCP service, new common display API, readiness indication,
brightness write, mailbox read, reset, DART mutation or scanout adoption.
External displays are excluded. Existing inherited framebuffer, application
wgpu/GL ABI and presentation paths are unchanged.

## Source and compatibility

[sources.json](sources.json) records exact primary-source URLs and SHA-256s.
The Aurora Linux pin is `fc0a069587a6588426d9d9a87b6ad45389ef629d`;
m1n1 is `cf37927d6bf47c502136e7d2c9e61f946b0b8745`. These are source
references, not evidence that the current native firmware matches them.

- Aurora `parser.c`: `parse`, `parse_tag`, `parse_dimension`, `skip_value`.
  Serialized header is little endian 0xd3; tag size is bits 0:23, type 24:28,
  reserved bits 29:30 and LAST bit 31. Source parsing uses counts rather than
  LAST. Integers always carry eight bytes; string/blob size counts bytes;
  tags align to four bytes. The dimension decoder checks Active, Total,
  FrontPorch, SyncWidth and raw PreciseSyncRate. Its geometry constraints
  match the source, with stricter rejection of duplicate known fields.
  It permits unknown fields, bounded by 64 KiB, 4096 tags and depth 16.
  It does not implement a full timing/color-mode list, color selection, DSC,
  pixel clock generation, vertical-rate validity, or modesetting. Aurora's
  `calculate_clock` describes PreciseSyncRate as 16:16; the decoder retains it
  raw. A horizontal rate of zero is allowed; a selectable mode would need
  a positive vertical rate and matching timing/color IDs.
- m1n1 `fw/dcp/dcpep.py`: `DCPCallChannel.call` reverses four ASCII tag bytes,
  writes little endian input/output lengths and includes both regions in
  the record length. `call::decode` requires the exact copied record extent,
  excluding the channel's 0x40 alignment padding. Reserved output storage
  does not establish a reply, matching request, completion or safe retirement.
- Aurora `dcp.c`, `dcp_read_fw_version`/firmware selection: firmware 13.5.0
  can report compatibility 13.3.0 because IOMFB is compatible while the DPTX
  endpoint differs. This codec accepts only actual **13.5.0** paired with
  **13.3.0 or 13.5.0**. Unlike Aurora's compat-only branch it refuses newer
  actual firmware even if compatibility is 13.5.0. Inventory requires exactly
  three BE32 version cells; four/five-cell suffixed versions are deliberately
  rejected rather than truncated. This gate qualifies layouts only.
- m1n1 `ipc.py` contains version-dependent IOMFB method IDs and surface/swap
  layouts. The presence of a decodable call does not qualify those methods.
  m1n1 `src/dcp.c` initialization creates firmware mappings, powers devices,
  initializes transport and changes DART state: it must not be used to probe
  an inherited live session.
- Aurora T8112 DTS: internal `dcp@231c00000` is compatible with
  `apple,t8112-dcp`, distinct from `dcpext@271c00000`. Its coprocessor mailbox,
  DCP DART SID 5, `piodma` display DART SID 4, display-subsystem SID 0,
  clocks, PMGR and reset references are separate dependencies. Resource
  addresses in source are not native authority. Inventory retains raw reg,
  mboxes, iommus and memory-region bytes; it does not resolve phandles or
  infer missing regions. Firmware reserved-memory, inherited framebuffer,
  IOVA windows and live table backing still require native capture.

The preflight DTB manifest in primary results names Linux
`067c5c24cef23d913b67eaaf71ae67e7169a6620`, SHA-256
`122feb2281876b8b977c1a035194be4830ce36ba2f2782ec2ab6ae45d7c20ee5`,
49927 bytes, **unpersonalized**. It cannot establish the firmware properties
of a live m1n1 handoff. The initial lookup tried the wrong source repositories. Follow-up inspection
of host-setup.py and the installed source files confirms this is the
torvalds/linux mainline pin, whose T8112 DTS has no internal DCP node. See
[DCP-HANDOFF.md](../../aarch64/apple/DCP-HANDOFF.md) for the separate ADT/prepared-FDT capture plan;
no equivalence with Aurora's DCP-enabled DTS is asserted.
The requested `results/apple-m2/20261110-preflight/dcp-display` directory did
not exist when this task started; this task's host evidence establishes no
native capture or display ownership.

## Portable boundary and concrete ownership sequence

Actual interfaces inspected:
`desktop/native/src/scanout.rs` has the supervisor-only exclusive current-mode
channel (8-byte operation/argument, acquire/flip/release; one staging memory
handle on acquire). `driver/gpud/src/display.rs` implements it; the D700
private CRTC path restores firmware scanout before acknowledging release,
keeps pending copy fences/leases alive on timeout, and shares the GPU request
gate. `desktop/native/src/present.rs` supplies compositor staging damage,
flip and stop requests. These boundaries do not currently provide brightness,
blanking, modes or scale. They also do not transfer DCP authority to an app.
Do not copy PCI/GIC setup into Apple: it uses platform resources/AIC and DART.

1. Retain inherited scanout and every unknown firmware/DART backing region.
   Resolve a single trusted internal-display owner through the supervisor;
   no application receives mailbox, MMIO, DART, reset or raw firmware memory.
2. Qualify actual chip, panel, firmware/compat tuples, complete boot resource
   graph, memory reservations and existing session/handoff state from captures.
   Prove which actor currently services DCP callbacks. Do not consume mailbox
   RX as an inventory operation or start another owner alongside it.
3. Review a handoff protocol that stops the old actor without stopping needed
   firmware service, transfers callback/session state and retains every live
   mapping. Existing `apple-rtkit::checked` deadline/clock transport and
   `DmaAllocator`/`dma-memory` are reusable building blocks after their device
   mappings, address windows, cache ordering and rights are qualified for DCP.
   Do not add a second RTKit/mailbox framework. Their general ACK is not a
   DCP DMA-stop proof. Cold initialization and live adoption are different.
4. Obtain saved, correlated IOMFB property/timing/color and status exchanges
   with exact shared-memory extents, channel/context and nesting state.
   Build a full checked mode list only after those records are verified.
   Serialize operations through the display owner; use bounded deadlines,
   monotonic generations and explicit outstanding-operation custody.
5. Keep current presentation ABI for compositor staging. A future control
   endpoint should be supervisor-granted separately from app rendering and
   presentation, with explicit version/length, enumerated operation rights,
   one owner/generation and bounds checked against captured capabilities.
   Add it only with a real shell/power consumer and rights/version/lifetime
   tests. apple-dcpd's brightness endpoint (src/brightness.rs) is the first: init
   grants its channel to settingsd alone, with versioned fixed-length
   requests, no handles, and 1..=100 checked before any swap. Scale is logical geometry coordinated with compositor allocations;
   it is not an arbitrary physical timing change. Brightness requires panel
   range/status and the exact versioned method; blank requires a confirmed
   panel/display state transition, not a black buffer or backlight write.
6. Recovery must close admission, track accepted swaps/callbacks, establish
   display-specific quiesce/restore acknowledgements, then independently
   observe restored pixels/controller health. On timeout, actor loss, unknown
   state or uncertain publication, retain backing and authority. No implicit
   Drop cleanup, generic RTKit shutdown or reset may release inherited state.

None of steps 2–6 is established by these host codecs. Therefore no ownership
implementation is enabled or claimed here.

## Next physical probe (Root only, not run by this task)

Use the next already reviewed native cohort; preserve the current internal
picture and all backing. Save the **final personalized handoff DTB** (not the
unpersonalized source DTB), SHA-256, m1n1 build revision and source identity,
`/chosen` framebuffer/reserved-memory and the complete internal DCP/mailbox/
DART/display/PMGR phandle graph. Run `inspect dtb CAPTURE.dtb` on the saved
copy on the host. Missing version properties remain a blocker, never default
13.5. Do not read mailbox RX, reset, change mappings, or write brightness.

If that inventory is complete, the next separately reviewed capture must come
from the actor that already owns DCP (or existing trace instrumentation),
copying IOMFB shared-memory records without consuming a second mailbox stream:
firmware identity; channel/context/offset/length; request/reply correlation;
callback nesting; serialized timing/color properties and retained-buffer
extents. Extract individual dimensions/call records and run `inspect dimension`
and `inspect call` on host copies. Until a safe capture/ownership mechanism is
identified, stop at saved DT inventory. Do not invent a native probe command
that would reinitialize a live firmware session.

## Host checks

From the owned checkout root:

```
cargo test --manifest-path dross/Cargo.toml -p apple-dcp --target-dir target/dcp-build
cargo check --manifest-path dross/Cargo.toml -p apple-dcp --lib --target aarch64-unknown-none --target-dir target/dcp-build
cargo run --manifest-path dross/Cargo.toml -p apple-dcp --example inspect --target-dir target/dcp-build -- dtb CAPTURE.dtb
```

Tests use synthetic offline records, including every truncation, malformed
lengths/tags, duplicate properties/fields, unsupported versions/external
controllers, unknown nested fields, recursion/work bounds, invalid geometry,
borrowed storage identity and single-bit corruptions. No test grants rights or
claims a selectable native mode. The only dependency is fdt 0.1.5 for the host
inspection example; production library is allocation-free no_std with no deps.
