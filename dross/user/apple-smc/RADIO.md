# J413 radio group

`apple_smc::radio` is a private mechanism for the trusted Wi-Fi/Bluetooth group
sequencer. It does not provide a public radio service. The existing sole SMC
owner retains its mailbox, SRAM and firmware epoch; no second raw owner,
generic key access or application control endpoint is introduced.

The only GPIO is decimal13, key `gP0d`. Hexadecimal13 would mean a different
key, `gP13`. Wi-Fi and Bluetooth share this line. The caller must hold actual
AP166 PERST asserted before **every** EnsureOn. The protocol contains no
Boolean or other field that could substitute for that physical prerequisite.
The SMC service cannot verify AP166. Root must not route/use this endpoint
until the group sequencer and validated platform capability establish it.
Link-down alone is neither reset assertion nor a power/quiescence proof.

## Native admission

The optional bootstrap handle `radio` belongs only to that group sequencer.
The owner also requires these trusted kernel/supervisor-derived values:

| Value | Required value |
| --- | --- |
| `chip` | `33042` (`0x8112`) |
| `board` | `apple,j413` |
| `radio-profile` | `j413-gp0d-v1` |

The kernel supplies `apple-smc-chip`, `apple-smc-board` and
`apple-smc-radio-profile` only for J413/T8112. Init maps those values into this
bootstrap. Missing/wrong
identity or a wrong-type/insufficient-rights endpoint closes only `radio`
before any radio-key transaction. Existing MTP and battery service remain.
The old `gpio` route is still restricted to8/24 with its existing pulse words
and timing. Its admission does not include13.

The reusable library has no runtime feature by default when consumed with
`apple-smc = { path = "...", default-features = false }`. The default package
build still enables the native owner's runtime and executable.

## Source contract

All command definitions below are pinned to Aurora Linux
[`fc0a0695` GPIO](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/gpio/gpio-macsmc.c),
[`macsmc.c`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/mfd/macsmc.c),
[`macsmc.h`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/include/linux/mfd/macsmc.h)
and the
[`J413 board`](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/arch/arm64/boot/dts/apple/t8112-j413.dts).

Keys are packed as big-endian FourCC integers; scalar command bytes in SRAM
are little endian on this platform. GetKeyInfo (`0x13`) supplies six SRAM
bytes: size, four type bytes, flags. This first cohort requires size4,
`ui32`, and READABLE|WRITABLE (`0xc0`); additional flag bits do not change
the policy. The actual ReadState probe on hallow reports
`[04,75,69,33,32,f0]`: size4, `ui32`, flags `0xf0`, output mode1 and latch0.
That is this firmware's observed interface, not evidence that every firmware
uses that type. A mismatch reports UnavailableMetadata and is sticky. There
is no fallback to a guessed `ioft`, `hex`, width or byte order.

ReadState is not raw SMC READ_KEY. It uses RW_KEY (`0x20`): writesize4 in
bits31:24, readsize4 in23:16, and a fixed four-byte selector in shared SRAM.
The returned scalar is inline and must report exactly four bytes in SMC_SIZE.
Its direction selector is `3<<24`; output is bit0 of the response. Then
`1<<24` queries the output latch, or `2<<24` queries an input. Query failure
does not infer output mode or fall back to an IRQ/config command. Only known
mode/value bits0/1 and canonical level0/1 are admitted; unfamiliar results
remain unavailable. These queries select a function using a write/read
transport; they do not select a raw register or program a pin mode.

EnsureOn observes metadata, output mode and current latch first. Input mode
is refused. Already-high output needs no write. Otherwise exactly one
WRITE_KEY (`0x11`) carries `0x01000001`; the MTP pulse `0x10001` is never used.
The write result is status, not an inline byte count. A new mode query and
output-latch query must both succeed and show output/high before success.
EnsureOff is the mirror (below). There is no reset, pulse, direction change,
automatic retry or rollback.
Raw latch/mode observations do not prove analog voltage or radio readiness.

## Private protocol and client

Use `radio::Client::new(Handle)` with one fresh privately routed channel;
actual kernel Channel type and READ|WRITE|WAIT rights are checked. Calls are
`read_state(deadline:u64)` and `ensure_on(deadline:u64)`, returning
`Observation { raw_mode, raw_level, started_ns, finished_ns }`. The window is
conservative and serial, not an atomic hardware snapshot. `output()` and
`high()` inspect only those raw query results. `ClientError` distinguishes
transport loss, invalid reply, explicit rejected status with uncertainty,
and sticky Lost. Every post-send timeout or mismatch loses the client
connection permanently; the caller must not retry a possibly applied write.

Requests are exact32bytes: `RGQ1`, `u16 operation` (ReadState0, EnsureOn1, EnsureOff2),
two zero bytes, nonzero increasing `u64 id`, absolute `u64 deadline`, eight
zero bytes. The finite caller deadline is at most2s away. No attachments,
pin, key, level, proof or physical address is accepted.

Replies are exact48bytes: `RGP1`, echoed `u16 operation`, two zero bytes,
echoed `u64 id`, `i32 Status`, `u32 flags`, `u64 started_ns`, `u64 finished_ns`,
`u32 raw_mode`, `u32 raw_level`. Flags bit0 means uncertainty; all other bits
are zero. Errors contain no observation data. Success cannot be uncertain;
EnsureOn success must show output/high; EnsureOff success must show
output/low. EnsureOff writes `(1 << 24) | 0` (gpio-macsmc's set with value 0)
only when the latch is high, then re-reads mode and latch like EnsureOn. The
caller asserts AP166 PERST and stops the link before EnsureOff, as before
EnsureOn; apple-pcie-link uses it to power the group off and on again. The client validates correlation,
canonical shape and capture time within its caller deadline and rejects a
sample older than its request. An uncertainty flag is never a stop/reclaim
token; all raw ownership remains in the service regardless of the flag.

## Scheduling and retention

The pure engine emits at most one SMC transaction per step and checks one
caller-wide monotonic deadline before and after every completion. Main skips
radio during the unchanged MTP two-write pulse turn. When a radio transaction
executes, battery/thermal commands wait until a later turn; their endpoint
service and the normal non-radio behavior remain intact. SMC requests remain
globally serialized, and metadata is copied before another command can reuse
SRAM. This adds no polling or firmware call when `radio` is absent.

Missing/mismatched metadata, invalid result shape, firmware error or late
completion poisons this radio engine. It cannot issue another command.
After a possible high write, uncertainty is retained even if readback or
reply delivery fails. Disconnect does not cancel an accepted operation or
release the rail, and there is no destructor hardware action. SMC transport
timeout/correlation loss explicitly parks the raw owner with all capabilities
and mappings, without further SMC work. It does not invoke the runtime panic
handler, which exits the process. General RTKit assertions or a synchronous
device abort are not caught by this adapter and still require the outer
watchdog/reset custodian; no stop proof follows from process failure.

The native radio adapter uses one sticky monotonic clock across SRAM, SMC
receive and checked RTKit publication. It checks before and after SRAM and
mailbox I/O, including each TX word. Mailbox-full expires within the caller's
deadline without the legacy sender's panic path. Initialized RTKit traffic is
limited to known bounded messages; unexpected negotiation, buffer requests or
crash traffic retain the owner rather than adopting new DMA state. These
changes apply to the radio path; legacy boot/MTP/battery behavior remains.
A preparation timeout publishes no command; a possible high write is still
retained conservatively. The owner
logs `gP0d`'s exact six metadata bytes, type, size and flags once, including an
unavailable firmware status. That diagnostic does not change strict admission.

## Qualification

The standalone harness compiles the production `src/radio.rs` and exercises
exact command projections, metadata/count/correlation checks, one-transaction
steps, input refusal, idempotence, failures at every write/readback stage and
caller deadlines. Its native CPU fixture runs the real Client/Service over
kernel channels with an explicit synthetic Source. It checks malformed
attachments, wrong object type, post-send timeout, correlation loss and
retention after client disconnect. No physical SMC, GPIO or PERST is available
to that fixture; synthetic high-write success is not hardware evidence.

The separately built `smc-radio-statecheck` takes exactly one bootstrap handle,
`radio`, and issues only ReadState. It logs raw mode/level with capture times,
or an explicit rejected status and uncertainty. Exit0 means a canonical state
or unavailability report was received; it is not metadata/radio acceptance.
Transport/protocol loss exits2 without retry. It has no MMIO, SMC SRAM,
PERST or group-sequencer capability. The CPU fixture executes this actual
reporter against both known state and mismatched metadata and verifies zero
high writes during those reports. Root owns its future physical source probe;
EnsureOn is not part of that reporter.

```sh
python3 dross/user/apple-smc/tools/radio-check/check.py \
  --base dross/target/apple-m2-desktop \
  --work target/apple-smc-radio \
  --evidence <primary-results-directory>
```

The qualifier checks the reusable host library and actual native owner,
then imports hash-verified same-checkout kernel/init for the CPU fixture.
It rebuilds neither kernel nor SDK. Primary records are under
`results/apple-m2/20261110-preflight/radio-smc/` in the primary checkout.
`native-1/` records actual metadata/ReadState, working USB Ethernet/SSH and
installed-m1n1 watchdog recovery. The separate `wifi-link/native-1/` epoch
records AP166 assertion, EnsureOn returning mode3/latch1, refclk acknowledgments
and link UP. Its preflight mode/latch were checked but not printed; the earlier
epoch's low latch is not a same-epoch measurement. No analog rail-voltage proof,
sleep, whole-owner drain, Bluetooth protocol or Wi-Fi data path is implemented
here.
