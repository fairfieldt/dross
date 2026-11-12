# Apple PMGR owner

This native service owns one validated T8112 PMGR state page. Private audio
and Wi-Fi connections can read or force on their fixed domains; the observer
connection can only read. No request contains a physical address, offset,
arbitrary domain identifier, reset, off, automatic-gating or sleep operation.

`powerd` remains the shared policy and suspend coordinator. This mechanism
supplies neither suspend admission nor an owner-quiesce/resume proof.

The kernel validates J413/T8112, the exact PMGR extent, twelve domain registers,
their phandles, parent edges and always-on markers against
`bootinfo::apple_pmgr`. It exports `hardware/apple-pmgr`, a single-consumption
capsule containing the first 4 KiB Physical resource. CPU release registers at
offset `0x34000`, other PMGR pages, DART and GPIO remain outside this grant.
The trusted service can reach other words on its page; its code restricts every
read/write to the twelve validated offsets. This is a trusted hardware-owner
boundary, not hardware-enforced isolation between individual 32-bit registers.

Route that capsule as `hardware` and create private channels named `audio`,
`wifi`, or `observe`. Audio permits I2C1/I2C3 and read-only GPIO power-state observation; Wi-Fi
permits APCIE_GP, shared
by Wi-Fi and Bluetooth. Parent domains are internal dependencies, never
independently selectable by clients. A `ready` channel is optional. GPIO has no force-on path, including inside the engine or MMIO write adapter.
There is no Directory registration or endpoint delegation to applications.

EnsureOn visits the selected parent closure in dependency order and requests
active state 15 with automatic gating disabled. It never writes reset or
device-disable bits and does not acknowledge the write-one-to-clear history
flags. Other controls, including minimum state, are preserved. Each node has
a 10 ms bound and the finite caller deadline bounds the entire operation.
Success requires a final active, reset-free dependency closure and a fresh
observation. A timeout or error after any potentially effective store poisons
further writes. Already-raised states and the mapped page remain held until
reboot; there is no inferred rollback. ReadState remains available and marks
that uncertainty. Disconnecting clients cannot turn domains off or stop the
owner. Forced-on domains may increase idle power until reboot.

The 32-byte `PGR1` request and 40-byte `PGS1` reply are a private native
mechanism protocol. Operations are ReadState and EnsureOn, with nonzero
monotonic request IDs and an absolute deadline at most two seconds away.
Messages carry no handles. Authority comes from the routed channel. Reply
validation checks operation, domain, ID, status, canonical payload and capture
time. A malformed reply or post-send timeout permanently closes that client
connection; it cannot consume a later stale response.

Register behavior follows [m1n1 `pmgr.c` at cf37927d](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/pmgr.c).
Domain data follows the MIT alternative of
[Linux `t8112-pmgr.dtsi` at 067c5c24](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112-pmgr.dtsi).
Linux's [PMGR driver](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/pmdomain/apple/pmgr-pwrstate.c)
also documents automatic gating, history flags and reset sequencing. Reset and
power-off sequencing have intentionally not been imported.

Qualification includes host fault-injection tests, negative DTBs through the
kernel's actual inventory validator, the pinned bootstrap DTB, and an AArch64
CPU guest running actual native channels/client/service with synthetic
registers. The CPU fixture under `tools/check` has no device authority and is
not M2 hardware power-transition evidence. Physical acceptance must separately
record the board observations, exact owner/kernel inputs and watchdog recovery.

The optional private `muted` endpoint and `deny`/`transport` capsules add a
one-shot post-deny ADMAC transaction. This is separate from Audio/Observe and
has no arbitrary EnsureOn selector. See [MUTED.md](MUTED.md) for the native
composition, exact retained boundary and qualification commands. The v2 PMGR
profile requires kernel and service rebuilt together; old binaries reject it.
