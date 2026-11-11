# Checked RTC recovery alarm

The LCD Deck's captured FADT declares DAY_ALRM=0x0d and MON_ALRM=0.
AMD PPR55772-A1 Rev3.08, printed368–369, defines registerD low6 as a BCD
date comparator: zero excludes date matching. Bit6 is a separate writable
scratch bit; bit7 is read-only Valid RAM and Time. The helper clears only
low6 when arming a short alarm and preserves the upper bits through arm,
readback and cancellation.

Primary references:

- [AMD FCH PPR55772-A1 Rev3.08](https://docs.amd.com/v/u/en-US/55772-A1-PUB_3.08), RTCDateAlarm and RTCC.
- [ACPI6.5 RTC alarms](https://uefi.org/specs/ACPI/6.5/04_ACPI_Hardware_Specification.html#real-time-clock-alarm).
- [Linux rtc-cmos.c at24a19b953e2a](https://github.com/torvalds/linux/blob/24a19b953e2a/drivers/rtc/rtc-cmos.c), serialized registerC consumption and alarm programming.

Generic ACPI allows unused day values as wildcards. The previous helper used
0xff, setting the FCH date field to0x3f and scratch bit6 to1. The correction
uses the hardware-specific documented zero encoding. This is not a confirmed
cause of boot98: that run produced no post-gate entry or resume evidence.
The host FCH comparator model demonstrates the documented comparison and
restoration behavior, not measured ASIC treatment of every invalid value.

`rtc-fire-check=1` is an optional awake-only diagnostic. Supply exactly RTC
ports0x70/2, the known `rtc-nmi-mask` policy, and CPU0. Run it as the sole RTC
owner before acpid starts. It arms+3s, consumes its own registerC flags, rejects
a premature alarm or AF without IRQF, and waits at most5s. Success requires
restoring every original alarm/control field and the FCH scratch bit, with
AIE off. It never writes clock/date registers, PM1, SLP_EN or an S-state.
The diagnostic does not establish PM1 wake routing or actual S3 recovery.

Use the optional exact ready acknowledgement to serialize ownership:

```text
channel rtc-fired
ioport rtc-probe 0x70 2
native deck-power @rtc-probe=rtc @rtc-fired=ready %rtc-fire-check=1 %rtc-nmi-mask=0 %cpu=0
require rtc-fired 8000 6465636b2d706f776572207274632d66697265642d726573746f7265640a
# Start acpid only after this require.
```

Init prestarts native services up to its first require. Merely placing a
native-check line before acpid does not establish that ordering. No ready
message is sent on timeout, validation or cleanup failure. A failed required
probe stops the boot before another RTC owner can start.

Expected success logs include elapsed time near2–3s, AF+IRQF bits0xa0,
the original and armed day bytes, and verified original-alarm restoration.
Other status bits from disabled interrupt sources may also be present.
The existing `rtc-check=1` mode still performs immediate+30s arm/readback/cancel
without waiting for an alarm. The modes are mutually exclusive.

Host tests cover the documented FCH date comparator, midnight rollover,
upper-bit/NMI preservation, actual modeled AF+IRQF, premature/unenabled flags,
timeout cleanup and existing interrupt-owner refusal. Evidence and frozen
ABI59 artifacts are in `results/deck-20261104/rtc-date-fix-1/`.

## Native awake firing accepted

Boot99 used the final main-integration dependency snapshot through e7f707b,
with SYSTEM_SUSPEND59. At0.260811s the probe armed+3s for23:39:16.
It observed fresh AF+IRQF in2,658,573us, flags0xb0, then verified restoration
of original controlB0x2 and day byte0x80. The exact fired/restored gate was
accepted at2.920686s, before acpid's ready gate at3.170835s.

Frozen deck-power SHA256 is
`b10e867b00e559f39980d0150cda61e4484b908b3e831df9c7e5fc162bc20c87`;
acpid SHA256 is
`32b6772b97fd55a3a92410677a0b65b266a6685bcb86bce515b2e1b2898f937d`.
The23 power and7 ACPI host tests passed. The same image passed the normal
graphics/window checks and an exact1MiB Ethernet round trip. Raw proof and
acceptance are in `results/deck-20261104/boot99/` and copied beside the frozen
RTC artifacts. No physical S3 or manual input test occurred. This establishes
that the corrected awake alarm fires; it does not prove boot98's cause or
the PM1/firmware/CPU path for waking from S3.
