# ACP cold PCI observation

`deck-acpcheck` observes only Steam Deck LCD PCI function `04:00.5`:
`1022:15e2/rev50`, class `048000`, subsystem `1e44:1776`. It is a bounded
config-only fixture, not an audio driver, inactivity proof or retained power
owner. It supplies no ready, PPM, System or sleep authority. Native130 accepted
the bounded config-only observation described below. The source plan and pinned references are archived outside Git in
`results/deck-20261104/acp5x-retained-owner-audit-1`.

Native130 ran the exact frozen ELF92a7c715 after all four initial graphics checks.
Its64 attributed raw reads formed two identical32-read snapshots. At guest
29.444257s it reported command0000, PCI status0010, PMCSR0008 (D0), MSI0080
(disabled), and interrupt line/pin02ff (pinB, lineff). Memory decoding was off;
legacy INTx remained enabled with a pin, while BME/MSI/PME, asserted INTx,
PCI/PCIe errors/pending and link-training blockers were false. The keeper log
followed at29.457940s. No aperture, ACP power/clock, reset, wake, engine or
firmware state was observed or modified, and no PM readiness was asserted.
The full-system reset returned normally to SteamOS with BootCurrent0000 and
no BootNext. This is cold configuration evidence only, not an inactive owner,
audio, MMIO, D3 or S3 result. Saved evidence:
`results/deck-20261104/boot130/{native-ACP-proof-log.txt,diagnostic-result.json,stock-return.txt}`.
The immutable source/ELF freeze is `results/deck-20261104/acp-cold-config-1`;
the reviewed package/init diff is `results/deck-20261104/acp-cold-image-130-1`.

The first proposed image launches it after the four required cold graphics
checks, with all functions remaining D0 and no GPU/USB/PCI/ACPI power coordinator.
Init supplies the usual private PCI connection automatically:

```
native deck-acpcheck %cpu=0
```

Use a long-lived service, not `native-check`. It duplicates the exact PCI
endpoint before any LIST/OPEN traffic. Every explicit path after successful
duplication retains the session, quiet endpoint, uncertain lease and any
unexpected transferred handles until the planned full reset. It never retries
after a timeout, malformed/late reply, server refusal or completed observation.
The parent must keep the fixture and PCI server alive; process death is not a
checked cleanup/release protocol. There is no endpoint to gate a coordinator.

The actual encoded pcid transport accepts only LIST, exact0405 OPEN and the
CONFIG_READ whitelist below. OPEN only assigns pcid's existing client index;
it does not enable the device. LIST's count/payload and OPEN's exact echoed
inventory are checked. BAR0 must already be a nonzero aligned 32-bit
nonprefetchable 256 KiB resource, matching config; the other five BAR resources
and config words must be unused. Its assigned address is obtained from LIST,
not probed or sized. No shared bridge is opened.

| Width (bytes) | Configuration offsets |
|---|---|
| 4 | `00,04,08,0c,10,14,18,1c,20,24,2c` |
| 1 | `34,4a` |
| 2 | `3c,48,50,52,54,64,66,a0,a2` |
| 4 | `68,6c,70,74,88,8c,90,94,100,104` |

Each snapshot validates identity/revision/subsystem/raw multifunction header,
BARs and exact capability headers before the corresponding payload reads:
`48 -> 50 -> 64 -> a0 -> 0`, Vendor len8, PMv3 capabilities `c803`, PCIev2
ordinary Endpoint flags `0002`, MSI64 with one vector and no per-vector masking,
then VSEC at100/version1/id1/revision1/length10/no next cap. Fixed positions and
lengths exclude overlap. Unexpected/replaced/overlapping/malformed capabilities
refuse without following the new pointer or reading the replacement payload.
Only the Vendor length and VSEC headers are read; no vendor data at4b/4c/108/10c,
extended-cap scan, slot/root payload, MSI target address or BAR aperture is read.

Two complete snapshots must agree on immutable identity, resource, routing and
capability fields. Volatile command/power/interrupt/control/status differences
are reported explicitly as `state_changed`, retaining both raw snapshots.
Actual MSE, BME, I/O decode, D-state, PME, MSI, legacy IRQ and PCI/PCIe pending/error
facts are reported as blockers. D3, decode-off and active IRQ/BME are observations,
never permission to change state. No MAP_BAR, CONFIG_WRITE, MSI, IRQ, DMA, RELEASE,
MMIO, codec/controller command, AML method or SMN-index access exists in the
fixture. No reset, status acknowledgment, mask, power or clock write occurs.

Even a stable PCI snapshot with all familiar blockers clear always reports
`acp_power_clock_and_engines_unobserved=true`. ACP PGFSM/reset/clock/wake,
stream/DMA/DSP/SHA/ATU and firmware state remain unobserved. In particular ACP
SOFT_RESET0 would mean released reset, not HDA's held-reset contract. A future
PGFSM-only first read needs separate address/power/parent validation and review;
it is not included as an option here. ACP device `_PS0`/`_PS3`, shared AML SMN
and MP0 fence dependencies are not exercised by this fixture.

One five-second monotonic budget begins before endpoint duplication and covers
LIST, OPEN and both snapshots. Each reply deadline is the earlier of that shared
deadline and now+1s. A successful syscall reply arriving at/after either deadline
is rejected. Clock rollback is rejected. There are no unbounded request loops;
the post-report retention loop deliberately remains alive until reset. Scheduling,
logging and kernel syscall execution latency are not real-time guarantees, but
cannot authorize another request or accepted observation after the checked
deadline. Finite parent observation/reset timing conveys no readiness authority.

Expected logs start `0405 config-only cold observation`, then each permitted raw
`snapshotN cfgOFFSET/WIDTH=VALUE`. A complete observation logs both PCI fact
summaries and blockers. Any error logs `observation refused` and partial facts.
Both outcomes end in `retaining PCI endpoints/lease until reset`; no later PCI
traffic occurs. There is no success/ready ACK; native130's observation acceptance
does not add any hardware or power authority.

The 4096-byte test input is an exact extraction from the saved Stock
`results/deck-20261104/boot70/steamos-pci-and-recovery.txt` dump, SHA256
`ff9aec79b853f60fa1e5f64ce3bf6144ecf5756ba60c072f35bb5d5969a2c202`.
That initialized Linux state has command0006, PMCSR0008 and INTx enabled; tests
also explicitly construct decode-off/D3/interrupt/error and malformed states.
Those modifications are host fixtures, not native observations.

Checks, from `dross/` (reuse an existing isolated target directory):

```
cargo test -p deck-acpcheck --lib --tests --offline --target-dir TARGET_HOST
cargo clippy -p deck-acpcheck --lib --tests --offline --no-deps --target-dir TARGET_HOST -- -D warnings
cargo clippy -p deck-acpcheck --features native --bin deck-acpcheck --target x86_64-unknown-none --offline --no-deps --target-dir TARGET_NATIVE -- -D warnings
cargo build -p deck-acpcheck --features native --bin deck-acpcheck --release --target x86_64-unknown-none --offline --target-dir TARGET_NATIVE
```

Tests exercise actual encoded pcid requests/replies, the exhaustive read guard,
quiet duplication before OPEN, exact inventory/OPEN echo, capability payload
ordering and immutable comparison, raw blockers without device mutation,
five-second/one-second deadlines, late/malformed/handle/server/error replies,
uncertain server-side OPEN, permanent traffic stop and retained session lifetime.
