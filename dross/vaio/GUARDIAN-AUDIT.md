# VAIO rollback guardian safety review

The former standalone graph settled a boot slot before the report was saved.
It also let the ROM owner reclaim the PCI ports and stop the trial watchdog.
Neither action is part of the guardian now.

- Only the optional physical VAIO graph carries the guard and saver. Init
  checks the protected routes in `guardian.routes` before starting any child.
  The guard receives the CF8/CFC ports, the 512 KiB ROM window at
  `0xfff80000` and a private, write-only evidence channel. It cannot use
  storage or a trial endpoint. Exit zero and a valid report are both required
  before unixd, the broker or pcid. A timeout holds startup without resetting
  a potentially active transaction.
- The guard derives the only recognized candidate from exact recovery bytes.
  Stock starts do not issue ROM commands. A partial normal sector is eligible
  for restoration only when CPUID identifies recovery. The hardware
  transaction remains limited to restoring stock in sector `0x0c`. This
  feature can change flash on a non-stock machine. Ordinary builds omit it.
- Qualification and resident guardians are different binaries. The
  qualification binary contains no `FlashWindow`, flash engine, protection
  probe, erase, program, autoselect or recovery-write symbol. It accepts only
  the exact stock sector and requires GRUB's exact 300-second M7101 trial
  timer. The resident binary contains only the fixed-sector stock restoration
  route. A resident trial must inherit that exact timer before any bank read;
  a boot or previous slot accepts either it or a stopped timer, never another
  running watchdog value. The slot is bound into the evidence.
- The kernel copies one handle-free message. The 32 KiB ceiling fits inside
  the 64 KiB channel limit. The retained preflight report was 9,405 bytes
  (`results/vaio-cms-software-20261213/preflight-trial-20261214/`). Excess
  bytes or handles yield a failed read, never truncation. Both receivers
  require peer closure after the frame. No shared writable memory survives.
  The private sender establishes provenance. Length, mode, a 128-bit boot
  nonce and SHA-256 catch
  stale or corrupt frames. The digest cannot authenticate a compromised owner.
- After fsd is ready, the one-shot saver uses the direct data directory
  sequentially with boot-update. It creates a new per-nonce file exclusively,
  syncs the file and directory, reopens it, and checks the entire file through
  EOF. The nonce does not depend on the VAIO's dead/repeating RTC; an unlikely
  repeated nonce or partial save fails closed without replacing evidence.
  A successful process exit and a single exact `saved` acknowledgment precede
  the session and boot-update. The ordinary boot-update service alone settles
  slots. Its i586 apply path rejects lost or duplicated grants, including a
  missing booted channel. Only init's exact `ok` permits trial confirmation.
  Only ali-watchdog receives the confirmation to stop the timer.

The first physical qualification is a deliberately unconfirmed trial. Its
graph omits boot-update, proves the exact armed timer in the digest-bound report,
keeps the session reachable for 120 seconds, then requests the normal VAIO
restart. The kernel command line turns that restart into an ACPI switch-off and
RTC-alarm power-on, avoiding the documented post-USB warm-reset BIOS stop.
GRUB marks the tried image failed and starts the exact recorded previous image.
The host accepts success only after observing the live trial with no slots
report, validating its one new nonce-bound stock report, then observing the
exact previous hash with the trial cleared and rereading the same report. A
hang still has the chipset watchdog as a fallback. A timeout retains controller
custody until a later read-only reconciliation proves the exact safe state.
The host also binds the qualifier's fallback to the exact ordinary VAIO build
and install receipts, compares both durable report reads byte-for-byte, and
serializes install, run and stop across all aliases of the physical machine.

The final post-review binaries were built separately. The stock-only qualifier
is SHA-256 `2e615646740b3d681ebb6debf7e0e008caf3805990a7321cc57f69fc41094f2f`
and has 21,550 Pentium-valid instructions. The resident is SHA-256
`73806156d5c5588f20aa987fa9a8e398489c29d32127f0eec68466265a7aa265`
and has 25,864. Symbol inspection found the flash adapter, command engine and
stock-recovery methods only in the resident binary, not the qualifier.

The separately reviewed writer-withheld image was built from commit
`f2c82c872c9618ced8ead9faeaf69cb2787163dc`. Its boot image is SHA-256
`beb5d2f908df42b66813fe7215cbf02051d757eda818f5ac1c94934b8bde3643`.
The unpacked local writer ELF was SHA-256
`1f7b6c83932d46b9f3d36a8888f7d59aeafabac6063c2e5dab1a84dc4c96aa87`;
all 28,719 decoded instructions were Pentium-valid. Independent review found
no A1 data-port write, ROM-window write, flash engine, erase, program or
rollback code in that linked ELF; all eight 32-bit port writes addressed CF8.
The packed writer module had 28,717 Pentium-valid instructions and no
unsupported instruction. Focused host tests and injected-failure tests passed.

The physical writer-withheld trial passed on 2026-12-15. The writer proved the
exact armed watchdog and refused before bank selection with zero PCI
configuration-data writes, ROM-window writes, erase commands and program
commands. Its saved report and host reread are byte-identical and hash to
`90fe23f7f73eb4d24422ed082abba108338aa4512becd9b1efcb8a3b71eed513`.
After the controlled cold cycle, resident image
`4fb15367752aac6fdb0a4302ecf228491aea81507460574dfca97ceee552bcd9`
read all three CMS banks twice and independently proved the stock normal
sector, exact recovery copy, protected ranges and BIOS. It selected
`rollback_action=none-stock`, issued no erase or program command, restored A1
to `0x06`, and produced a durable report. The host result is `status=pass`,
`safe_to_release=true`, with the trial cleared and no rollback pending.

## First controlled write result

The independently reviewed authorized image was built from commit
`13fbb78a3b6def86f7f04f65f3712ca3fb57ac64`. Its boot image is SHA-256
`917ccae4d09e270ea62c353725cf7d8c53806c0feaa8b7fb747c1661061e13ce`.
The controller durably consumed its one-use receipt before staging it and
required resident guardian
`4fb15367752aac6fdb0a4302ecf228491aea81507460574dfca97ceee552bcd9`
as the exact previous image.

The physical trial passed. It changed only the 24-byte version field in normal
CMS sector `0x0c`. Full bank-1 readback matched candidate SHA-256
`aa415eab12f51dc86a8fc6fdfe33a1cb53fdf8be1b5e7bfcbbfd55fbbd06f2f4`;
the sector matched
`f47e009b606251ea3a61b5f4570b0307afcdee2827bab6803252d3d1bacc1270`.
The modified normal CMS booted the Dross desktop. The unconfirmed trial then
cold-cycled into the resident guardian, which recognized the candidate,
restored exact stock, read the complete normal CMS twice, and independently
proved recovery CMS, boot/OEM data, BIOS, and A1 restoration unchanged.

The saved writer report and independent reread are byte-identical and hash to
`4521e29af29a54712e3dddcdef776384377616639ccaaf14422e54791f2bcfdf`.
The guardian report hashes to
`0840b544fdbf9e57a33dd68036ad3fb713333179eec8ac9517423de669d7f74b`.
The controller ended with `status=pass`, `safe_to_release=true`, stock in the
boot slot, and no trial or rollback pending. The receipt is permanently marked
`completed-stock-restored`; the one-use authorized build route is retired.

The trust boundary includes the boot bundle, init, service binaries and kernel.
Raw PCI ports themselves cannot limit which device the guardian addresses.
The code removes the watchdog write path. Filesystem readback establishes what
fsd serves after sync, not power-loss resilience. The hardware trial now proves
successful normal-sector programming, complete readback, a boot from the banner
candidate, and exact guardian restoration. It does not prove behavior under
power loss during erase/program or the processor's native recovery-CMS selector.
The ordinary writer remains authorization-withheld. Any payload-changing trial
requires a new candidate-specific reviewed patch and explicit approval.
Retained hardware evidence was read locally.
