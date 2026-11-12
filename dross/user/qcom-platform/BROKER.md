# Shared SDM845 power ownership

The kernel owns one APSS `Rsc`, one frozen boot-floor `Ledger`, and the actual power/handoff receipts. Userspace routes exact profile authority; it never owns shared writable GCC/RSC/GPUCC or manufactures a power proof. The pure `coordinator`, `ledger`, `publication`, `protocol`, `ufs` and `adreno` modules are usable in the kernel without native runtime dependencies.

## Kernel interface

Syscall 120 `PLATFORM_POWER_ACQUIRE(authority WRITE,0,0,0,0,0)` derives a fixed profile from an exact `PlatformPower` Resource. No caller voltage, clock, address, deadline or ready flag is accepted. Bootstrap names are `resource/qcom-ufs-power` and `resource/qcom-gpu-power`.

The result is an opaque `Object::PowerLease` bound to the actual current `Process` identity and owner epoch, with READ/WRITE/DUPLICATE and no TRANSFER. Same-process ready reacquisition duplicates the actual lease without hardware rewrites; another process receives Busy. The singleton retains its actual receipts until reset. Closing the user handle never powers anything off. PAS resolves and retains this real GPU lease; a cold resource or observed-status token cannot substitute.

UFS admission reads actual supported CAP/VER, enabled/ready status, run-stop values and empty doorbells before any power mutation. Its fixed profile then acknowledges 21 power commands and 8 BCM votes, retains GCC/GDSC/root/branch ownership, and stops only admitted running task then transfer lists. Each run-stop 0 write requires bounded readback 0 and still-empty doorbells. The private `Stopped` receipt is created only after a final matching snapshot. No HCE/PHY/global-SMMU reset, clear/error-history, descriptor or pointer access is performed by this safe-stop path. This is a one-time handoff receipt, not permanent quiescence after a client restarts the lists. SMMU attachment still checks fresh hardware state.

GPU uses the same owner/RSC/ledger and the source-qualified common Adreno plan. Syscall 121 is only fixed `ENSURE_GX_RETENTION=0`, using the actual GPU lease to set GPUCC GX_GDSCR bit 11. Writable GMU delegation ends at 0x5090000, before GPUCC.

Fixed MSS profile 3 retains `MssHeld` under exact metadata and the accepted finite boot guard. QMP/ARC power and syscall 122's authenticated firmware startup passed on the phone (`results/oneplus-6/port-20261111/mss-start-2/`). The session remains kernel-owned; no public epoch or raw transport handle is returned. Native GLINK/QRTR and the firmware-service advertisement also passed, while WLFW and network traffic remain unverified.

Fixed touch profile 4 retains controller-only clock ownership and a seven-register inventory (`results/oneplus-6/port-20261111/touch-controller-1/`). It grants no peripheral I2C authority and performs no analog, GPIO, RCG, DFS or reset writes. Active DFS still prevents inferring the SE clock rate from static configuration. Touch input requires further qualification.

## Finite operation guard and publication

A kernel-only accepted `OperationGuard` provider must be installed after measured reset-route acceptance. Without it, a new 120 acquisition refuses before RSC/GCC/UFS access. The accepted whole-boot guard is armed before native probes, fixed at 15 s bark/18 s bite with no pets or disarm. A profile provider borrows its actual live owner before platform access; healthy completion returns token custody while the hardware guard stays armed. Completion must not re-enter the power registry, and Drop cannot disarm or extend the guard.

A new acquisition owns an exclusive `AdmissionGate::Ticket` and retains its guard through `ManuallyDrop`. The actual handle entry may be installed while the lease remains Pending; every require/verify/121/SMMU/PAS path rejects it until healthy guard completion and atomic readiness publication. One packed Pending/Ready/Quarantined state prevents a racing quarantine from being overwritten by publication.

New hardware failure, entry-install failure, guard-completion failure or abandoned acquisition leaves a sticky quarantine, retained guard and admission custody for reset. Failure destructors do not re-enter the registry. A duplicate of an already healthy lease has no new guard/ticket; failed duplicate insertion alone cannot poison existing healthy hardware or release another acquisition's ticket.

## Shared floor policy

The complete supported profile union is resolved from the exact validated command-DB snapshot before the first write. ARC/VRM maxima and modes are canonical fixed words; conflicting declarations are rejected. Scalar BCM resources retain 0x2fffffff before COMMIT, and explicit ACV uses X=0/Y=BIT3 (0x20000008). Only scalar conversion requires nonzero unit/width. ACV's observed width 0/VCD 11 is valid mask metadata, never a reason to infer a mask for another resource.

`Rsc::send` validates every command against the frozen ledger before MMIO, including resource identity, canonical payload, VCD order and exactly one COMMIT at each group end. It records Pending, Held or Uncertain ownership, never lowers a boot floor or accepts raw client votes. A partial failure poisons the single coordinator and retains custody; no retry, rollback or off-vote follows. One profile's client exit never removes another profile's or inherited boot floor.

## Optional MSS compilation

`register_optional_mss(tree)` is metadata-only and must run before the singleton owner exists. It validates the immutable command-DB policy and exact admitted resources. Its transactional ledger merge discards every partial optional declaration on failure, preserving accepted UFS/GPU policy. Missing MSS metadata refuses profile 3 before consuming a guard or admission ticket. No board registration caller or MSS power authority is currently published.

The actual profile acquires the sole AOP QMP modem load-state ACK and four fixed ARC votes (MX/CX/MSS/XO) through the same frozen RSC ledger. Matching stock/mainline MSS has no ICC path, so no BCM vote is invented. `Receipt::Mss` retains the actual `MssHeld` behind a private mutex. Trusted session wrappers verify current process identity, epoch and Ready state under the registry lock before proxy/reset/active clock stages. The reset-completion and handover wrappers are unsafe kernel-only operations requiring actual same-session receipts; no user boolean/address can satisfy them. Failure quarantines the retained owner; nothing sends an off vote or fresh retry.

Lock order is registry → MSS receipt → AOP broker. Optional source admission also protects QMP, shared IPC, MSS/reset/SMEM/firmware ranges from raw physical-capability derivation. The planned ADSP client must share this AOP broker. The source compiles into the real native kernel, but that establishes no physical MSS startup or Wi-Fi acceptance.

The actual-source host harness is `tools/check-kernel-power.py --out TASK_TARGET --power-source dross/kernel/src/platform/aarch64/qcom_power.rs --dtb ADAPTED_BOARD_DTB`. Run it from the repository root. It executes production lease/MSS/QMP/RSC/publication code with explicitly modeled MMIO peer ACKs, finite recovery provider, process identity and snapshot backing. Cases cover unavailable metadata, pending publication, process ownership, duplicate isolation, actual clock-stage order, partial ARC ACK, abandoned acquisition, guard completion failure and sticky quarantine. Logs are in primary `results/oneplus-6/port-20261111/storage/mss-*`.

## Userspace authority routing

`protocol::Request` is a fixed 16-byte versioned packet with only InspectAuthority/GetAuthority and a nonzero request ID. It rejects extra operands, scope IDs and sent handles. Init binds a private endpoint to one fixed device profile. Successful GetAuthority may transfer exactly one existing profile-authority capability; it cannot return a process-bound lease acquired on the server's behalf. The actual driver invokes 120 in its own process. Initially init can pass these authorities directly without a userspace routing daemon.

Inventory uses readonly Memory handles `hardware/qcom-gcc-{44000,52000,71000,77000,82000,8c000}`, `hardware/qcom-rsc`, `hardware/qcom-gpucc`, and the existing readonly PLL page. Broader MEM_PHYSICAL grants cannot recover kernel-owned shared controls. Only data-path MMIO/IRQ and separately qualified scoped DMA authority are delegated to drivers.

Host checks cover ACV/CN0 physical metadata, shared floor enforcement, serial profile transactions, every UFS power-transition write failure, stop acknowledgements/timeouts/races, readonly refusal before UFS mapping, malformed protocol packets, failed/abandoned publication, duplicate isolation and threaded quarantine/publication races. These checks do not establish physical power transitions or DMA operation. Native `qcom-ufs-lease-check` requests 120 and verifies stopped empty lists without DMA/descriptors/storage I/O; root controls its first guarded hardware use.
