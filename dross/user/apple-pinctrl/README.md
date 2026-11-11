# J413 radio reset owner

This trusted native owner controls only AP GPIO166, the active-low reset line
for J413 PCIe port00. It has one bootstrap-admitted private endpoint for the
trusted Wi-Fi/BT sequencer. There is no broker service, arbitrary pin or level
argument, speaker control, or AP88 access.

The kernel checks the J413/T8112 board, AP bank with 213 pins, GPIO power-domain
identity, and exact port00 reset tuple before issuing the first 4 KiB of the
AP bank. That page contains other pins: page granularity makes the owner part
of the trusted hardware boundary. The native adapter accesses only word166.
An absent legacy `pwren-gpios` binding stays explicit; it does not grant or
synthesize SMC GPIO13 authority.

`Client::new` takes sole custody of a fresh private endpoint on success. Its
three operations take absolute monotonic deadlines: `read_state`,
`assert_reset`, and `deassert_reset`. Each physical access requires a new
shared PMGR `ReadState(Gpio)` result showing target and actual state15, no
AUTO, RESET, DISABLE, PARENT_OFF, or uncertainty. This owner never enables
or resets the GPIO power domain. Time is checked after power replies and
physical accesses, and before publishing an operation result.

Assertion performs one source-defined masked store selecting GPIO/output-low.
The mask changes only PERIPH[6:5], MODE[3:1], and DATA[0], preserving input
enable, pulls, drive strength, and every other pin word. Locked pins and active
IRQ modes2–6 are refused. A fresh exact readback establishes this owner's
assertion; an inherited low latch alone does not. Deassertion requires both
that ownership and another actual low/output readback. The caller supplies
the rail/clock and 100 ms sequencing delays; this owner does not infer them.

Unexpected changes, access-time clock failures, or an uncertain store/readback
make the owner permanently refuse further operations. The mapping, memory,
power endpoint, and state remain retained. Endpoint loss or `Drop` does not
reset, roll back, release hardware, or prove quiescence. There is no owner-stop
or suspend protocol in this first cohort.

The standalone workspace and lockfile keep qualification separate from shared
workspace builds. Host tests inject power changes, access delays, register
changes, and possibly committed failures. `apple-pinctrl-check` exercises the
real native Client/Session transport against synthetic registers and power;
that fixture is not a physical GPIO or powered-link acceptance test.

Source provenance: GPL-2.0-only. Register definitions, GPIO direction-output
mask, and output value follow [pinctrl-apple-gpio.c](https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/pinctrl/pinctrl-apple-gpio.c),
especially lines47–66 and250–258. The pinned file SHA256 is
`9e387713c4443d0af50fde108ae46d35e2f57adc2738c005b3de5bf8d4c7533c`.
Board binding and power checks are independently exercised against the pinned
bootstrap device tree. Qualification commands, hashes, and logs are archived
under `results/apple-m2/20261110-preflight/pinctrl/` in the primary checkout.
