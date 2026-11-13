# Checked Apple restart candidate

This is a source/CPU-qualified, private, one-use restart path. It is not a
desktop shutdown implementation or an Apple sleep backend. No physical restart
has been accepted. The existing public OPWR, Deck coordinator and x86 shutdown
paths are unchanged.

`powerd::restart` sequences the trusted init inventory before the Apple SMC
backend. Init creates that private inventory channel only on the kernel-derived
`apple-smc-chip=33042`, `apple-smc-board=apple,j413` platform and when the powerd
launch actually wires `smc-restart`. It injects the endpoint itself; an init.conf
`supervisor` argument is refused. Old boots without that wiring keep their
existing behavior. There is no new kernel/ABI/schema or public operation.

The first supported inventory is deliberately exact: init plus live
`apple-smc`, `powerd` and `power-restartcheck`, started from trusted boot modules.
Only those resolved programs, fixed handle roles and SMC mapping values are
admitted. The fixed requester has only its transition channel. No Unix
personality, mounted filesystem, automatic PCI driver, selftest process,
include, hosted application, broker, native-check or other hardware owner is
permitted. Duplicate/missing launches, failed startup, extra authority and a
dead Process all refuse the seal. Init retains independent, type-checked Process
handles and refuses further launches after the request is consumed.

This is a trusted static graph proof, not a kernel-wide process enumeration or
a revocation of SPAWN from arbitrary programs. The admitted executables do not
launch children or accept executable authority. Full desktop applications and
dynamic launchers cannot use this inventory. Existing inherited firmware,
kernel state and allocations remain retained until machine reset; they are not
reported as stopped or reclaimed.

The current `unixd::vfs::unmount_all` returns `()` and logs individual unmount
failures before continuing. It is not a clean unmount acknowledgement. Even a
read-only FSD/Unix graph is therefore refused by this first path. A future
filesystem participant must close admission, drain work, complete checked sync
and unmount, and return a finite epoch-bound result for every mount. SYNC alone,
process exit, a read-only label or closing a client channel is insufficient.

The existing init AGX refusal remains intact. No software queue/client/realm
drain is promoted to static firmware/RTKit/UAT or whole-owner stop proof. The
new path does not call `drain_graphics` and then assume that other owners stopped.
It refuses the entire nonminimal graph before any SMC restart command.

The separate `2b5fb20d` / `a85f0077` AGX owner-stop experiment is held out of
this integration. Its `drain_graphics()` sends private epoch-bound `AGXSTOP1`
from the ordinary `native-shutdown` request handler, then returns refusal.
The owner closes factory/submission admission, loses application realms, and
attempts their bounded retirement before replying Busy or NotSupported; its
static firmware/RTKit/UAT graph stays retained. Returning to the live OS after
that irreversible partial stop would break the previous pre-teardown refusal.
A future one-way terminal transaction must retain owner and memory custody on
every failure and never resume ordinary application admission. That distinct
contract, reset-domain coverage, and physical reset qualification remain open.
The experimental source and its research remain preserved in Git; no stop
channel is wired into this candidate's ordinary shutdown flow.

## Private routes and custody

Each request is exactly32 bytes: four-byte route magic,4zero bytes, nonzero
`u64 epoch`, absolute monotonic `u64 deadline`,8zero bytes. All numbers are LE;
there are no attachments. The original finite deadline is at most2s ahead and
covers inventory send/reply plus every SMC command. Clock regression, expiry,
wrong correlation or owner loss prevents subsequent phases, without extending
or rebasing the deadline.

| Private bootstrap route | Request/reply | Authority |
| --- | --- | --- |
| requester `control` → powerd `transition` | PRQ1/PRP1 | One fixed restart request |
| powerd `supervisor` → init-owned service | PIQ1/PIP1 | Seal and check the exact live inventory |
| powerd `smc-restart` → SMC `restart` | SRQ1/SRP1 | Fixed MBSE metadata/warning/restart sequence |

Replies are exactly32 bytes: reply magic, signed `i32 status`, echoed epoch,
16zero bytes, no attachments. Status0 is inventory-seal acknowledgement on PIP1
and final-command acknowledgement on SRP1/PRP1; it never means reset completion.
Other statuses are Unsupported−1, Busy−2, Invalid−3, TimedOut−4, Hardware−5.
The two backend channels are private authority owned by powerd, not offered
through Directory, existing OPWR status or existing OPWR control. Channel WRITE
rights alone do not select this policy. Native constructors check actual
Channel type and READ/WRITE/WAIT. The trusted powerd is the ordering boundary;
the SMC actuator endpoint must never be forwarded directly to applications.

Before possible inventory publication the coordinator records retained state.
Once a valid terminal request is consumed, powerd stops all telemetry/client
progress and parks after replying or losing its peer. It offers no retry,
cancel, reconnect, unseal, exit or resource release. The coordinator's retained
backend and init's sealed Process inventory survive Drop. Even an acknowledged
final command leaves both retained. Control peer loss is not cancellation.

The sole SMC owner completes any command already in progress before servicing
restart. Once restart metadata begins, no GPIO, radio, lid, battery or thermal
command can follow. All three fixed operations run serially under the original
checked RTKit clock/deadline. Uncertain send, unknown notification, reply
correlation loss or deadline failure parks the raw owner. Known lid
notifications are demultiplexed without completing a command or extending its
deadline. A definite firmware or metadata refusal also parks this terminal
epoch. There is no second owner and no raw-key API.

## Source-backed SMC sequence

Pinned Linux commit `067c5c24cef23d913b67eaaf71ae67e7169a6620` supplies:

- [macsmc-reboot.c](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/power/reset/macsmc-reboot.c): restart warning is MBSE=rest; actual restart is MBSE=phra. The warning alone does not reset the machine.
- [macsmc.h](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/include/linux/mfd/macsmc.h): FourCCs are natural-order u32; WRITABLE is bit6.
- [macsmc.c](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/drivers/mfd/macsmc.c): writes copy native u32 bytes into SRAM and send WRITE_KEY with size4 and write-size0.

The candidate first queries MBSE metadata and additionally requires size4 and
WRITABLE. Its type is recorded, not guessed or interpreted. On A64 LE, the
fixed SRAM byte sequences are `tser` then `arhp`; the message key is0x4d425345.
Metadata uses GET_KEY_INFO0x13; both writes use WRITE_KEY0x11. All16 transaction
IDs are qualified against the compiled pinned C expression and FourCC macro.
Write replies are firmware status, not an invented inline read length.

Linux enters atomic mode for its final kernel callback and disables NTAP there.
This userspace backend has one serialized polling owner and checked notification
handling, so it does not copy the kernel atomic switch or add NTAP writes.
It also omits PMU/NVMEM boot-stage/error/shutdown-flag writes. The same SMC
endpoint also accepts `SOQ1` (offw, off1) for the end-of-session route in
[POWER.md](POWER.md); no sleep/slpw/susp or key enumeration change is exposed.
Actual MBSE metadata/firmware acceptance and this reduced sequence on hallow
remain physical qualification questions.

## Qualification and the next native gate

`tools/check-restart.py` builds the actual services and init, checks A64/RV64/x86,
compares48 C/Rust command rows, verifies static raw/compact ELFs and every guest
bundle payload, then runs the actual service/IPC fixture on1and4 CPU HVF guests.
The fixture has executable Memory only; children receive explicit private
channels. SMC commands are an identified fixed model. No raw SMC/MMIO, DMA,
filesystem or physical power capability is supplied. Tests cover owner death,
wrong epoch, deadline/clock faults, endpoint/attachment/type/rights failures,
refusal before SMC, exact order, one-use retention and control-peer loss.
The guest's ordinary QEMU exit is cleanup, not normal SMC reset or sleep proof.

Root must review/adopt the source and compose a separate minimal RAM-only
physical packet with the exact three processes, inert GPIO peer, private
channels and fixed SMC mailbox/SRAM grants. No audio preflight or other owner
is required for this reset-only experiment. An independent60s watchdog must be
armed externally and never fed by these services; UART/m1n1 observation must
distinguish a restart before expiry from watchdog recovery. Automatic return to
the installed m1n1 is required. The child implementation lane performs no
hardware action. A missing command reply followed by reset is distinct from a
command acknowledgement, and neither a watchdog expiry nor a successful return
to m1n1 accepts sleep or full desktop shutdown.

For sleep dependencies see [SLEEP.md](SLEEP.md).
