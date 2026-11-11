# J413 audio codec inventory

See [the protected-speaker integration design](PROTECTION.md) for the actual
MCA/ADMAC/NCO/DART dependencies and independent mute boundary. The passive
`nco` helper implements source-checked clock math only; it enables no device.

This is the trusted native owner's bounded identification transport. It has
no playback service, speaker-enable operation, DMA, MCA, codec reset, GPIO
write, page/book selection or speaker-protection claim. The four codec
addresses come from the pinned J413 board description, not silicon nodes
discovered in the current bootstrap FDT.

The separate [controller-only gate](CONTROLLER.md) has its own diagnostic
program, `apple-audio-controller-check`. It masks/reset-configures controllers
only while shutdown remains observed low. The ordinary `apple-audio` entry
and its codec-admission rules remain unchanged.

The kernel validates J413/T8112, both exact I2C extents, their 24 MHz fixed
reference clock, default pinmux tuples and the shared PMGR dependency graph
before creating `hardware/apple-audio`. The capsule contains only I2C1 and
I2C3's first 4 KiB as writable Physical resources, and AP pinctrl's first
4 KiB as a read-only Memory handle. The latter cannot derive a writable pin
mapping. A separate private `power` endpoint belongs to the sole PMGR owner.
Before any physical read, the native adapter requires actual `AccessDenied`
from writable map attempts on both that handle and its `VM_MEMORY` descendant.
The underlying device Memory object is intrinsically writable; the handle
ceiling, mapping permissions and inherited ceiling enforce this restriction.

Before reading the AP bank, the native owner requires a fresh read-only GPIO
power observation: target and actual state 15, no uncertainty, automatic
gating, parent-off, reset or disable. It never requests GPIO EnsureOn. In the
ordinary inventory path, AP113/112
and AP54/53 must actually have mux1 and input enabled. Shared AP88 must already
be GPIO output high. Low or unknown AP88 state is an unmet prerequisite; no
controller initialization or codec request follows. Hardware shutdown disables
I2C according to TI; this crate never releases shutdown.

After shared I2C EnsureOn and a fresh pin observation, an idle controller is
initialized using the pinned Linux polling path: interrupts masked, divider 15
for 100 kHz, source-defined FIFO clear/unjam bits, and controller enable for
revision 6 or newer. This **discards inherited controller FIFO data and sticky
status**. It does not reset or program any codec. A busy/jammed or unsupported
status causes refusal before those writes. Each transaction has a 100 ms
absolute deadline plus an independent poll-count bound.

The passive preflight also reads MCNT `0x08` (four FIFO counts) and SADDR
`0x10` (slave-address/direct-mode control), using pinned m1n1 definitions.
The subsequent passive run observed both values0. Their values do not
authorize initialization or change the conservative status mask. In particular,
the observed SMSTA `0x10106` remains an unsupported initialization state.
Neither MCNT nor SADDR is in the native write whitelist; reading them consumes
no receive FIFO entry.

Only combined single-byte register reads to the fixed addresses are exposed:
I2C1 `0x38/0x39`, I2C3 `0x3b/0x3c`. The wire sequence is a register-pointer
write, repeated START and one-byte READ+STOP; it is not SMBus block framing.
The probe reads PAGE `0x00`, requires 0, reads BOOK `0x7f`, requires 0, then reads
REV_ID `0x7d` and PWR_CTRL `0x02`. It never selects another page/book or clears
latched codec faults. Revision/PG and mode bytes are observations; generic
TAS2764 reset value `0x30` is not asserted to identify Apple's SN012776.

Any partial transfer, missing completion, timeout, NACK, arbitration loss,
clock failure, empty receive or MMIO error poisons that controller. It does
not retry, reset a possibly active bus, infer stop or roll back power. The
native process retains all handles and mappings for the epoch on success
and failure. Raw snapshot fields are measured at different times; they are
not an atomic hardware snapshot or a mute/quiescence proof.

Host tests inject FIFO side effects and partial writes, deadlines, stale
completion, wrong pin state and failed reads. Integration tests execute the
production kernel validator on independent positive/negative FDT streams.
Qualification also sets `DROSS_AUDIO_TEST_DTB` to the pinned host-setup DTB;
ordinary host tests do not require a build cache.

Provenance is retained in `results/apple-m2/20261110-preflight/audio-hw/` in the
primary checkout. Source-derived transport and GPIO definitions are GPL2-only:

- [Asahi Linux `6ba0637d` I2C core](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/i2c/busses/i2c-pasemi-core.c)
  SHA256 `79fba3545729becc1c42f9706f01e5fd782dc06b152a219739d07ca5eeb98181`.
- The same revision's I2C platform driver, GPIO driver, `t8112.dtsi`,
  `t8112-j413.dts`, `tas2764.c` and `tas2764.h` define clock, pin, board,
  codec and power bindings. Full paths and hashes are in the source record.
- [m1n1 `cf37927d` I2C code](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/i2c.c)
  independently confirms FIFO flags. Its SMBus block-count byte is not used.
- [TI TAS2764 SLOS998A](https://www.ti.com/lit/ds/symlink/tas2764.pdf),
  sections 8.5.1 and 8.9.4/6/100/102, documents shutdown and the read addresses.
  SN012776's undocumented differences are not implemented by this probe.
