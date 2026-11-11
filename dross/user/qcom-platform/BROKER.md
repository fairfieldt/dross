# Shared SDM845 power ownership

The kernel owns one APSS `Rsc`, one frozen boot-floor `Ledger`, and the actual power/handoff receipts. Userspace routes exact profile authority; it never owns shared writable GCC/RSC/GPUCC or manufactures a power proof. The pure `coordinator`, `ledger`, `publication`, `protocol`, `ufs` and `adreno` modules are usable in the kernel without native runtime dependencies.

## Kernel interface

Syscall120 `PLATFORM_POWER_ACQUIRE(authority WRITE,0,0,0,0,0)` derives a fixed profile from an exact `PlatformPower` Resource. No caller voltage, clock, address, deadline or ready flag is accepted. Bootstrap names are `resource/qcom-ufs-power` and `resource/qcom-gpu-power`.

The result is an opaque `Object::PowerLease` bound to the actual current `Process` identity and owner epoch, with READ/WRITE/DUPLICATE and no TRANSFER. Same-process ready reacquisition duplicates the actual lease without hardware rewrites; another process receives Busy. The singleton retains its actual receipts until reset. Closing the user handle never powers anything off. PAS resolves and retains this real GPU lease; a cold resource or observed-status token cannot substitute.

UFS admission reads actual supported CAP/VER, enabled/ready status, run-stop values and empty doorbells before any power mutation. Its fixed profile then acknowledges21 power commands and8 BCM votes, retains GCC/GDSC/root/branch ownership, and stops only admitted running task then transfer lists. Each run-stop0 write requires bounded readback0 and still-empty doorbells. The private `Stopped` receipt is created only after a final matching snapshot. No HCE/PHY/global-SMMU reset, clear/error-history, descriptor or pointer access is performed by this safe-stop path. This is a one-time handoff receipt, not permanent quiescence after a client restarts the lists. SMMU attachment still checks fresh hardware state.

GPU uses the same owner/RSC/ledger and the source-qualified common Adreno plan. Syscall121 is only fixed `ENSURE_GX_RETENTION=0`, using the actual GPU lease to set GPUCC GX_GDSCR bit11. Writable GMU delegation ends at0x5090000, before GPUCC. WLAN and touch profiles remain unavailable until their real prerequisite/handoff adapters exist; enum identities do not imply powered support.

## Finite operation guard and publication

A kernel-only accepted `OperationGuard` provider must be installed after measured reset-route acceptance. Without it, a new120 acquisition refuses before RSC/GCC/UFS access. The provider arms a finite guard before any platform access; its completion must not re-enter the power registry, and its destructor must never disarm uncertain hardware.

A new acquisition owns an exclusive `AdmissionGate::Ticket` and retains its guard through `ManuallyDrop`. The actual handle entry may be installed while the lease remains Pending; every require/verify/121/SMMU/PAS path rejects it until healthy guard completion and atomic readiness publication. One packed Pending/Ready/Quarantined state prevents a racing quarantine from being overwritten by publication.

New hardware failure, entry-install failure, guard-completion failure or abandoned acquisition leaves a sticky quarantine, retained guard and admission custody for reset. Failure destructors do not re-enter the registry. A duplicate of an already healthy lease has no new guard/ticket; failed duplicate insertion alone cannot poison existing healthy hardware or release another acquisition's ticket.

## Shared floor policy

The complete supported profile union is resolved from the exact validated command-DB snapshot before the first write. ARC/VRM maxima and modes are canonical fixed words; conflicting declarations are rejected. Scalar BCM resources retain0x2fffffff before COMMIT, and explicit ACV uses X=0/Y=BIT3 (0x20000008). Only scalar conversion requires nonzero unit/width. ACV's observed width0/VCD11 is valid mask metadata, never a reason to infer a mask for another resource.

`Rsc::send` validates every command against the frozen ledger before MMIO, including resource identity, canonical payload, VCD order and exactly one COMMIT at each group end. It records Pending, Held or Uncertain ownership, never lowers a boot floor or accepts raw client votes. A partial failure poisons the single coordinator and retains custody; no retry, rollback or off-vote follows. One profile's client exit never removes another profile's or inherited boot floor.

## Userspace authority routing

`protocol::Request` is a fixed16-byte versioned packet with only InspectAuthority/GetAuthority and a nonzero request ID. It rejects extra operands, scope IDs and sent handles. Init binds a private endpoint to one fixed device profile. Successful GetAuthority may transfer exactly one existing profile-authority capability; it cannot return a process-bound lease acquired on the server's behalf. The actual driver invokes120 in its own process. Initially init can pass these authorities directly without a userspace routing daemon.

Inventory uses readonly Memory handles `hardware/qcom-gcc-{44000,52000,71000,77000,82000,8c000}`, `hardware/qcom-rsc`, `hardware/qcom-gpucc`, and the existing readonly PLL page. Broader MEM_PHYSICAL grants cannot recover kernel-owned shared controls. Only data-path MMIO/IRQ and separately qualified scoped DMA authority are delegated to drivers.

Host checks cover ACV/CN0 physical metadata, shared floor enforcement, serial profile transactions, every UFS power-transition write failure, stop acknowledgements/timeouts/races, readonly refusal before UFS mapping, malformed protocol packets, failed/abandoned publication, duplicate isolation and threaded quarantine/publication races. These checks do not establish physical power transitions or DMA operation. Native `qcom-ufs-lease-check` requests120 and verifies stopped empty lists without DMA/descriptors/storage I/O; root controls its first guarded hardware use.
