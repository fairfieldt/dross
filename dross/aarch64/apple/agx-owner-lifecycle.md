# AGX owner lifetime and terminal reset

Source review at `a85f0077`; no hardware operation or reset qualification.
The existing `AGXSTOP1` exchange closes admission and attempts realm retirement.
It cannot prove that the static firmware/RTKit/UAT graph has stopped. Init's
checked shutdown refusal remains unchanged.

## What the pinned sources establish

| Source | Observed operation | Limit |
| --- | --- | --- |
| [m1n1 AGX `stop()`][agx] | Calls ASC `stop()`. | No AGX-specific static-graph retirement proof. |
| [m1n1 ASC stop][asc], [management stop][mgmt] | Default state is `0x10`; requests AP `0x10`, then IOP state, servicing messages while waiting. CPU shutdown is conditional on a state below `0x10`. | Default stop does not stop the ASC CPU. AP loop checks departure from ON, not exact requested state, and the loops have no deadline. Do not copy as a bounded production stop contract. |
| [Linux RTKit][rtkit] | Exact power-state ACK checks, with one-second completion waits. Shutdown requests AP QUIESCED then IOP SLEEP; poweroff requests OFF for both. Quiesce requests QUIESCED for both. | Generic transport operations, not proof that this AGX firmware cohort has retired all GPU accesses. Reinit frees RTKit buffers and resets endpoint state; copying that cleanup would require a stronger proof than retained custody. |
| [m1n1 RTKit][mrtkit] | AP QUIESCED precedes target IOP state. Sleep additionally calls ASC CPU stop. | Generic firmware transport. The inspected C sleep helper stores a boolean result in `int` and tests `< 0`; its failure path is not a model to copy. |
| [Asahi GPU recovery][gpu] | Waits for a firmware halt flag; recovery clears halt and sets resume. | A recoverable firmware halt is not a whole-device DMA stop or permission to free tables. |
| [Asahi platform driver][driver], [UAT drop][mmu] | The inspected platform implementation supplies probe; UAT drop issues TLB synchronization. | These files do not provide a complete AGX shutdown/reset/power-domain ordering contract. Destruction or TLB invalidation alone is not that contract. |
| [m1n1 PMGR reset][pmgr] | Requires active state, asserts device-disable and reset, delays, then clears both. | Generic device reset helper; no AGX dependency ordering, completion test or UAT/DMA cessation guarantee. Do not infer that resetting one PMGR node resets the whole GPU. |
| [Linux SMC restart][smc] | Reboot notification writes `rest`; terminal restart writes `MBSE=phra`. A returned write is followed by a wait and failure warning. Poweroff uses a distinct action and optional PMU state. | Supports a whole-machine restart mechanism, not an AGX stop proof or proof that restart already happened. Commonpower/SMC owns this backend. |
| [Linux watchdog restart][wdt] | Arms SoC reset, flushes writes, then waits 150 ms; comment records an observed reset delay around 120–125 ms. | DMA must remain safe during the delay. A timer expiry or function return is not evidence of reset completion. |
| [Apple XNU reboot][xnu] | Ordinary reboot performs shutdown notifications and filesystem/network stages. A concurrent quick-reboot path can jump to the final reboot stage. | Public XNU shows separate terminal control flow, not Apple's proprietary AGX teardown implementation or an M2 reset-domain guarantee. It is not authority to skip our owner-custody requirements. |

Linux/Asahi revision: `6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434`,
already pinned by this repository's Apple device work. m1n1 revision:
`cf37927d6bf47c502136e7d2c9e61f946b0b8745`, pinned by `host-setup.py`.
Apple XNU tag `xnu-11417.140.69` resolves to commit
`43a90889846e00bfb5cf1d255cdc0a701a1e05a4`. This XNU source is not the
closed macOS 13.5 AGX firmware cohort and does not document it.

## Contract distinction

**Terminal whole-machine restart with custody retained** can be designed without
first freeing the static graph or proving it idle. This is an architectural
inference from the terminal reset mechanisms and our allocation custody, not a
new physical qualification. Continuing DMA is compatible with this path only
while every reachable target and translation remains valid and unavailable for
reuse. The reset must terminate the complete machine epoch, including those DMA
masters, before any successor reuses that memory. A warm handoff, kexec, owner
replacement or CPU-only reset is not equivalent.

A future private response such as `RetainedForTerminalReset` would assert only:

- The exact launch epoch has irreversibly closed factory/submission admission.
- Static firmware, RTKit backing, UAT tables, inherited reservations/scanout, and
  every uncertain dynamic resource remain under custody. Independent realm
  retirement still requires its existing backend proof.
- No owner restart, whole-scope reclaim, mapping teardown or power-domain
  transition will occur while the reset transaction remains pending.
- The owner continues bounded necessary progress, or parks with retained state
  on failure; a failed reset never resumes application admission.

This response must be distinct from `Stopped`, `Drained`, and ordinary status 0.
Init must retain its process/control authority and all kernel DMA pins. Its
current raw process reference and `PRIVATE_PINNED` allocations survive ordinary
handle loss, but process exit cannot supply this acknowledgement. Missing,
stale, timed-out or disconnected control is not a retained-owner proof; any
emergency reset policy would need a separate supervisor/kernel custody contract.
Existing `Busy`/`NotSupported` replies must not silently acquire a new meaning.

The common power coordinator would need a separate terminal-reset transaction,
with an explicit launch epoch and irreversible custody state for every relevant
owner. It must keep the SMC transport and required power dependencies available
until the restart command is delivered. If delivery fails or reset does not
occur, retain the state and report failure or use an independently qualified
terminal fallback; do not report a clean drain, reclaim memory, or return to
normal service. This does not replace application/filesystem flush policy.

**Sleep/resume, owner replacement, or static resource release** need stronger
proofs. They require the AGX-specific idle/stop sequence, RTKit acknowledgement
semantics, GPU/ASC and PMGR dependency ordering, outstanding memory transactions
and UAT/cache synchronization, plus a documented resume or clean reinitialization
sequence. Sleep also needs retention and wake requirements. Generic RTKit ACKs,
firmware halt flags, all-realm retirement, and SMC restart acceptance do not
supply those proofs. None of the inspected sources closes this entire gap for
our M2/13.5 cohort.

## Current disposition

No runtime relaxation is justified by this review. Keep `drain_graphics()` and
`checked_exit()` unchanged. Before a retained terminal-reset path can replace
that refusal, parent/commonpower must define the distinct transaction and
qualify the platform's reset coverage and failure path while AGX custody stays
intact. Source review supports that direction; it does not establish that an
SMC write has reset hallow or ceased DMA. No sleep, poweroff, static-graph reclaim
or firmware reset support is claimed.

Source URLs, SHA-256 identities and review scope are preserved under primary
`results/apple-m2/20261110-preflight/agx-owner-stop/67916a76a3-reset-research/`.
Downloaded rebuildable source copies are disposable and are not archived there.

[agx]: https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/agx/__init__.py#L390
[asc]: https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/fw/asc/__init__.py#L108
[mgmt]: https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/proxyclient/m1n1/fw/asc/mgmt.py#L137
[rtkit]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/soc/apple/rtkit.c#L725
[mrtkit]: https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/rtkit.c#L659
[gpu]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/gpu/drm/asahi/gpu.rs#L1069
[driver]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/gpu/drm/asahi/driver.rs
[mmu]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/gpu/drm/asahi/mmu.rs#L1725
[pmgr]: https://github.com/AsahiLinux/m1n1/blob/cf37927d6bf47c502136e7d2c9e61f946b0b8745/src/pmgr.c#L293
[smc]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/power/reset/macsmc-reboot.c#L118
[wdt]: https://github.com/AsahiLinux/linux/blob/6ba0637d1ed9a2e3639dd3fc9eca6cd0483a6434/drivers/watchdog/apple_wdt.c#L121
[xnu]: https://github.com/apple-oss-distributions/xnu/blob/43a90889846e00bfb5cf1d255cdc0a701a1e05a4/bsd/kern/kern_shutdown.c#L178
