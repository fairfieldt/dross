# Apple sleep dependencies

Apple sleep remains unsupported. The existing shared coordinator refuses at
`PlatformEntryWake` before quiescing any participant. A normal MBSE restart,
watchdog recovery, black screen, lost SSH or successful boot into m1n1 cannot
change that admission result.

The first plausible Apple sleep target is retained-power suspend-to-idle,
separate from macOS-style deep platform sleep. Pinned Aurora
`fc0a069587a6588426d9d9a87b6ad45389ef629d`
[cpuidle-apple.c](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/cpuidle/cpuidle-apple.c)
selects T8112 among the M1–M3 families allowed to write CYC_OVRD. Its CPU-PD
entry uses `cpu_pm_enter`, saves callee-saved state, sets CYC_OVRD bits24–25,
executes DSB/WFI until ISR_EL1 reports pending interrupt, and clears bit24 on
return. It explicitly warns that deep WFI clobbers FP state. These are source
semantics, not an admitted dross register sequence: all-core rendezvous,
FP/SIMD/context preservation, tick/timekeeping freeze, interrupt ordering and
checked restore are missing from dross's Apple platform backend.

Do not apply a newer chip's idle sequence to T8112. A generic WFI in the normal
idle loop is also not system suspend. A future kernel sleep operation needs a
defined NoSleep return, wake reason and a complete restore boundary before
driver DMA or clients resume. It must reject a wake racing entry and retain
state after an uncertain entry/restore result, using the existing shared
coordinator's epoch/deadline/owner proofs.

The MBSE reboot source merely lists sleep-related FourCC names in a comment;
it does not implement a complete suspend/resume contract. Sending slpw/susp is
not justified by that list. Deeper platform sleep additionally needs a verified
resume trampoline and firmware/DRAM/cluster sequence. Asahi's
[boot documentation](https://asahilinux.org/docs/platform/introduction/#arm64-xnu-boot-protocol)
notes that CPU0's reset vector is locked at a computed image offset. No dross
loader/resume implementation at that locked address has been proved here.

The wake path must be explicit. Pinned
[macsmc-input.c](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/input/misc/macsmc-input.c)
uses filtered SMC events0x7201 for power/TouchID button presses and0x7203 for
lid-open wake. Its prepare/complete callbacks bound a wake window. The SMC
transport and notification worker remain available; unrelated mailbox traffic
is not a wake request. Current dross only queries MSLD and discards a known lid
notification shape. It does not enable notifications, classify power events,
arm a sleep wake source or have a wake-window handshake.

Pinned [apple-s2idle.rst](https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/Documentation/power/apple-s2idle.rst)
distinguishes ordinary armed wake IRQs from live filtered transports. It also
requires the dockchannel path and any receive DMA translations to remain
usable for keyboard/trackpad-click wake. Pointer motion alone must not cause
wake. Retained AIC delivery must remain functional; enabling the entire SMC or
USB IRQ is not a substitute for event policy. An RTC time source is not proof
of an alarm-capable wake source.

The remaining shared-service work is concrete:

| Participant | Quiesce/retention requirement before entry | Restore and qualification requirement |
| --- | --- | --- |
| Applications/session/AGX | Close factories and submission admission; drain accepted CPU/GPU work and all realms. Whole-owner static firmware/RTKit/UAT stop is still absent, so current AGX service blocks. | Restore isolation and firmware before reopening admission. Software queue drain, client close or exit0 is insufficient. |
| Filesystems/storage | Reject new opens/writes, drain requests, checked sync/unmount or an explicit retained-mount suspend contract. Current Unix unmount failures are logged and discarded; FSD SYNC is not a stop proof. | Restore block/controller state and verify mounts/data. Never free controller rings or storage/DART mappings on timeout. |
| USB/wired Ethernet | Stop new network/block/USB transfers; complete controller/endpoint halt and IRQ ownership protocol. Wake-enabled USB requires a separate retained-controller/hub/device policy. | Revalidate controllers/translations before queues and clients resume; test both direct devices and intended hub. |
| MTP/dockchannel input | Define retained wake transport, firmware buffer/DART custody and selective keyboard/click event handling. Do not reset or power-gate the very path selected for wake. | Check firmware/IRQ/input generation and actual keyboard/trackpad function after wake; separate unwanted motion/touch wake. |
| Wi-Fi/Bluetooth shared PCIe group | One authority must seal both functions/SID0, drain or retain firmware/DMA, handle late IRQ/fault/death and decide wake policy. Mapping-only profile6 explicitly has no runtime stop/restart/reclaim. | Restore DART/RID/IRQ ordering before BME/submission; verify link and network separately. Current retained mapping state is not a sleep stop proof. |
| Protected audio | Stop admission/output, establish the low amplifier cutoff, drain I/V feedback and SIO/I2C/DMA safely; keep protection ownership and fault retention. A mute acknowledgement alone is insufficient. | Re-establish cutoff/protection before codec/output admission. Clock/PMGR transitions must not bypass low-only protection. |
| Display/DCP | An inherited scanout buffer is retained state, not a DCP blank/power acknowledgement. Establish modes/backlight/firmware and any kept DART/RTKit ownership. | Independently observe picture restoration and controller health, not merely firmware log strings or CPU wake. |
| PMGR/pinctrl/SMC/kernel | Shared resource graph and leases decide which parents/clocks/resets/IRQs stay live for wake; no driver privately gates a shared parent. Save exact control state and use bounded readback. | Restore parents/isolation before dependent drivers. Pinned pmgr-pwrstate.c's suspend_late/resume_early bookkeeping is not a complete machine-entry sequence. |

The first sleep evidence must record entry reached, selected wake event,
checked kernel return, complete restoration and post-resume input/storage/
network health as separate facts, including wake-during-entry and aborted
entry. Use repeated short cycles before long residency measurements. External
recovery is a recovery boundary only. It never supplies a missing wake proof.

## Smallest executable backend and current gaps

The smallest source-backed target is **retained-power suspend-to-idle**. Its
CPU primitive exists in the pinned Linux and m1n1 code. A complete dross system
transaction does not exist yet. Neither an ordinary WFI nor the terminal
restart inventory is such a transaction: that inventory checks three processes
are alive, closes launch admission and retains them; it never pauses them or
supplies a resumable Quiescent proof.

Pinned Linux [suspend.c][suspend] locks the pending-wake check together with the
entry-state change, sends every online CPU through idle and wakes them all on
exit. Online membership stays fixed. [cpuidle.c][cpuidle] freezes the local tick
around the chosen suspend-to-idle callback with interrupts disabled.
[tick-common.c][tick] makes the last CPU freeze timekeeping and the first CPU
out restore it. Thus the supported mechanism combines process/device suspend,
all-CPU idle, explicit wake policy and restoration; it is more than changing a
single instruction or sending an SMC key.

| Boundary | Existing executable mechanism | Missing dross mechanism or proof |
| --- | --- | --- |
| Retentive M2 CPU idle | Linux's T8112 callback sets CYC_OVRD WFI mode3 and returns to mode2; m1n1 checks AIDR architectural retention, saves/restores CYC_OVRD and callee-saved GPRs. | A fixed, qualified T8112/core-family/retention profile and an A64 kernel call boundary. No new Apple register writes are implemented by this mapping. Verify inherited mode/IRQ/FIQ/retention state before deciding to port it. |
| Register state | Linux CPU_PM_ENTER calls `fpsimd_save_and_flush_cpu_state`; m1n1's helper saves x18–x30. Dross has `save_fp`/`restore_fp` and scheduler FP context images. | A PM-owned retained frame per participating CPU, correct Rust/assembly clobbers and explicit FPCR/FPSR/SIMD preservation. Ordinary idle does not call a PM notifier. Do not assume unadmitted AMX/other inherited extended state is covered. |
| CPU parking | Dross already has fast IPIs and idle-loop safe points; the Deck backend has generation-bound capture/park/release sequencing. | A64 `fdt::pm::idle_safe_point` is empty and `system_suspend` returns NotFound. `barrier::synchronize` proves a memory fence acknowledgement, then CPUs continue running; it does not park them. Need fixed online mask, safe-point rendezvous, retained state and bounded abort/release. Do not copy x86 S3 assembly. |
| Timer and clock | Dross programs CNTV_CVAL/CTL and tracks a per-CPU `ARMED` cache. Linux balances tick/timekeeping freeze before re-enabling normal work. | Stop ordinary scheduler/poll timers without losing the selected wake comparator, then restore both actual registers and software cache. Direct MSR writes behind `ARMED` can suppress a necessary rearm. Counter continuity and clock semantics across actual T8112 CPU-PD need qualification. |
| AIC/IRQ wake | Linux AIC uses SKIP_SET_WAKE; Apple mailbox receive IRQs use NO_SUSPEND and their consumers filter wake. Dross AICv2 already handles wired IRQs, virtual-timer FIQ and fast IPIs. | A retained wake generation and admission policy, saved normal binding/ACK state, and restoration before normal scheduling. Dross event reads acknowledge and mask; they cannot be used as passive snapshot reads. Late IRQ_ACK must not reopen a suspended owner's ordinary source. Keep required kernel fault containment live. |
| SMC wake | T8112 DTS names AIC502 as the SMC mailbox recv-not-empty interrupt. Linux keeps that transport available and classifies lid/power events. | Current kernel SMC grants contain only mailbox/SRAM, no IRQ. Current owner uses polling plus sleeps. It does not arm notifications or a resumable wake window. Pausing those polls removes this path; leaving them running prevents tick-free system idle. Need a scoped IRQ/event route and notification demultiplexer, not just MSLD queries. |
| Kernel protection | Native audio cutoff retains GPIO/PMGR views and services its timer on CPU0. | Its unsafe native-constructor contract explicitly assumes CPU0 no-suspend custody. A sleep backend must preserve or replace that contract; low-only or unavailable native high is not an implicit waiver. |
| Firmware/DMA owners | Current owners retain uncertain buffers/tables and the AGX lifecycle review distinguishes terminal custody from stoppage. | Every active driver needs a real sleep quiesce/retention/resume protocol. Generic RTKit power ACKs do not certify application DMA cessation. Linux `quiesce` calls `reinit`, which can free transport buffers; copying that cleanup is unjustified without stronger client-specific proof. |

m1n1's [retentive helper][m1n1-idle] differs from `cpu_sleep(deep)`: the latter
can disable WFI retention, program ACC deep-sleep controls and never return.
That CPU-stop operation and PMGR CPU-stop/start are not a system resume backend.
Do not clear retention, gate shared domains, use PSCI CPU_SUSPEND on an
unprovided interface, or send MBSE slpw/susp based on names alone. A deeper
platform path still lacks its complete wake-vector/DRAM/firmware contract here.

### Time and deadline contract

The current shared coordinator checks one absolute deadline before **and after**
`enter`; public OPWR requests have a2s transport bound. Current A64 time is raw
CNTVCT minus a boot-time ZERO, with no sleep offset. If CNTVCT advances asleep,
a longer sleep would return past the deadline and correctly retain owners
instead of resuming them. Silently extending or rebasing that deadline is not a
fix. Linux [timekeeping.c][time] separately accounts for elapsed sleep and rebases
clock cycles on wake.

The first bounded register/timer return qualification can stay inside a short
existing finite budget. Production sleep needs an explicit choice for monotonic
versus boottime/realtime, timer expiry while asleep, RPC acceptance/completion,
and a checked resume budget. Any later restore authority must derive from the
actual kernel return for the same epoch. Existing ACPI/S3 request fields are
not spare Apple operands: preserve the Deck V1 contract and review an explicit
Apple entry request/capability before implementation.

### Development gates

1. Build a kernel state-machine/assembly qualification for CPU state, all-core
   rendezvous, timer/cache restoration, wake-during-entry and abort. Use actual
   changed A64 code in CPU fixtures where possible; QEMU cannot validate Apple's
   implementation-defined CYC_OVRD behavior. Freeze source and distinguish
   instruction/ordering tests from hardware retention.
2. Root may later qualify a minimal bounded CPU-retention/timer-return profile
   with no application/device stack, retained mappings and an independent
   recovery watchdog. Record the same kernel instance returning, exact CPU
   frame restoration and timer source. This gate accepts the CPU primitive,
   not full system sleep, display power savings or a user wake source.
3. Add the shared service's actual quiesce/resume participants and the checked
   Apple kernel boundary. Stop normal SMC/power polling; admit either the
   explicitly bounded timer wake or a qualified retained SMC route. Prove
   entry-state/wake generation, restore/isolation and owner Running proofs for
   the same epoch. Keep unsupported AGX, USB, storage and other owners blocking.
4. Add selective SMC lid/power, MTP and USB wake individually, then repeated
   full-stack cycles. Integrate AGX, storage, radio and protected audio only
   after their own retained/stop and restore contracts pass. Measure residency
   and power separately from software entry/return.

The CPU/kernel and SMC wake-route work can proceed in parallel in isolated
proposals. Existing AGX, USB/storage and audio owners can implement their own
epoch-bound participants independently. Root must serialize shared kernel/ABI
integration. None of these gates authorizes new hardware work by a child.

## Observing the first normal reset without USB/FSD

The existing Apple board console recognizes PL011 and opted-in Qualcomm GENI,
not T8112's `apple,s5l-uart`. `uart_put` returns when that mapping is absent.
The loader explicitly stops proxy service at bare-metal handoff. Therefore
the installed m1n1 USB uartproxy after reboot is a recovery observation, not
continuous native-kernel/SMC command telemetry. Do not claim the publication
log, write reply or reboot cause was observed through it.

A source-matched negative control can use identical kernel/init/SMC/powerd
bytes, private wiring and the exact three-process graph, with a separately
qualified fixed requester that never sends a restart request and parks. Bind
that one helper difference and every bundle/FDT source/hash; do not add a
runtime reset-disable switch or replace a real backend with success stubs.
No watchdog feeder, SYSTEM_EXIT/reboot line, USB/network/FSD or other owner is
needed. Existing owner initialization still occurs; the control proves absence
of this requester's restart publication, not absence of every hardware write.

Root's [loader][probe] arms a60s watchdog immediately before handoff and records
a host-monotonic timestamp. Its [runner][runner] currently polls enumeration
once a second, accepts installed-version ports only after5s and does not by
itself prove a fresh proxy handshake or cause of reset. A concrete reset gate
should retain the arming interval/readback and all enumeration timestamps,
verify the installed proxy with a read-only identity handshake after recovery,
and use the same external watchdog policy for positive and negative boots.
Do not issue reset/reboot/revive commands as part of observation. Camera access
and a live network are unnecessary.

If the negative waits for watchdog recovery and the positive returns far before
the independently bounded watchdog interval, that supports an early reset
associated with the fixed SMC attempt. A return near watchdog expiry is
recovery only. Enumeration/early timing alone cannot establish whether phra
was acknowledged, whether a firmware fault caused the reboot, whether all
SoC DMA masters reset, or whether AGX/static memory can be reused safely. Those
stronger claims need actual cause/transport and reset-domain evidence. Neither
boot accepts sleep/resume or full desktop shutdown, and no cross-reset RAM log
is trustworthy until its retention and non-overwrite have been demonstrated.

[suspend]: https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/kernel/power/suspend.c#L91
[cpuidle]: https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/drivers/cpuidle/cpuidle.c#L144
[tick]: https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/kernel/time/tick-common.c#L519
[time]: https://github.com/aurora-silicon/linux/blob/fc0a069587a6588426d9d9a87b6ad45389ef629d/kernel/time/timekeeping.c#L2191
[m1n1-idle]: https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/utils.c#L226
[probe]: ../../aarch64/apple/probe.py
[runner]: ../../aarch64/apple/run.py
