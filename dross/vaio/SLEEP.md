# VAIO desktop S3

This is an **operator-requested** transaction on the ordinary VAIO desktop; lid close does not start it.
A successful `sleep-check` or `sleep-park` is not evidence of waking from S3. The PIIX desktop is a
different inventory: no Sony EC, SPIC, Motion Eye, watchdog, NTFS wrapper or M6 panel.

From a root shell (the existing `/dev/initctl` capability):

* `initctl sleep-check`: asks the private firmware route and every owner in the fixed inventory if it can participate.
  No PARK, AML `_PTS`, alarm arm or kernel suspend syscall. Devices must recheck at PARK.
* `initctl sleep-park`: the **disruptive rehearsal**. PARK all owners; `_PTS`, arm/read back a real recovery alarm,
  and run the real kernel PREFLIGHT. If accepted, do not call ENTER; CANCEL back through the actual drivers.
  A successful exit means every required CANCEL completed. SSH and display can pause in the middle.
* `initctl sleep`: same path through PREFLIGHT, then privileged ENTER. A positive resumed receipt is necessary for
  WAKE, and the user receives success only after the last owner has verified Running. A confirmed no-sleep rolls
  back with CANCEL; it is not reported as a successful sleep. Neither reboot nor a fresh graphical session stands
  in for restoring the original desktop.

Use `sleep-check` and `sleep-park` before an attended hardware attempt. A physical trial should start with no
outstanding boot update, no external writable file mappings, Bluetooth off and capture/playback idle; stop if
any owner refuses. Check the *same* desktop/processes, native resolution and cursor, keys and stick, a synced file,
SSH on the same cable, AC/battery, backlight, camera and audio after restore. The normal live driver restart
controls are available again only after the transaction has finished. Device reinitialization belongs to
the owning driver while its original leases and DMA buffers are still held; blind stop/start is **not** a resume
method. Never work around a refusal by removing an owner from the graph.

## Boundaries

`powerd::vaio_plan` fixes the order. Users cannot specify PM1 values, omit a participant, or pass hardware
capabilities. Init accepts requests only in the final desktop session wait, excludes driver launch, stop and PCI
release, and holds the ordinary terminal transition lock. Device CHECK, PARK and CANCEL/WAKE receipts (VSP1/VSA1)
bind to a monotonic epoch and operation over private channels. A known PARK refusal guarantees the owner did not
change state: only already-parked predecessors receive CANCEL. Unknown PARK/ENTER/restore is **not** a known
refusal: retain gates, do not free buffers, do not continue into dependent drivers or normal restart.

Both interleavings require PCI, then **both** OHCI BIOS handoffs, before `_WAK` and normal EC/SPIC/i8042 service.
Sony `_PTS(3)` saves SPIC resources and clears two USB power bits in GP14; PCI restores those bits. `_WAK(3)`
restores the SPIC resources and calls the firmware's `PHS(0xc4)` through the 0x415-byte SMI0 mailbox. acpid needs
that exact AML region (not arbitrary NVS), the kernel-provided FACS vector, the existing scoped port grants and
the private RTC index/data pair. The 20 s recovery alarm is checked and restored, including the Sony CMOS day
comparator at 0x0d. The AML owner never writes SLP_EN. No use of CMS-reserved memory.

Look for `powerd: S3 ...` records in the kernel log; `Rehearsed`, `Denied`, `NoSleep`, `Resumed` and `Retained`
are distinct. Refusal, made-up data and suspended participants without a platform transition are never reported
as a wake. With no proof of Running, a retained transaction requires external operator recovery; no automatic
power cycle or service relaunch is attempted.

## C1MSX R0248E0: hardware entry is blocked

On `d0228001c`, boot printed `78=0x00588030 F0=0x3c008004 F4=0x00022c00 PM1a=0x8086`.
The PM2 address and enable/forward bits match the internal-only policy. The STR write
detector's address **0x8004 does not equal 0x8086**, the FADT PM1a control address.
The kernel consequently published a zero wake vector and `initctl sleep-check` refused.
See `results/vaio-acpi-20261213/s3-{kmsg,check}-6.log`. Neither a write to the alternate
address nor changing the detector is justified by this observation. Resolving this needs
Sony-specific documentation of how the firmware routes the sleep write.

There is an independent blocker. Before the STR check was added, `d83e20182` found an
unowned ISA bridge at 00:07.0 reporting Command 000f. See `s3-check-4.log` in the same
directory and `../user/pcid/ALI-ISA-S3.md`. A fixed capability is not a legacy DMA drain.
The unused Realtek and Ricoh paths also require live qualification. Do not interpret an
earlier blocker as evidence that later participants passed. No physical PARK or ENTER.

On `vaio-vm`, `030b21f7a` resumed twice with the same desktop (see
`results/vaio-s3-pci-20261213/`). `d0228001c` rehearsed and resumed, then refused another
attempt at fsd. `9bb7cbf8b` reproduced a refusal with one sync awaiting a flush; the guest
remained usable and stopped normally. Reproduce from `dross/` using `cargo xtask build
vaio-vm --source SHA`, `cargo xtask run vaio-vm`, then the commands above over the guest's
SSH session, following serial output while the NIC is parked; finish with `cargo xtask stop
vaio-vm`. No VM result qualifies the physical Sony.
