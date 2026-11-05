# SP cold PCI observation

`deck-spcheck` observes only Steam Deck LCD function04:00.2:
1022:1649/rev00, class108000, subsystem1e44:1776. This is a fixed config-only
fixture, not a security-processor/CCP driver, firmware-idle proof, retained power
owner or D3/S3 participant. No native execution or acceptance exists yet.
The approved source proposal and pinned references are archived outside Git in
`results/deck-20261104/sp-pspv3-cold-config-audit-1`.

The proposed first image context is four required cold graphics checks, then a
long-lived CPU0 service with init's automatic private PCI connection:

```
native deck-spcheck %cpu=0
```

There is no ready/control/System handle or `native-check` exit. The fixture
duplicates and retains its exact endpoint before LIST/OPEN. Every explicit path
after duplication retains the active+quiet endpoints, uncertain lease and any
unexpected capabilities until the planned full reset. The parent must keep the
service and PCI server alive; death is not a checked release protocol. OPEN only
assigns pcid's client index. A retained software lease conveys no quiescence ACK;
no PCI/ACPI/kernel/GPU/USB power coordinator may treat this fixture as an owner.

Only LIST, exact0402 OPEN and these36 CONFIG_READ tuples exist in the native
transport. Each capability header qualifies its layout before payload reads:

| Width(bytes) | Config offsets |
|---|---|
| 4 | `00,04,08,0c,10,14,18,1c,20,24,2c` |
| 1 | `34,4a` |
| 2 | `3c,48,50,52,54,64,66,a0,a2,c0,c2` |
| 4 | `68,6c,70,74,88,8c,90,94,c4,c8,100,104` |

Strict LIST count/reserved-byte/payload and exact OPEN echo checks precede two
snapshots. Require exact identity/revision/subsystem/raw multifunction header80;
BAR2 is already32-bit nonprefetchable1MiB and BAR5 the same type8KiB, with live
config addresses matching LIST. Zero/unaligned/overflowing/overlapping resources,
wrong flags/extent or nonzero unused BARs refuse. No BAR sizing/probe or mapping
occurs. No shared bridge is opened or historical window asserted as fresh.

Known cap headers are `48 -> 50 -> 64 -> a0 -> c0 -> 0`: Vendor len8, PMv3
capabilities0003, PCIev2 ordinary Endpoint flags0002, MSI64/no per-vector mask
with a two-message maximum, MSI-X with a two-entry hardware table. Header lengths
exclude overlap; changed/malformed/unknown layouts refuse without following
pointers or reading replacement payload. MSI's static maskff8e must equal0082;
enable and valid MME encodings0/1 are dynamic. MSI-X static mask3fff must equal1;
enable8000/function-mask4000 are dynamic. Table descriptorc4 must be00000005
(BAR5+0), PBAc8 must be00001005 (BAR5+1000). The table32bytes and pending array8
bytes must fit without overlap inside BAR5. Only these standard config
descriptors are read: no MSI targets, table entries, vector masks or PBA memory.

Extended cap100 must be0001000b, VSEC header104=01010001 (v1/id1/rev1/len10,
no next cap). No vendor data4b/4c/108/10c, arbitrary cap scan, shared bridge,
slot/root payload, PSP/TEE mailbox, ring pointer, doorbell, SMN or BAR access.
No CONFIG_WRITE, MAP_BAR, DMA/domain, IRQ/MSI, RELEASE, codec/reset, vendor-power,
AML or System operation exists. Unexpected or ambiguous replies stop permanently
without cleanup or another request.

The snapshots must agree on immutable identities/resources/capabilities,
NoSoftRst and read-only PCI status properties. Dynamic command/power/interrupt/
control/status differences are reported as `state_changed`, preserving both raw
facts. Blockers report decode, BME, I/O, D-state, PME, legacy IRQ, MSI enable and
configured message count, MSI-X enable/function mask, PCI/PCIe errors/pending/
training and sampled changes. A function mask does not prove pending work gone;
enabled MSI-X remains an IRQ-owner blocker when masked. A two-entry table is a
hardware capacity, not proof of two allocated vectors or an active CCP engine.

Always report `psp_firmware_rings_and_msix_memory_unobserved=true`, even if all
familiar PCI bits clear. D0/BME0, disabled/masked MSI-X, equal snapshots, or the
Linux driver name do not establish firmware idle or an owner. D3/decode-off is
recorded, never changed. No PPM or readiness exception is added.

One5s monotonic budget starts before endpoint duplication and covers LIST,
OPEN and both snapshots. Each reply also has an absolute deadline no later
than now+1s. Replies at/after either deadline, clock rollback/FOREVER/overflow,
EOF, malformed lengths/status or unexpected handles are rejected. A server may
have assigned OPEN before reply loss; the quiet duplicate remains retained.
After reporting, no further traffic occurs. The retention loop deliberately
lasts until reset. Scheduling/logging/kernel latency is not a real-time promise,
but cannot authorize accepted progress after the checked deadline.

Expected logs start `0402 config-only cold observation`, then permitted
`snapshotN cfgOFFSET/WIDTH=VALUE`, both fact summaries and blockers, or
`observation refused` with raw partial facts. Every post-dup outcome reaches
`retaining PCI endpoints/lease until reset`. There is no completion/ready ACK.
Finite parent observation/reset timing is not evidence of inactivity.

The4096-byte test config is extracted from saved Stock boot70, SHA256
`594f9bac039f8c6777a137710bf960d70ef3138aa9d84d77a1e656c5a88c0ae0`.
It has command0406, PMCSR0008, MSI0082/off and MSI-X8001/enabled. Tests also
construct decode-off, D3, error/interrupt, dynamic and malformed states; those
are host fixtures, not native receipts.

Pinned upstreamv6.11 binds1649 to dev_vdata6/PSPv3/BAR2, with no ccp_vdata.
Its regular suspend callback does no CCP/PSP-specific work on this variant;
PCI core still saves state, manages wake and enters D3hot in noirq. The probe
initializes TEE/IRQs; remove/shutdown destruction is a different path. Neither
the no-op callback nor the initialized Stock S3 reference licenses firmware
reset/drain guesses or proves native power independence from GPU/ACP MP0 use.
The source proposal preserves exact upstream-vs-Valve and firmware-ownership
limits. No such operations are included in this fixture.

Checks from `dross/`, reusing existing isolated targets:

```
cargo test -p deck-spcheck --lib --tests --offline --target-dir TARGET_HOST
cargo clippy -p deck-spcheck --lib --tests --offline --no-deps --target-dir TARGET_HOST -- -D warnings
cargo clippy -p deck-spcheck --features native --bin deck-spcheck --target x86_64-unknown-none --offline --no-deps --target-dir TARGET_NATIVE -- -D warnings
cargo build -p deck-spcheck --features native --bin deck-spcheck --release --target x86_64-unknown-none --offline --target-dir TARGET_NATIVE
```

Tests exercise the actual encoded protocol/read guard, exact identities/BARs,
MSI/MME/MSI-X layouts and bounds/dynamic bits, immutable comparisons,
header-before-payload refusal, raw blockers without mutation, quiet-before-OPEN,
shared/per-RPC deadlines, late/error/EOF/handle replies, ambiguous assigned OPEN,
permanent traffic stop and retained session lifetime.

Native133 completed both36-read snapshots after all four graphics checks.
The snapshots were identical: COMMAND0000, STATUS0010, PMCSR0008, MSI0082,
MSI-X0001, table00000005, PBA00001005 and interrupt line/pin03ff. The fact
summaries appeared at29.449591/29.460812s and retained service at29.463414s.
Thus D0, decode-off, BME/MSI/MSI-X-off and legacy INTx enabled with a pin were
observed. Table/PBA memory, firmware/rings and internal activity remain
unobserved; no power-owner, D3 or S3 authority follows. See
results/deck-20261104/boot133/{native-SP-proof-log.txt,config-facts.json,
diagnostic-result.json}. Frozen source/ELF/package evidence remains unchanged.
