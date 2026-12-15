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
- The kernel copies one handle-free message. The 32 KiB ceiling fits inside
  the 64 KiB channel limit. The retained preflight report was 9,405 bytes
  (`results/vaio-cms-software-20261213/preflight-trial-20261214/`). Excess
  bytes or handles yield a failed read, never truncation. Both receivers
  require peer closure after the frame. No shared writable memory survives.
  The private sender establishes provenance. Length, epoch and SHA-256 catch
  stale or corrupt frames. The digest cannot authenticate a compromised owner.
- After fsd is ready, the one-shot saver uses the direct data directory
  sequentially with boot-update. It creates a new per-epoch file exclusively,
  syncs the file and directory, reopens it, and checks the entire file through
  EOF. A repeated epoch or partial save fails closed without replacing evidence.
  A successful process exit and a single exact `saved` acknowledgment precede
  the session and boot-update. The ordinary boot-update service alone settles
  slots. Its i586 apply path rejects lost or duplicated grants, including a
  missing booted channel. Only init's exact `ok` permits trial confirmation.
  Only ali-watchdog receives the confirmation to stop the timer.

The trust boundary includes the boot bundle, init, service binaries and kernel.
Raw PCI ports themselves cannot limit which device the guardian addresses.
The code removes the watchdog write path. Filesystem readback establishes what
fsd serves after sync, not power-loss resilience. Host tests and i586 builds
do not establish reset behavior, recovery selection or successful reprogramming
on hardware. The only retained evidence used for testing was read locally.
