# Dross and Oscar boundary verification

The [review](KERNEL-BOUNDARY-REVIEW.md) records what was present at `b3de6ef1b`. The [work plan](KERNEL-BOUNDARY-WORK.md) defines the acceptance criteria. This record distinguishes results obtained in the combined tree from hardware checks that require the real device.

## Storage and native userland

The Arm integration test boots one kernel and the same native client in two configurations. In the native configuration init receives neither the Unix server nor its root archive. In the mixed configuration a BusyBox shell reads the same file and uses the same TCP service as the native client.

1. A native client creates a file in its delegated directory and syncs the file and directory. The host cuts power to the VM while the disk is mounted and checks the ext4 state.
2. On the recovered disk, the client opens the file, sends its contents over TCP to a host echo server and checks the bytes returned. It keeps its directory and network handles while a separate operator restarts `fsd`. The same client opens and sends the file again.
3. Init requests an orderly shutdown. The host checks the filesystem state and journal recovery flag after QEMU exits.

Before the native shutdown participant was integrated, the native app passed both file and TCP checks and init exited with status 0. The host still found an unclean filesystem requiring journal replay. At `e5f1a3d76`, both guests passed all three steps. Native shutdown logged a successful drain from `fs-end`. The mixed guest drained its registered Unix mount.

Run from `dross/` on an Arm QEMU host with the build prerequisites installed.

```sh
sh aarch64/build.sh rv-smoke
python3 netstack3/build-netd.py --arch aarch64
python3 unix/build.py --arch aarch64
python3 aarch64/test-virtio.py native-providers mixed-providers
python3 aarch64/test-service-images.py native
python3 aarch64/test-service-images.py mixed
python3 aarch64/test-service-images.py hosted
python3 aarch64/test-storage-shutdown.py
```

The native-only and mixed update fixtures exercised the bundled executable, live replacement from the delegated program directory, service handoff and rollback. Both disks passed `e2fsck -fn`. The fixtures also exercised malformed bytes, a changed exact length with the same page padding, an old directory alias, a stale or absent build record and a wrong-ISA image. The hosted fixture delivered SIGTERM through the selected Unix instance with no root archive. The shutdown fixtures injected refused requests, missing or late replies, flush failure and controller-stop failure.

## Decisions backed by tests

| Boundary | Verified behavior |
|---|---|
| Unix instances | x86-64, Arm64 and RV64 VMs exercised distinct mount and network views. Killing one Unix instance while a request was in flight did not send that request to the other. Init handles orderly power requests, and gives unixd a separate diagnostic grant. [Instance contract](API.md) |
| System calls and clocks | Generic supervisors received the original overlapping syscall number and all six arguments on all three ISAs. The measured x86 direct clock call took 0.20 µs with explicit Linux acceleration and 3.65 µs with forwarding and a prototype vDSO. Go resolved the vDSO, but direct syscall callers bypass it. Keep acceleration on explicitly enrolled Linux processes. [Trap and clock fixtures](user/personality-test) |
| PCI release | x86 KVM tests covered restart and owner death with both Intel and AMD IOMMUs. Init checks a private release receipt. An unknown or quarantined function holds back the whole service. The Arm fixture checked owner identity and cutoff behavior on close, transfer and death. [Release contract](DRIVER-RESTART.md) |
| Power | QEMU entered S3 and woke on four and eight AMD vCPUs. A refused participant caused rollback through the completed steps. After uncertain entry or wake the backend retains the device gates and DMA backing. [Power contract](user/powerd/POWER.md) |
| Graphics | The launcher selected software, GLES or native Vulkan from the provider. Missing grants produced a launch failure before window registration. An Arm VM obtained fresh renderer endpoints after loss and checked close for direct and supervised clients. [Routing tests](desktop/launcher/tests/routing.rs) |
| Diagnostics and RPC | Native fsd and TCP ran without unixd. The x86 tests compared structured records with the existing kmsg bytes and cursor through all four old/new kernel and unixd combinations. Arm exercised log wrap and rotation. [Protocol and verification tools](protocol/tests) |

## Driver and boot interfaces

- **M2.** The resolved graph supplies a versioned request for AOP, jack and SID2. Invalid records supply none of those optional grants. Playback and denial are mutually exclusive. The old init-text selector is gone. The host tested malformed inventory and profiles, and Arm QEMU exercised cutoff owner loss. [Boot profile contract](aarch64/apple/BOOT-PROFILES.md)
- **Phone Bluetooth.** The owner runs the GENI FIFO, pins and receive IRQ. Its new control call is 166. The kernel checks the clock rates and DMA isolation before allowing access. An unclean exit retains the port until reboot. [SE6 contract and checks](phone/plans/bluetooth.md#se6-user-owner-qualification)
- **Phone PMIC.** Vibration, buttons, battery and bootloader restart use scoped SPMI endpoints. The image builder selects ownership from the persistent driver route. Packing the executable alone leaves the ownerless path in effect. Malformed requests permit neither raw delegation nor the direct reset path. Old PMIC slots 145 and 146 stay reserved. Call 167 is the bounded qualification watchdog step. [PMIC qualification](phone/PMIC-QUALIFICATION.md)
- **Phone audio.** The user-mode owner runs APR and PCM on a fixed transport. The muted graph uses Oscar's audio broker and mixer. QEMU exercised endpoint loss and reconnection through the original view, and both amplifier models passed sequencing and simulated cutoff cases. The kernel retains PAS, DMA fences and independent physical mute. Playback call 164 uses the existing ADSP session object. The shipping audible diagnostic stays available pending physical proof. [Muted playback contract](user/qcom-audiod/README.md)

The host ABI check pins these numbers, native diagnostic record call 165 and legacy log call 90. Legacy kernel and bundle pairs provide rollback for the hardware cohorts. [ABI checks](abi/tests/syscall_numbers.rs)

## Physical runs

Use the combined source revision for the kernel, boot bundle and qualification clients. Record the model, profile, revision and observed finish or retention outcome with each capture.

| Target | Run and acceptance evidence |
|---|---|
| M2 J413 | Use the desktop, jack, silent playback, SID2 denial and urgent-low cases in the [boot profile procedure](aarch64/apple/BOOT-PROFILES.md). Check exactly which capsules reached init. Record independent AP88 readback and the outcome of owner loss. Keep the previous bootable kernel and matching bundle available during trial. |
| OnePlus 6 and 6T Bluetooth | RAM-boot each board's SE6 profile. Verify attach, receive, power-off, clean reacquisition and retention on unclean exit. The old UART calls remain available while both models are being qualified. [Exact commands and firmware inputs](phone/plans/bluetooth.md#se6-user-owner-qualification) |
| OnePlus 6 and 6T PMIC | Exercise vibration, buttons, read-only battery and inventory clients. Test reset to bootloader with the owner running and with the ownerless image. Check restart and the absence of unrelated register access. [PMIC qualification](phone/PMIC-QUALIFICATION.md) |
| OnePlus 6 and 6T audio | RAM-boot both the normal muted and owner-loss profiles in the [SDM845 procedure](user/qcom-audiod/README.md). Record all 50 writes, rendered end-of-stream, the retained-state result on relaunch and physical GPIO69 reset throughout. Check the model-specific polarity. Capture stays off. |
| Mac Pro 6,1 | Confirm that the C600 owner's write preserves unrelated bits and that its readback selects recovery after AC loss. An attended AC-loss trial establishes whether the machine actually returns. Repeat a supported app launch on both D700 routes and check close. |
| Steam Deck | Use the opt-in S3 graph and record each participant's prepare, cancel or resume. Run three sleep/wake cycles on the docked LCD Deck and check display, input and Ethernet. On uncertain wake, check the retained device and DMA backing. [Physical power procedure](user/powerd/POWER.md#physical-qualification) |
| Five / Cedar | Run the native GLES client on the supported Five graph, check its pixel results and frame acknowledgements, then close it and check storage and engine shutdown. Repeat cold boots to cover the intermittent startup stall. |

Storage qualification on Five still needs a mounted NVMe device. Driver retirement also needs physical evidence for J413 SID2 and PCIe, and for OnePlus USB and UFS. In each case record whether a new owner actually reacquired the device or whether the former backing and authority remained retained. [Driver restart procedure](DRIVER-RESTART.md)

Use disposable data for physical storage failure cases. The forced power cut above was performed on a newly created VM disk.
