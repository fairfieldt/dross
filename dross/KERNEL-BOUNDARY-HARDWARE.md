# Kernel and userland boundaries on hardware

November 23, 2026. The starting kernel and Oscar userland were `a711de88b`. The OnePlus 6 Bluetooth comparison also ran the shipping owner from `180478f65`. Hardware-specific changes and exact build identities are recorded with each test. The original [architecture review](KERNEL-BOUNDARY-REVIEW.md), [implementation plan](KERNEL-BOUNDARY-WORK.md) and [software verification](KERNEL-BOUNDARY-RESULTS.md) describe assignments A through J.

## Five · RV64, Cedar and NVMe

The HiFive Unmatched A00 booted Dross via stock U-Boot. With the hub plugged directly into Pinkerton, the FT2232H presented its JTAG and serial channels and the HDMI adapter appeared as USB3 Video. The FTDI console carries U-Boot commands and Dross serial output, Ethernet carries the boot image, and the HDMI adapter independently captures the display. The runner now discovers UART channel B by USB identity so a different macOS port name works. [Five operator procedure](rv64/README.md)

On the physical Intel 600p, the read-only test read 512 MiB with 4,114 completion interrupts, refused a write, cleared bus mastering and reported a 50 ms shutdown. The first test checker failed to parse the duration appended to a valid receipt. The corrected checker passed the same physical test. A separate desktop boot mounted storage, and the following boot reopened the data and matched the previous bytes. Stopping the mounted NVMe owner released PCI function 06:00.0. A fresh owner and filesystem server read the expected file, and the next boot verified its bytes again. Four independent graph starts reached Cedar. Two runs of the native Cedar client each passed four pixel checks and received all 32 frame acknowledgements. In one capture, 88 of 573 sampled HDMI frames showed all four color patches. The serial log recorded NVMe and graphics shutdown before return to stock firmware.

## Indite and Enlight · Mac Pro 6,1

Both machines exercised the C600 policy. Reading the register after applying the policy yielded 0x08. In independent outlet tests, the operator verified the RAM-only Dross guest, removed AC, observed the machine go offline, restored AC and verified a fresh stock Linux boot. The two physical recoveries establish behavior that register readback alone could not demonstrate.

On both machines the corrected D700 desktop check exercised both Vulkan buses, focused input, a real terminal command and reply, PTY end-of-file and checked compositor exit. An initial check had treated a legitimate seat-reset event as a failed input. The fixture now handles that event while continuing to require the input it asked for.

The Quake timedemo exposed an authority leak. Init allocated a PCI connection for the RAM-only asset coordinator, which correctly rejected a sixth handle beyond the five its contract allows. A graph entry can now specify `%pci=none`. Init then omits the connection before allocating either endpoint. The Mac timedemo image uses it, and older unmarked graphs retain their behavior. The exact-five check passed in QEMU with and without pcid, and the updated init cross-built for x86-64, AArch64 and RV64.

Under sustained SSH traffic, each BCM57762 went through an orderly owner restart and a forced owner death. The PCI manager reported release, the private receipt reached init, and three owner generations were observed on each machine. Indite completed 107 transfers of 8 MiB and Enlight completed 103. Both returned to stock Linux.

The native service-image trial on Indite updated a running Oscar settings service using a read-only program directory. The client reconnected after restart, and init rejected invalid candidates and returned to the known-good image. The host verified a fresh network challenge and 70 records across nine phases before the machine returned to stock Linux. Its scratch filesystem was in RAM. [Service-image fixture](stability/service-images/README.md)

On Enlight a native-only Dross image persisted four run-specific log records on a known USB ext4 partition. Those records attest to read/write/sync and delegated file rights, all 18 native protocol checks, early/joined/flushed/fault log parity, and the native IP fixture. Linux recovered the exact bytes after reboot. Filesystem checks returned zero before boot, after return and after removing the test file. Earlier network-only attempts produced no witness. This USB run is the physical evidence for the native diagnostic suite.

The clock comparison used Dross KVM guests on Indite's physical Xeon E5-1650 v2. The host stayed on Linux throughout. Four alternating guest boots measured median direct clock calls of 477 and 473 ns on baseline `b3de6ef1b`, and 433 and 435 ns on the integrated kernel. Both revisions passed all 20 full TUN checks. Focused tailnet receive medians were 86.8 and 158 Mbit/s respectively, from three transfers per boot. Corresponding raw-link medians were 211 and 222 Mbit/s. The throughput measurements cover the whole workload and vary with the link.

## Hallow · Apple M2 J413

The physical codec fixture observed AP88 low, and ADMAC completed 14 silent periods without errors at 47,999 Hz. The production desktop joined its saved Wi-Fi network and launched Quake twice with fresh compositor surfaces. On audio-owner death all 24 ADMAC channels stopped with empty rings before SID2 release. The replacement acquired a fresh lease.

The corrected SID2 deny fixture completed 169 advances and 170 queries, both flushes and the final 54-register checks before its original deadline. An orderly PCIe link-owner restart handed 2,377 bytes and 12 handles to the replacement. Authenticated SSH over Wi-Fi returned while the Bluetooth dependent stayed live. After a forced owner exit the kernel disabled root bus mastering, reset the DART, waited for the dependent and verified a secondary bus reset. A third owner restored Wi-Fi, Bluetooth HCI and authenticated SSH.

During a separate model-loss run with active playback, the kernel recorded cutoff completion 14,458 ns after the deadline and the surviving audio owner observed AP88 low 200,083 ns after the deadline. These are on-board digital observations. An independent electrical trace is still needed to measure the pin transition itself.

The device exposed a second inactive bypass-selector value at SID2 admission. The updated selector check accepts both observed inactive encodings. An object-code audit also found that the compiler-generated urgent interrupt entry needed 816 bytes while admission reserved 784. The corrected normal and private test ELFs reserve 816 bytes and passed the audit over all eight emitted interrupt windows. The physical private image, instrumented by the m1n1 EL2 observer, reported the urgent interrupt 4,000 ns after its deadline and GPIO readback 26,000 ns after it, during a run with 161,012 copies. An independent debugger read of the stopped board found AP88 low. The control returned to the installed boot gate. [J413 hardware procedure](aarch64/apple/BOOT-PROFILES.md)

## OnePlus 6 · enchilada

All qualification boots used RAM images. The installed successful slot was b. The direct USB connection returned after the trials.

| Boundary | Physical result |
|---|---|
| Bluetooth | The userspace SE6 owner attached on IRQ 639, received advertisements, powered off and quiesced its FIFO and IRQ. A clean successor received 220 reports. Killing the owner while HCI was ready retained the engine and refused the next attach. After reboot it received 202 reports. A separate run with the current shipping owner recorded 14 receive wakes and 42 drained bytes. |
| PMIC | All 49 inventory reads succeeded. Three keys produced six expected interrupts with no stray or missed events. Battery sampling resumed after restarting powerd. Both the owner-mediated and ownerless bootloader-reset routes changed the PON reason from 0x00 to 0x04 and reached ABL. |
| Audio | The muted owner accepted 240,000 frames, completed 50 writes, rendered end-of-stream and tore down playback. Forced loss after the first completed write produced exit 23. Its replacement read amplifier reset low and returned retained-state exit 2. A separate read-only check found all 20 codec capture-enable fields off. An independent GPIO69 or speaker-output trace during these runs remains open. |
| USB and UFS | An orderly stop and a forced exit both exercised USB owner release and transfer. The USB management client reconnected. The UFS owner handed off or reacquired its domain with userdata mounted read-only. The same 45-byte marker reopened after both transitions. |
| Oscar and native diagnostics | The software provider composed the native Notepad window and closed it cleanly. A native client read a structured record using read-only System authority and read the expected file through a delegated Files view. |

A vibration test exposed a provider restart that appeared clean while its successor failed to register with the broker. The fix resumes the broker request sequence. On the A6003 the new provider accepted a fresh pulse. After both orderly and forced SPMI owner loss, the PMIC returned to idle within 51 ms of the active sample. In the merged graph at `53d6db540`, the operator confirmed a fresh pulse after restarting the vibration service, with userdata mounted read-only. On return to the installed system, the direct USB console and /dev/kmsg agreed on both payload and timestamp for a fresh line at 1,203,461 µs. The operator observed all three keys, Ring and Vibrate, and felt a pulse. The switch in its Silent position repeatedly read all three GPIO inputs high. That position remains unqualified on this handset.

The combined phone builder passes existing-only storage mode directly to ufsd during an operator hardware check. The block owner declines provisioning and slot changes, fsd mounts the existing volume read-only, and Dropbear uses a temporary RAM host key. The finite radio-free browser profile continues to use its separate graph. [Phone PMIC procedure](phone/PMIC-QUALIFICATION.md) · [Bluetooth procedure](phone/plans/bluetooth.md) · [Muted audio procedure](user/qcom-audiod/README.md)

## OnePlus 6T and Steam Deck

The installed 6T on successful slot a reported 4%, 3.621 V, negative pack current and a zero charge-current limit despite USB power. Its direct USB management, launcher and power service were available. Seventeen 6T builds passed offline loader checks. The charging task subsequently measured 46 mA into the pack and 36–37 mA at the PMIC on one attachment. With watchdog renewal withdrawn, current stopped while the programmed limit was still positive. The installed system returned at 4% and 3.626 V. The battery still needed sustained charging before the hardware boots. The 6T Bluetooth, PMIC, muted audio, USB/UFS, graphics and logging results remain open.

The Steam Deck is on hold at the user's request. Its resource ticket was released. The three physical S3 cycles and the RADV launch and shutdown checks remain open.

## Evidence

In the primary Dross checkout, the device reports, raw serial or network observations, image and source hashes, and restoration records are under `results/kernel-boundary-hardware-20261123/`. The `clock/`, `service-images/` and `native-rpc/` directories distinguish KVM measurements, physical service updates, and protocol/log fixtures. The combined revision `f6dbf550c` passed the full host suite with 681 Rust tests, and the complete phone-tooling suite passed 181 tests. The tracked procedures above reproduce the builds. The original VM and host coverage remains in the [software verification record](KERNEL-BOUNDARY-RESULTS.md).
