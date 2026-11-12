# Cold Passive1 candidate

The fixed `TopologyQualified -> Passive1` prefix uses the existing private cold controller. The explicit private `cold-passive1` qualification mode runs BEGIN/CHECK, TOPOLOGY and PASSIVE1 before cached diagnostics. The separate `cold-deny` and `cold-topology` control modes stop at their existing prefixes. The opcode is callable by the bound owner; mode selection is not a native NotSupported enforcement gate. The restricted normal qualification packet is prepared for Root's consumer after independent caller review, not as physical acceptance.

A future reviewed cohort must invoke this prefix immediately before cached diagnostics, on the same Process/Resource/slot, epoch1 and original absolute two-second deadline. The incoming clock floor crosses the syscall and every native hook. The final watermark is merged before further policy access or success. No factory, deadline, mapping or authority is renewed.

## Sequence

Pinned source: Aurora Linux `fc0a069587a6588426d9d9a87b6ad45389ef629d`, `brcmfmac/chip.c` (`brcmf_chip_ai_coredisable`, `brcmf_chip_ai_resetcore`, `brcmf_chip_disable_arm`, `brcmf_chip_cr4_set_passive`), `bcma_regs.h`, and `brcmu_utils.h` SPINWAIT. Source identities and commands are archived in `results/apple-m2/20261110-preflight/wifi-cold-passive1-next/`.

1. Reaudit the fresh chip, EROM pointer and every complete EROM word against the retained same-epoch topology. Require the selected exact CC69/PCIe71/CR4rev18/three D11rev85 identities and apertures.
2. Read CR4 IOCTL; preserve only CPUHALT for its pre-reset value. Run disable first even if the observed CR4 already has IOCTL0x21/reset0. If reset is clear, write pre-reset IOCTL `(initial & 0x20) | 3`, flush/read, assert reset1, wait at least10us, then observe assertion. Always write in-reset IOCTL0x23 and read it back.
3. Release CR4 reset while retaining HALT. Require an actual reset0 observation before final IOCTL0x21/readback. Source permits51 release writes with40us waits after the first50; exhaustion is a failure here, never the source helper's unconditional continuation.
4. Disable each selected D11 in source order. If not already reset, write IOCTL0x0f/flush, assert reset1 and observe assertion after the source minimum delay. The already-reset branch skips assertion but still writes in-reset IOCTL7/readback. D11 reset is never released. Require final IOCTL7/reset1 for all three.

Assertion polling is bounded by31 reads/30 ten-microsecond waits and a strict elapsed300us poll window after the initial assertion delay. The elapsed bound includes guard/access cost, unlike the C macro's delay-only countdown; extra cost may safely refuse. Release and all waits also have finite iteration caps and the unchanged global deadline. Timing acceptance on hardware is not inferred from CPU tests.

## Access and failure boundary

Only named core/word/write/delay operations exist. Private store operands are selected from the freshly qualified apertures and source constants; CR4 pre-reset bits derive from its validated initial IOCTL. There is no address/value syscall. Userspace BAR0 remains read-only. Selector writes and each wrapper access have full power/link/config/BAR/DART guards before and after, under the existing controller close gate. Waits restore IRQ/FIQ masking between bounded clock/closure checks.

Raw values are cached before post-validation. Store attempts are recorded before the uncertain write. Pending/failed values remain diagnostic-only. Evidence storage is bounded and reserved fallibly before unique observations. Any admitted failure closes permanently and retains custody without restoration, a new attempt, rollback or reclaim. Source polling/release iterations are bounded steps inside one attempt, not retries of a failed controller.

Scope poisoning is observed by the checks; controller closure linearizes when the close gate is acquired. An already admitted access can finish before another CPU obtains that gate. CPU unwind fixtures do not establish native abort recovery.

## Architectural premise and exclusions

The explicit premise is that these endpoint-local core/wrapper operations cannot bypass the retained upstream isolation on this J413 route. Current evidence does not prove every requester or continuous isolation across core/reset behavior. Native63 is an expired historical topology observation, not a resumable epoch or an all-requester proof.

No PCIe watchdog, root reset, PERST operation, post-reset requalification, RAM bank selection, firmware/RF, BME/MSI/RID enable, MAP or new factory is part of this prefix. Existing deny and topology caller/control paths remain unchanged.
