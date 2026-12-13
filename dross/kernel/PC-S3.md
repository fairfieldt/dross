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
  PCI configuration requires the original bus-zero inventory with every
  peripheral/bridge BME clear and an empty bounded range if the Ricoh socket
  is configured. Only the physical TM5800 host function itself must read BME
  set (hardwired; see the Guide §2.3.1, PCICMD). This does not exempt any
  driver from draining DMA. No PCI config registers are written. If requested, clean pre-entry refusals get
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

## Physical Sony: stop PCI arbitration for STR

The [TM5500/TM5800 BIOS Programmer's Guide (June 14, 2002)](https://datasheets.chipdb.org/Transmeta/Crusoe/TM5800/TM5800_BIOSGuide_6-14-02.pdf)
Table 15 (p. 89) recommends disabling PCI arbitration for S3 and requires the
STR snooper to recognize the transition. §4.5.1 (p. 91) specifies PM_CR2 bit
0 (`ARB_DIS`), **not** Command.BME. §2.2 (pp. 21–22) and §2.3.1 (pp. 40–41,
51–52) define the decode and snooper fields. Neither the reset address 0x22 nor
the ALi example address 0x30 is a Sony register assignment.

* Early boot logs the raw dwords `78`, `F0` and `F4` from the identified
  `00:00.0 1279:0395`, without accessing PM2. We require `PM_CR2_ADDR`
  (78–79) = the Sony FADT's one-byte PM2 port 0x8030, `PM_CR2_EN`
  (7A bit 6) = 1, and `PM_CR2_FORWARD` (7B bit 6) = 0. With forwarding set,
  another component may see the write; the FADT and VNB readback don't prove
  its effects there. We have no verified shared-write path for the ALi.
* Require the write-only STR snooper to match the exact PM1a write: F0–F1
  = 0x8086, F2–F3 mask = 0x3c00, F4–F5 data = 0x2c00 (S3 type 3 plus
  SLP_EN), F6 = 2. An unverified configuration withholds the wake vector;
  no decoder, forwarding or snooper settings are changed.
* PREFLIGHT and ENTER recheck live configuration, and require PM2 to read
  0 (arbiter running, reserved bits clear). Only ENTER after driver drain
  and the other preflight checks writes 1 and verifies it latched. A clean
  pre-entry refusal after the write requires proof of the original byte.
  On FACS wake, with IF clear, recheck PCI inventory/BME, live VNB decode
  and the PM2 byte; clear ARB_DIS if necessary and verify 0 before releasing
  any driver. Uncertain ownership or state after writing is a masked halt,
  never permission to cancel or resume driver DMA.
* No PM2 access or Crusoe register checks on the KVM/PIIX profile. Boot logs
  and a `sleep-park` rehearsal (no ARB_DIS write) cannot demonstrate that ARB_DIS latches
  or that physical suspend/resume works.

Build and boot the `vaio-vm` target with `cargo xtask build/run/stop vaio-vm`
on its normal graph. Seeing the nonzero vector at boot is **not** evidence
that S3 occurred. End-to-end acceptance needs a correctly quiesced ordinary
desktop, observed firmware suspend and wake, then verified device/OS service
through the same retained processes. KVM cannot certify a physical VAIO.
