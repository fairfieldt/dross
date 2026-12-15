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

The trust boundary includes the boot bundle, init, service binaries and kernel.
Raw PCI ports themselves cannot limit which device the guardian addresses.
The code removes the watchdog write path. Filesystem readback establishes what
fsd serves after sync, not power-loss resilience. Host tests and i586 builds
do not establish reset behavior, recovery selection or successful reprogramming
on hardware. The only retained evidence used for testing was read locally.
