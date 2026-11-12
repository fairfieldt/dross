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
