# Parallel work on Dross and Oscar boundaries

[Review, call paths and platform evidence](KERNEL-BOUNDARY-REVIEW.md). Baseline `b3de6ef1b04b2de09688bc2d7e291db24e85c569`, November 22, 2026. Each assignment has a first change that can land independently. The test descriptions below are the acceptance criteria. The [implementation results and physical runbook](KERNEL-BOUNDARY-RESULTS.md) record what passed and what remains.

## Start here

If four people are available, assign **A (shutdown), B (Unix authority), C (clock), and D (driver lifetime)**. A has a present correctness failure. B and C remove independent Unix assumptions. D reduces the risk of the device extractions. With more capacity, **E, F, G, H, I and J** each have work that can start immediately. The first release need not wait for the slowest hardware port.

Paths below are under `dross/` unless prefixed `driver/`.

### A · Truthful storage shutdown

Storage/runtime. `user/unixd/src/compat/linux/unix/{vfs,mount}.rs`, `user/unixd/src/service.rs`, `kernel/src/supervisor.rs::unmount`, `user/init/src/main.rs::finish_disks`, then fsd and powerd.

- **First change.** Return mount outcomes, propagate adapter error and status through prepare, set the finished flag only for confirmed drains. Distinguish no registered participant from a missing expected participant. Keep successfully drained mounts and outstanding failures distinguishable across retries.
- **Acceptance.** A failed flush, refused unmount, missing reply and controller-stop failure are reported at their actual stages. A clean run reopens cleanly with its data. A forced reset at the session deadline records incomplete drain. In the second change, init owns the participant list and native-only storage drains without unixd.

### B · Unix instance authority

Personality/runtime. `kernel/src/{supervisor,trap,syscall}.rs`, `abi/src/personality.rs`, `user/{init,unixd,rt}`.

- **First change.** Define separate per-instance launch and administrative channels in userland. Move one pair of caller and handler, e.g. init's mount/net registration and unixd's control handler, to dedicated endpoints. Supply read-only diagnostics separately and route reboot requests to powerd/init. Track the saved system proof in the old adapter during migration.
- **Acceptance.** Two Unix instances on one VM can see different mounts and networks. A native task needs neither. A server can administer its namespace and request power without a writable machine grant. One instance dying cannot redirect requests to the other. Remove global service registration and kernel namespace/table publication after A and E have moved their consumers.

### C · Generic supervisor trap and Linux time

Execution/compatibility. `kernel/src/supervisor.rs::{syscall,clock,forward}`, task enrollment, `user/unixd/src/loader.rs`, native fault runtime.

- **First change.** Give the existing Linux fast path explicit enrollment. Add a second, non-Linux supervisor fixture that receives the overlapping syscall number unmodified. Keep native tagged calls and existing untagged native behavior.
- **Acceptance.** Time, return registers and fault/cancellation behavior pass on all three ISAs. Compare Go/tailnet receive and a direct-syscall binary before/after. Evaluate user-mode time delivery, including vDSO discovery and fallback. Retire interception once the supported workloads meet the baseline. Record an explicit, scoped decision if it must stay.

### D · Driver release and owner death

Kernel objects/VM, pcid and init supervision. `kernel/src/{object,process,platform/mod,syscall}.rs`, `user/pcid/src/main.rs`, `user/init/src/service.rs`.

- **First change.** First expose distinct `released`, `handed off`, `quarantined` and `unknown` outcomes to init for PCI release. Use the existing release/readback protocol. A timeout cannot authorize hardware reuse. Define who may proceed for a multi-function service if one function is retained.
- **Acceptance.** One migrated owner receives the right events for explicit handle close, transfer, duplicate close, kill and final thread exit. Preserve owner identity, ordering against table removal, safe-off deadlines, and mapping checks on both self and remote paths. Condition hardware reacquisition on its backend proof. Test wrong owner, partial setup, peer death and handoff. Migrate remaining hooks one family per change.

### E · Native executable and file access

Init/update and fsd clients. `user/init/src/{service,main}.rs`, `user/rt/src/protocol/filesystem.rs`, `desktop/tools/desktop_graph.py`.

- **First change.** Read a shipped native service and its `.source` from a delegated program directory. Preserve exact byte lengths, hashes, validation, account and rollback rules. Use the bundled image before the filesystem is ready, including for the filesystem service itself.
- **Acceptance.** A native-only VM can boot, replace a native service from disk and revert after a bad image. Mixed-image update, old media layout, stale/missing build records and wrong ISA still behave as before. Then migrate includes and other native file lookups. Hosted SIGTERM becomes a unixd instance operation instead of a BusyBox subprocess.

### F · M2 boot grants

Boot/image and Apple platform. `kernel/src/platform/fdt/boot.rs`, `kernel/src/platform/aarch64/{aop,audio_jack,audio_playback}.rs`, and the bundle builders.

- **First change.** Generate typed profile requests from resolved graph entries. Validate exclusivity, SoC inventory and missing/unknown records before issuing grants. Define the older bundle support window, including explicit qualification images.
- **Acceptance.** A comment, similar service name or reordered line leaves grant selection unchanged. Absent or contradictory profiles fail safely. Playback and deny cannot both receive SID2. Cold boot hallow profiles and prove the protected cutoff remains authoritative on loss. Remove `INIT_CONFIG` after the final selector migrates.

### G · Phone drivers

Board and driver owners. `user/{phone-btd,qcom-pmic,powerd}`, `driver/{qcom-geni,qcom-spmi,qcom-audio}`, kernel Arm backends.

- **First change.** Three independently owned slices below. Agree which shared registers, IRQs and memory ranges each slice may delegate before removing old operations. Reuse the existing modem/Wi-Fi and UFS work.
- **Acceptance.** Production data and device protocol traffic run in the owner process. Negative grant tests pass, compatible clients are migrated, retired syscall numbers are reserved, and a restart either safely reacquires its device or reports retained state. Qualify each model on which the slice ships.

### H · Power policy and platform entry

Platform/PM. `user/{acpid,powerd,system-pmcheck,pcid}`, `kernel/src/platform/x86/{acpi,pm}`, `abi/src/pm.rs`.

- **First change.** Move the Mac Pro AC-loss preference to its early, identified chipset owner with the same default, register preservation and readback. Separately define the platform-neutral suspend intent, participant deadlines and cancellation in user space.
- **Acceptance.** Powerd can coordinate the Deck owners in the proven phase order. Refused preflight and pre-entry failures unwind only completed steps. After uncertain sleep/wake, keep DMA backing and CPUs/devices in their safe state. Keep x86 PM1 values local to its backend. Prove recovery default on the Mac Pro and repeated actual S3 on the Deck separately.

### I · Provider-selected Oscar graphics

Launcher/desktop, without kernel changes. `desktop/launcher/src/{routing.rs,bin/oscar-launcher.rs}`, graphics module and graph grants.

- **First change.** Derive connection requirements and shutdown behavior from the provider profile. Replace the ISA→AGX branch and revise the tests that enshrine it. Missing required grants should produce a precise launch failure.
- **Acceptance.** Fixtures distinguish M2, phone and software-only Arm on the same ISA, both D700 routes, and Cedar's non-Vulkan path. Preserve fresh client endpoints and lost-device/checked-close behavior. Demonstrate a real supported app per hardware backend before claiming hardware parity.

### J · Native protocols and diagnostics

SDK/services. `user/rt/src/protocol/{network,filesystem,resolver,datagram}.rs`, `protocol/tests`. The log work touches `kernel/src/log_ring.rs` and unixd's log adapter.

- **First change.** Extract the common request/reply transport from TCP, with service-specific errors above it. As a separate change, specify a native log record and implement the old kmsg presentation for Unix clients.
- **Acceptance.** Native file and TCP clients work with no Unix service. Deadlines, rights, lost replies and uncertain writes retain their behavior. Log tests compare the existing Unix byte stream and native records across wrap, partial lines, dropped records and early-boot/crash output.

### Phone assignments within G

- **G1, Bluetooth.** Move the GENI FIFO and pin/line sequences behind the existing userland HCI transport. Delegate one engine and its IRQ. Keep shared clock-page writes constrained to supported rates. Verify attach, receive, off and clean restart on the two board profiles before retiring `UART_*`. [Current responsibilities](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/kernel/src/platform/aarch64/qcom_bt_uart.rs#L15)
- **G2, PMIC.** Introduce an SPMI owner and per-client peripheral ranges. Move vibration, buttons, read-only battery and restart-reason clients one at a time. Check that unrelated clients cannot write each other's registers and that reset-reason handling still works when discretionary services are unavailable. Coordinate that last case with H. [Existing PMIC stages](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/PHONE-KERNEL-DRIVERS.md#L8)
- **G3, audio.** Start with a userland APR/codec and muted playback fixture. Keep the secure PAS session, fenced memory windows, isolation and bounded independent actuator shutdown until equivalent guarantees are proven. Separate test-tone clients from the shipping playback client. Host and VM tests cover protocol ordering. Hardware acceptance covers both amplifiers, owner loss and physical mute with capture kept off in playback-only profiles. [Current tone path](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/kernel/src/platform/aarch64/qcom_adsp_tone.rs#L1) · [Prior extraction work](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/PHONE-KERNEL-DRIVERS.md)

### Integration order

1. **Land the independent fixes.** A's status propagation, C's enrollment discrimination, D's release result, E's directory reader, F's builder/decoder, G's user-mode engines, H's Mac Pro policy, I's routing fixtures and J's SDK transport can proceed separately. B can build the userland control protocol immediately. Capture mixed-image and native-only baselines before changing defaults.
2. **Give each shared interface one editor.** B owns instance enrollment and the legacy adapter retirement list. C supplies the clock selection contract to that enrollment. A owns shutdown responses and the removal of `UNMOUNT`. D owns the shared close/death/VM callbacks. F and G provide typed backends. One integrator lands numeric ABI allocations, reserved retired slots and shared dispatch edits. E and I change separate graph fragments and check the resolved graph together.
3. **Migrate producers and consumers before retiring an ABI.** For each legacy interface inventory the kernel arm, Rust and C stubs, raw numeric calls, image builders, test programs and previously shipped binaries still supported. Publish the new path first. Migrate hosted callers of `HANDLE_FD` and `SPAWN_LINUX*` with B, including DRM, Six and driver adapters. Preserve failure ownership, executable/bootstrap rights ceilings, exact image lengths and account charges. Keep qualification clients on a compatible image pair. Delete the old operation after the compatibility window and leave its number reserved.
4. **Close the cross-lane dependencies.** After B + E, native updates use the file service and Unix spawns use an explicit instance. After A + H, session end has a single owner for each stage and an explicit emergency outcome. After D + G, remove device names from common lifecycle code as resources migrate. D + F share M2 cutoff and denial qualification. J's log migration waits for the diagnostic grants from B and migration of log readers. Each hardware lane can land after its own proof.
5. **Run the same demonstrator twice.** A native Oscar app opens one delegated file, calls a network service and survives a relevant provider restart with a bounded outcome. Boot once with no unixd, once beside a Linux shell using the same providers. Exercise native service update and clean/unclean shutdown on both. This provides a usable userland milestone even while more difficult hardware extractions continue.

### Verification and ownership after merge

| Where | Existing starting point | Required evidence for the changed boundary |
|---|---|---|
| Host | `cargo test -p dross-abi` in `dross/`, protocol codecs, launcher routing and graph checks | Stable numbers and wire formats, old/new message decoding, required grants and refusal on malformed or incompatible requests. Add the second-personality and missing-drain cases explicitly. [Codec runner](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/protocol/tests/check.py) · [Launcher tests](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/desktop/launcher/tests/routing.rs) |
| x86 VM | Native SMP4 log-reader soak, Unix personality and POSIX tests, x86 PCI restart harness | Mixed and native-only boot, Linux spawn/fork/exec/signal/futex behavior, subsystem death, fd rights, stale epoch and interrupted release under traffic. Use translated PCI with both supported IOMMU backends where relevant. [Soak](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/stability/run.py#L176) · [PCI restart harness](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/user/service-check/test-x86-vm.py) · [Personality fixture](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/user/personality-test/src/main.rs) |
| Arm and RV VMs | Native std/thread smoke, Arm virtio provider restart and shipped-age checks, five-vm graph, phone-VM fakes | Native launch without unixd, clocks, storage generation/rebind, replacement of a failed service, typed boot grants and rollback. Verify the app-facing contract on both ISAs. Use separate virtio function owners when testing independent failure domains. [Native cross-ISA smoke](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/toolchain/test-cross-vm.py) · [Service and storage fixtures](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/aarch64/test-virtio.py) · [RV graph runner](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/rv64/run-graph.py) |
| Hardware | The per-platform cases at the end of the review, plus existing restart and PM procedures | Record source, image profile, granted resources, sequence and deadlines, and the observed release/retention result. Use disposable storage for forced failure. Keep phone tests RAM-booted. Run repeated five boots for its intermittent stall. For performance changes retain same-workload before/after measurements, including clocks for GPU work. [Hardware release constraints](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/DRIVER-RESTART.md#L82) · [Validation procedures](https://github.com/fairfieldt/dross/blob/b3de6ef1b04b2de09688bc2d7e291db24e85c569/dross/STABILITY.md) |

Each change should leave a bootable image and a named rollback point. Keep work whose behavior, authority reduction or recovery improvement the corresponding test demonstrates. Where a machine cannot prove quiescence, document the retained owner and backing and expose the need for reset to the supervisor. Reporting “restarted” would hide the very failure this work is intended to contain.
