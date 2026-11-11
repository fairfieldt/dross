# Private read-only DART inventory

Profile `j413-pcie-cold-link-v5` adds exactly two 4 KiB READ-only pages at
`0x681008000` and `0x681009000` after the existing six fixed windows. The
inspector additionally requires the source-admitted DART phandle to be enabled
and bound to the same GP power domain. It issues no DMA, IRQ, DART command,
translation or maintenance resource and registers no kernel DART group.

The four existing RW port/PHY/root/Wi-Fi configuration pages remain part of the
trusted native owner's TCB. Their effective restrictions are fixed code paths,
not per-register kernel ACLs. READ-only physical pages prevent stores through
those views; they do not prevent reads of another register in the page or prove
all such reads lack side effects. The producer uses only its source-qualified
register plan. No raw register offset is accepted from a peer. There is no
kernel claim of register-level read confinement or a generic device sandbox.

The only new native data operations are private PMGR ReadState RPC and fenced
32-bit loads. `dart_io::group` rechecks APPCLK/STATUS/RESET/LINKSTS, IDs,
COMMANDs, bus tuple and fixed placement, reads all 48 header words/all 64 raw RID
slots/MSICFG/selector and rechecks the anchors. The Engine compares the full
stable group against its same private chip receipt. Every data load has fresh
PMGR and whole-group guards before and after it. Control/read values for RID
slots and MSICFG must also equal that group. PCI_STATUS/PCI_SEC_STATUS use the
existing stable masks; no status acknowledgement is added.

This uses a separate explicit DART group helper. The legacy configuration
reader and its 1024-entry trace limit remain unchanged. No trace-disable switch
or new deadline is introduced. The original `ClockGuard` and exact original
two-second deadline survive cold link, measured BAR sizing/placement and chip
identity into the DART phase. Clock checks cannot interrupt a stalled MMIO load;
the external watchdog/recovery boundary remains mandatory. A late word stays in diagnostics but loses data
authority; failures cause no retry, register restoration or cleanup store.

The producer first captures PARAMS1–4. Only T8110 geometry with 16 KiB pages,
1–256 SIDs, nonzero address widths and version below 2.2 expands the plan.
Version 2.2 moves the error bank beyond this grant; it remains a four-word
diagnostic. Legacy protection/lock/TLB/fault, all advertised enables/TCR/TTBR
slots, source-qualified outstanding counters and port MSI/RID/traffic fields
are read within the two pages. Busy TLB or a pending error stops without an
acknowledgement. Unknown outstanding-port count stays unknown. A complete
snapshot can contain inherited translation/bypass/context bits and is never a
translation, idle, normal-stop or DMA admission.

## Separate private protocol

AWOT remains the EROM/OTP format, handshake and filename. The new optional
native role `dart-snapshot` is mutually exclusive with `snapshot`. It cannot
replace hardware, PMGR, pinctrl or radio endpoints. The exporter receives only
one private snapshot endpoint, with no device resources.

- READY is exactly `AWDO-ready-v1`, with no handles, before hardware work.
- New frame magic is `AWDO`, version 1, header 96 bytes; flags indicate before
  group, after group, complete data and a power sample. Fault uses the existing
  explicit diagnostic fault codes, not Rust enum ordinals.
- Header records chip/selector, original deadline and chip/start/finish times,
  guard count and the last raw/measured PMGR observation/guard time. Reserved
  fields must be zero. A group has 113 little-endian 32-bit words. Each record is
  area16/offset16/value32/sample-time64. Maximum 614 records make 10828 bytes.
- CRC32 covers all prior bytes. Exact ordered geometry/plan, record times,
  before/after stable group, last fresh active power and `2*words+1` successful
  guard count are required for offline complete-data consistency.
- Save ACK is 16 bytes: `AWDOSAVE`, frame length 32 and its final CRC32 bytes.
  It confirms byte preservation, including partial/error frames, not hardware
  provenance or successful geometry admission.

The static Linux `apple-dart-export` admits `/tmp` as actual RAM via fstatfs,
creates fresh 0700 `/tmp/dross-wifi-dart` and exclusive 0600
`wifi-dart.snapshot`, saves and reads back every byte before inspection/ACK.
Existing paths are refused. It has the ordinary trusted hosted filesystem
context; it receives no native Files-directory capability and does not turn
that context into a filesystem sandbox guarantee. The hardware owner receives
only the private channel, never file/directory authority. Raw values are not
printed to kmsg. An offline CRC/receipt is not native provenance; physical
acceptance must independently bind the live endpoint, exact owner, epoch,
source/artifacts and final saved bytes.

## Qualification and composition

`tools/apple-dart-check/source-check.py` compares the actual Rust geometry and
ordered plans with pinned fc0a0695 primary C register/mask definitions over 1154
synthetic cases. It verifies the T8110 table's 256 SID/one TTBR geometry. This is
a macro/plan differential, not execution of the whole Linux driver or stop
predicate. The collector tests save/readback failures and distinct framing;
the production Engine tests every one of 614 load failures, timing/power/group
loss, original sticky history, inherited contexts and partial-frame retention.

The host `apple-dart-layout` binary executes the actual kernel inspector and
descriptor producer using object/channel/delegation stubs. It couples all eight
grants and 23 values to native windows/rights and checks malformed DTs plus RAM
overlap refusal. It proves grant construction with stubs, not real kernel
MEM_PHYSICAL enforcement or physical delivery. The native page mapper retains
its actual Resource/Memory checks and RW/EXEC-denial probes for every RO view.

The four-core RAM fixture uses the real production Engine's synthetic
cold/BAR/chip history and the exact native group/load helpers over aligned
owned RAM. Production PMGR Client/Session/Engine perform 1229 real private
ReadState IPC, with zero provider writes; the original 2s deadline remains in
force. The actual static hosted peer performs RAM admission, exclusive file
creation, save/readback and AWDO ACK. CPU/RAM timing is not hardware latency or
physical MMIO/IRQ/DMA provenance. Host fault tests deliberately exceed the
remaining budget and require a retained failure, never a rebased deadline.

Run the source/host/coupled tests, then `check-cpu.py` with an explicit immutable
passed kernel handoff, current checkout's qualified unixd, fresh task target
directory and persistent primary evidence directory. It records the historical
kernel artifact identity rather than assuming current main still equals that
kernel's source cohort. Root will combine accepted profile 5 and subsequent
kernel changes, build a matching image, then run fresh physical admission.

For physical composition, keep the established trusted PMGR/pinctrl/radio/cold
owner cohort. Replace the OTP peer with the distinct DART peer:

```text
channel wifidart
start apple-dart-export @wifidart=snapshot
native apple-pcie-link @hardware/apple-pcie-link=hardware @pmgrwifi=pmgr @pinctrlreset=pinctrl @smcradio=radio @linkready=ready @wifidart=dart-snapshot
wait linkready 4000
```

The exporter must start before the owner, and existing PMGR/pinctrl readiness
steps still precede it. Include no generic pcid bootstrap or second snapshot
peer. The source-matched kernel must issue profile 5's eight grants; a kernel7
RAM fixture does not issue that hardware capsule. Keep the mandatory physical
watchdog, recover installed m1n1 and retain all diagnostic bytes. Use no camera.
There is no firmware, BME/MSI/RID/DMA activation, RF, normal-stop or reclaim
proof here. Full downstream function/ARI/SR-IOV inventory, inherited DART state,
MSI interception/reserved IOVA and native drain semantics remain later gates.
