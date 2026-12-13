# Single-CPU i586 ACPI S3 boundary

`pm-wake-vector` in init's kernel manifest is zero/absent unless the platform
matches. Nonzero means the kernel has a suitable low wake page, **not** that
the desktop is safe to suspend. It changes nothing until the coordinator and
acpid prepare a sleep. This is the ordinary OS, not a special boot image.

* On bare metal require GenuineTMx86 family 5/model 4, the exact C1MSX
  R0248E0 FADT and DSDT from `acpi/tests/vaio-c1msx/`, and their FACS32.
  The virtual profile requires a hypervisor, BOCHS FADT and i440FX/PIIX4 PM.
  Both use one PM1a I/O control and no PM1b. No Deck, APIC, long-mode, IOMMU,
  generic ACPI-PC or S4 fallback. No access to reserved Crusoe CMS memory.
* Reserve the FACS target at 0x70000 only if the whole page is conventional
  RAM below the EBDA and outside loader reservations. It is in the reserved
  first MiB of the frame allocator and excluded from device mappings. acpid
  owns FACS prepare/restore, `_PTS`/`_WAK`, SCI and the RTC (+day alarm on
  Sony); the kernel neither writes the FACS nor consumes CMOS status C.
* Use `SYSTEM_SUSPEND` and `pm::x86::Request` as in [PM.md](PM.md).
  PREFLIGHT and ENTER check a fresh bounded recovery deadline, actual shared
  FACS32 vector (no 64-bit vector/request), matching PM1 control/S3 type,
  cleared wake/RTC status, RTC_EN and CMOS alarm interrupt enable. The private
  coordinator must freeze and drain every engine first. A second check of
  PCI configuration requires the original bus-zero inventory with **no BME
  exceptions**, and an empty bounded range if the Ricoh socket is configured.
  No config registers are written. If requested, clean pre-entry refusals get
  PRE_ENTRY_REFUSED; busy/consumed request is not a cancellation receipt.
* ENTER copies the real-mode image, saves i386 callee registers and stack,
  descriptor state, CR0/3/4 and x87, captures TSC and flushes caches before
  setting SLP_EN. Do not interpret execution past the OUT as success or try
  to reactivate drivers: only an armed FACS entry can unwind the checkpoint.
* The BIOS must return with RAM intact. A small private PSE directory with
  low and higher-half aliases bridges real mode to the original CR3; no
  identity mapping is installed into any process. Restore original GDT, IDT,
  TR (including current I/O bitmap), TLS/segments, retained stack and x87.
  No video ROM POST or display MMIO. Restore TSC with readback (monotonic
  time excludes sleep), PCI config selector, LongRun policy, PIC vector bases,
  ELCR, masks and one-shot PIT including held IRQ deadlines. With two valid
  RTC readings, advance the existing wall-clock epoch by their difference;
  the VAIO's RTC need not be set to the current year.
* Return KERNEL_READY|RESUMED only after the kernel owns a consistent
  machine again. Device registers, non-kernel interrupt routing, lost edges,
  storage, display and USB are still their drivers' responsibility. A failed
  post-commit check stops with interrupts masked, not a cancellation or wake
  receipt. Firmware must preserve the ability to reach high RAM and not start
  a PCI bus master. Do not infer progress from whether the panel is lit.

Build and boot the `vaio-vm` target with `cargo xtask build/run/stop vaio-vm`
on its normal graph. Seeing the nonzero vector at boot is **not** evidence
that S3 occurred. End-to-end acceptance needs a correctly quiesced ordinary
desktop, observed firmware suspend and wake, then verified device/OS service
through the same retained processes. KVM cannot certify a physical VAIO.
