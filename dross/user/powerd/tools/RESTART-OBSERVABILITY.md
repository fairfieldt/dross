# Minimal restart trial observations

The first production-init trial remains the closed RAM-only `apple-smc`,
`powerd`, `power-restartcheck` graph. The inherited framebuffer console needs
no extra process or device capability. Capture the physical display continuously
from before native handoff through reset, independently of the guest. Confirm
that the native kernel boot line and init readiness lines are readable before
interpreting later output. A camera pointing elsewhere or the m1n1 proxy log
alone does not provide this observation path.

The added receipts have fixed count and bounded content, formatted into a
192-byte stack buffer without userspace allocation. They add no wait,
retry, deadline extension, persistent state, reset operation, or admission waiver.
The existing two-second absolute deadline still applies to the entire request;
the raw SMC adapter rechecks it after logging. Logging overhead can cause a
request to refuse at its original deadline.

| Captured receipt | What it establishes |
| --- | --- |
| `terminal startup ready` / `failed` | Init finished its configured startup checks with that result. Existing `wait` / `require` output identifies EOF, timeout or wrong readiness bytes. |
| `terminal inventory refused Startup` | Failed readiness prevented SMC admission. Other blocker names identify configuration refusals. |
| `terminal child Smc/Power/Requester unavailable ...` | A retained Process check found that role unavailable before inventory acknowledgement. |
| `terminal inventory status=CommandAcknowledged` | The exact graph and retained Process checks passed inside the request deadline. This is not DMA stop proof. |
| `SMC restart: Metadata/Warning/Restart attempt ...` | The adapter reached the named fixed command, before attempting mailbox publication. |
| `... mailbox posted ...` | Checked RTKit publication returned after both TX words, fences and deadline checks. This is not firmware acknowledgement. |
| `... response ... raw=...` and `... decoded=...` | A response with matching endpoint and command ID was observed and decoded. Metadata bytes are separately recorded. Warning and restart writes are distinct. |
| `powerd: terminal status=...` / requester result | The coordinator returned that status. The requester may instead report PeerClosed or TimedOut if powerd died or never started. |
| `panic on cpu ...` | Kernel panic was observed. Reject the run as SMC-reset qualification. |
| `aarch64: platform watchdog reset fallback` | The kernel entered its already-existing Apple watchdog reset path. This can follow panic or System reset; reject an SMC-only reset interpretation. |

User LOG records enter a RAM ring and a deferred console queue. They are not
synchronously flushed before SMC writes. Reset may happen before the final
`mailbox posted`, response or decoded receipt is visible. The emergency panic
and watchdog messages try the framebuffer lock without waiting; another CPU
can prevent framebuffer delivery. The RAM ring is not persistent across reset.
Consequently an absent marker does not prove that a branch was not executed.
Re-enumeration, a quick reset, or a captured final command attempt alone cannot
distinguish SMC reset from panic/watchdog reset or establish reset causality.
The existing `sys::log_written()` is not used: its kernel wait calls
`drain(usize::MAX)` before checking the nominal one-second end, so it does not
offer a strict deadline-aware delivery fence under arbitrary log production.

Positive command receipts plus readable continuous display capture can diagnose
startup/refusal and acknowledged-command runs. They do not yet supply a complete
reset-cause proof. The separate compile-time
[qualification kernel](RESTART-KERNEL-QUALIFICATION.md) removes the known kernel
watchdog-reset alternative and permits a bounded useful trial without first
requiring a lossless console. That narrower result is distinct from definitive
reset-cause proof. Do not invent a RAM/persistent marker or infer complete reset
cause from elapsed time. The external recovery watchdog remains recovery only,
not whole-DMA coverage.

## UART decision and pinned inputs

The canonical J413 DTB input has SHA-256
`b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577`.
Its preprocessed DTS selects `serial0` at `0x235200000`, with
`apple,s5l-uart`, 32-bit registers, a 4 KiB region, two reference clocks and a
PMGR power domain. Kernel `Board::read` currently accepts PL011 and requested
GENI consoles; this Apple node therefore yields no native UART backend.

[Linux DT at 067c5c24](https://github.com/torvalds/linux/blob/067c5c24cef23d913b67eaaf71ae67e7169a6620/arch/arm64/boot/dts/apple/t8112.dtsi)
describes that node. [m1n1 UART at cf37927d](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/uart.c)
selects the ADT debug UART, polls TXBE, then writes UTXH. Its
[register definitions](https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/uart_regs.h)
put TXBE at UTRSTAT `0x10` bit 1 and UTXH at `0x20`.
This documents a physical UART protocol, not a USB console bridge. m1n1 exposes
UART and USB as separate iodevs. Its W1/W3 USB proxy endpoints stop serving at
native handoff; writing UART TX cannot make that proxy run again.

No standalone physical UART capture cable, inherited clock accessibility, or
native output delivery has been validated. A new backend would add MMIO access
without a usable observation path, so this candidate does not add one. If that
transport is later established, select only the enabled chosen J413 console,
validate its exact region/width, retain inherited clock/baud/pin state, use
TX-only UTRSTAT/UTXH operations with a finite timer and iteration budget, and
validate delivery before any restart attempt. A software poll deadline cannot
bound a bus access to an inaccessible clock-gated peripheral.

## CPU qualification

Run `check-init-restart.py --source-commit FULL_CANDIDATE_SHA` as described in
[INIT-RESTART-QUALIFICATION.md](INIT-RESTART-QUALIFICATION.md). In positive,
readiness EOF/timeout, dead-SMC, dead-power and dead-control cases, inspect the
production init/coordinator receipts in addition to the existing model ledger
and liveness checks. The model does not execute the raw SMC adapter. Cross-build
that adapter and kernel separately. CPU tests cannot validate physical display
delivery, UART clocks, Apple watchdog writes, firmware acknowledgement or reset.
