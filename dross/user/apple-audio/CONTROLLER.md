# J413 controller-only audio gate

`apple-audio-controller-check` is a separate nonreturning diagnostic entry.
It never calls codec inventory or legacy `initialize`, and produces no
`pins::Ready`, initialized codec transport, playback service or protection
lease. The ordinary `apple-audio` entry and its conservative `KNOWN_STATUS`
rules remain unchanged. Source/CPU qualification is not physical acceptance.

## Why this separate step is coherent

Pinned Linux `pasemi_i2c_common_probe` reads REV, writes IMASK0, then calls
`pasemi_reset` before registering the I2C adapter/children. It does not write
SMSTA or the transmit FIFO. The platform divider helper calculates15 for the
existing 24 MHz reference and100 kHz bus. `pasemi_reset` writes the complete
CTL word: MTR|MRR|UJM|divider plus EN for revision6, giving `0xf0f`.
OpenBSD independently resets its controller before child registration.

Controller reset is distinct from releasing amplifier SDZ or sending an I2C
request. The TI reference describes codec I2C as unavailable in hardware
shutdown. It does not require a live codec to reset the host controller.
This justifies investigating the source-defined controller operation while
the already-low shutdown pin stays low. It does not prove SN012776 electrical
behavior or shutdown timing. UJM enables the controller's auto-unjam machinery
and may affect bus lines; absence of FIFO TX stores is not electrical quiet.
There is no speaker-output or physical-mute guarantee from a latch readback.

## Exact admission and writes

One engine owns both existing I2C mappings and the private Audio PMGR endpoint.
Before every controller read and immediately before each store it obtains
fresh PMGR **ReadState** for GPIO and that I2C domain. Both must already have
target/actual15 with no automatic gating, parent-off, reset, disable or
uncertainty. Owner timestamps must fall inside the actual request interval.
The GPIO bank is not read until those power checks pass. This path never
calls EnsureOn or writes PMGR, NCO, MCA, ADMAC or external clock controls.

Every admission reads all five observed AP pin words. Both I2C pin pairs must
remain mux1/input enabled; AP88 must remain GPIO output low. Every raw pin
snapshot must equal the first admitted snapshot, including unrelated bits.
Read-only direct/derived pin mapping controls are the existing owner checks.
The trusted whole-page AP166 and PMGR owners remain in the platform TCB;
repeated observations are not a lock against malicious raw-page holders.

Before any store, **both** controllers must freshly match the actual passive
profile: REV6, CTL `0x904`, SMSTA `0x10106`, IMASK0, MCNT0, XFSTA0, SADDR0.
Another revision, inherited divider, status, FIFO count, slave/direct mode or
unknown value is refused. This narrowly permits the measured state for a
controller-only operation; it does not add `0x106` to transaction status
admission or infer its low-bit write semantics.

The entire fixed write ledger is:

| Controller | Offset | Value | Operation |
| --- | --- | --- | --- |
| I2C1 | `0x18` | `0` | Mask interrupts |
| I2C1 | `0x1c` | `0xf0f` | Source reset/configuration |
| I2C3 | `0x18` | `0` | Mask interrupts |
| I2C3 | `0x1c` | `0xf0f` | Source reset/configuration |

CTL includes a local bus divider change4→15. EN and UJM were already set in
the measured inherited `0x904`; the operation issues MTR/MRR reset requests.
Native stores accept only the two typed offset/value pairs. A shared sticky
clock covers every owner call, pin/controller read, fence and possible store,
under one finite2 s deadline. The native final store boundary checks the clock
after its device fence and immediately before and after the store.

Readback requires CTL EN/UJM/divider bits to equal `0x90f` under mask `0x9ff`,
with no bits outside known CTL `0xfff`. Only the source-named MTR/MRR request
bits `0x600` may read set or clear; no lifetime is assumed for them. All other
snapshot fields must retain the exact admitted values, including SMSTA
`0x10106`. The code does not acknowledge or clear SMSTA, read a receive FIFO,
write TX/SADDR, or infer that opaque low bits are W1C. Both controllers receive
a final fresh audit after all four stores.

Any failed prerequisite or changed readback stops the one-shot engine. A
possibly effective store marks custody retained before execution. Timeout,
clock regression, I/O error and successful configuration never authorize a
late store, retry, rollback, codec transaction or teardown. The entry parks
with all mappings and PMGR custody until the root runner resets the epoch.

## Checks and next physical acceptance

`tools/controller-check/check.py` compiles the actual pinned Linux probe,
reset and divider functions against ordinary RAM stubs. The adapter stub
asserts both source stores precede child registration. Its four-store ledger
must exactly match the production engine. Host tests inject failures and
clock faults at every operation, check fresh power/shutdown guards, reject
every preflight field mismatch, preserve strict post-state admission and deny
reuse. `check-cpu.py` executes that production engine and store boundary in a
four-core ARM64 RAM guest, including partial-store and expired-fence ledgers.
Neither test substitutes for real MMIO, PMGR/pin observations or speaker
protection. Evidence is under
`results/apple-m2/20261110-preflight/audio/controller-configure-source-2/`.

The root must review the frozen source/native artifact before any physical
run. A hardware pack must spawn exactly one audio hardware/PMGR owner: this
diagnostic replaces the ordinary inventory process for that epoch. Actual
acceptance requires the read-only pin mapping denials; fresh raw power/pin
observations; the exact preflight profile on both controllers; precisely four
stores and their source-defined readbacks; unchanged AP88-low/SMSTA/counts/
slave/direct state; no codec/NCO/MCA/ADMAC/DMA operation; continued wired host
access; and observed installed-m1n1 recovery before the runner releases its
own lease. A different post-status is a retained observation requiring review,
not permission to expand a mask or send a codec request.

## Primary references

Linux pin `6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434`:
[common probe and reset](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/i2c/busses/i2c-pasemi-core.c#L74),
[platform divider](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/i2c/busses/i2c-pasemi-platform.c#L21),
[codec shutdown/startup](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/sound/soc/codecs/tas2764.c#L902).
Independent sequence:
[OpenBSD attach](https://github.com/openbsd/src/blob/891a370a6a2c9a3a769c31957a3e71d930cb05ec/sys/arch/arm64/dev/apliic.c#L118).
Read-only mode/FIFO/status interpretation:
[m1n1 I2C definitions](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/hw/i2c.py#L16).
Vendor reference:
[TI SLOS998A sections8.5.1 and8.9.11](https://www.ti.com/lit/ds/symlink/tas2764.pdf).
