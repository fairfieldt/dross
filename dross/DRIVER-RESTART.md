# Restarting and updating drivers on a running system

AGENTS.md: every userland driver and service must be restartable and updateable on a running system: stop it,
ship a new build, start it again with the same device grants, without rebooting. Its device must be quiesced
(DMA and interrupts stopped) before the grants pass to the new instance, and its clients must reconnect rather
than fail.

This document is the one contract for that, the audit of every driver against it (2026-11-13, integration
branch `webb3/8feddf3cda` plus the lane and phone branches named below), and who converts what.
ARCHITECTURE.md places it in the platform contract (§2.6) and plans the conversions per platform (§5).

## The contract

### 1. Init supervises: `service` lines

A driver or service that must be replaceable runs from an init `service` line (user/init/src/service.rs, from
#2052's m2/camera 114d8d0c). It is written like `native`:

    service apple-isp @resource/...=... @camadmin=services %key=value

- Init keeps every handle the line names and gives each run a duplicate: kernel resources, broker views,
  channel ends. The peers of a channel end keep one open channel across restarts, because init holds the
  original. A move-only grant (`@!NAME=`) cannot belong to a service; init refuses the line.
- When the process exits, for any reason, init starts it again with the same grants; a run that ends within
  five seconds of starting waits five seconds first.
- A service is named after its program, or `%service=NAME` (not passed on) where one program runs on several
  lines (apple-usbd's PD watcher and two ports). initctl and the log use that name; the shipped build stays the
  program's, and `initctl restart PROGRAM` restarts every line running it. init_conf_check refuses two service
  lines with one name.
- A new build at `/tmp/services/NAME` (or `%shipped=PATH`) replaces the running one at `initctl restart NAME`,
  which `ship.py --restart` runs after writing the file: init asks the program to stop and starts the file. Init
  looks at the shipped path only when it starts a run, so an idle machine has no timer for it; it tells builds
  apart by exact length and SHA-256.

For native files on disk, `files-directory CHANNEL SERVICE PATH...` gives init a broker view for a filesystem
directory. Each absolute path is an alias for that directory. The desktop gives init only the read-only
`programs` service at `/oscar` and `/disk/oscar`. Init uses it for native service images, their `.source` records,
`include` files, native executable paths and file attachments under those aliases. If the directory is
unavailable, services with a bundled image use it. Paths outside the configured directories keep their Unix lookup
on mixed images, including `/tmp/services`.
- At boot, a valid build already at the shipped path runs from the first start: the built-in never runs first
  only to be replaced. So a line whose `%shipped` path is on a disk goes after the `require`/`wait` that the disk's
  server signals; otherwise the path is missing when the line runs. user/init/tools/init_conf_check.py enforces
  it, and every bundle is packed through it (rv64/pack.py): a path under a `mount` must follow that disk's ready
  line, one on no mount (the root, or a link onto a disk) must follow every disk's and any `root` line, and
  /tmp is never on a disk.
- The built-in is the fallback. A shipped file that is not a 64-bit ELF executable for this machine never
  replaces a running build. A shipped build that does not start, or exits with an error within five seconds of
  starting, gives way to the built-in, which runs until a different build is shipped.
- Each run gets `service/stop`, `service-start` (1, 2, ...) and, after a handoff, `service/handoff`.
- A Unix program runs as a service with `%unix=1`: `service /usr/bin/logd %unix=1 /disk/log`. init
  starts it like a `start` line (its arguments are its argv; the line's handles and values its bootstrap) and
  everything above applies, but a Unix program cannot read `service/stop`: when a build is shipped, init ends
  the old run once `%stop-ms` has passed, with no handoff. Its path arguments are on a disk only after the disk is
  ready, so init_conf_check holds them to the `%shipped` rule.

### 2. Stop: quiesce, optionally hand over, exit

The driver side is `dross_rt::service::Service` (user/rt/src/service.rs).

- Init writes `stop` on `service/stop`. `Service::stop_requested()` never blocks; a driver checks it in its loop
  or binds the channel to its notification.
- The driver stops its device: no DMA in flight, device interrupts disabled at the device, coprocessors told to
  stop where they can be. It finishes or fails outstanding client requests.
- If the hardware keeps state that cannot be recreated (a coprocessor iBoot started, buffers a coprocessor still
  reads, a DMA domain whose mappings must stay live), the driver answers with `Service::stopped(bytes, handles)`:
  init passes exactly that message to the next run on `service/handoff` (`Service::handoff()`). Handles in a
  handoff keep their objects alive across the gap: a DMA domain handle keeps the domain and every page it maps
  pinned, so the device can keep using them.
- **A handoff is whole or nothing.** `Service::stopped` refuses (AccessDenied, with a log line) if any handle
  cannot be transferred, and sends nothing; the run then exits and the next starts cold. Build handoffs with
  `service::Writer::default()`: its header counts the handles and each handle's object kind and rights are
  recorded beside it. `Reader` refuses the whole handoff if the count differs, and any handle whose kind or
  rights differ from the record (`handle_of(kind, rights)` also checks what the caller expects), so a missing
  handle can never shift the next one into its place. A handoff that arrived in part is dropped. A handoff
  without the header (an older build's, or a `Writer` made by hand) is read as written, unchecked; a driver
  should use `Writer::default()`.
- A handoff may carry up to 16384 handles (CHANNEL_DEPTH x MSG_HANDLES). Beyond one message's 64,
  `Service::stopped` sends them on a channel of their own and `Service::handoff` gathers them back; init passes
  the first message on unchanged.
- Then it exits. Init allows five seconds from the stop request (`%stop-ms=MS` on the line, up to a minute);
  after that it terminates the process.
- A crash is a stop without a handoff. The kernel must make that safe on its own (section 3).

Test: user/service-check/test-vm.py (AArch64 QEMU under HVF) covers a crash restart, a shipped build replacing
a running one, a handoff of bytes and a page of memory, a capsule given to every start, a build shipped before
boot running from the first start, and a shipped build that fails at once giving way to the built-in.

### 3. Grants: what the kernel guarantees between runs

Grants pass to the next run as duplicates of the handles init kept. For that to be safe and possible:

- **MMIO** (`Resource` Physical → `mem_physical`): mappings vanish with the address space; the next run maps
  again. Nothing to do.
- **Interrupts.** On AIC, GIC and PLIC, closing the last interrupt handle masks the source and frees
  the binding. On x86, pcid keeps its MSI or MSI-X handle until it confirms the device has stopped
  using that route. Closing the last handle starts vector retirement on the target CPU. A wired line
  stays busy until both its I/O APIC route and the old CPU have drained. A successor can retry
  `IRQ_BIND` after `Busy`.
- **DMA through an IOMMU.** Today aarch64 DART and SMMU groups stay `busy` after their owner dies, with their
  tables quarantined until reboot (`dart.rs` Drop, `smmu.rs` Drop); the phone and M2 PCIe DMA view is one use
  per boot. The contract:
  - *Proven release.* When a domain's last handle closes, the kernel checks, per kind of master, that the
    master has stopped, using registers only the kernel trusts, then disables the streams, frees the tables and
    pinned pages and clears `busy`. The proof for the ISP is its power domains reading off (#2052, 68bff254);
    for a plain ASC coprocessor, its CPU run bit clear after the kernel halts it; for USB, the controller halted
    and powered as at creation; for ADMAC, its power off or, powered, every channel stopped by the kernel with an empty descriptor ring. If the proof fails, the group stays reserved and the
    kernel says so: no driver ever gets a group whose master might still write. In dart.rs (`master_stopped`)
    today: ADMAC must read off, or on, in which case the kernel stops every channel and resets its rings while
    the old pages are still mapped, then reads each descriptor ring empty (`dart_admac.rs`); an ASC's CPU must read stopped (a running one
    stays reserved; the kernel does not halt it); USB is released when unpowered, or once the kernel has
    cleared xHCI Run/Stop and read HCHalted. The streams are disabled first in every case.
  - *Qualcomm SMMU (phones), kept domain.* An Apps SMMU context is never disabled and an SMR never invalidated:
    either may fall back to firmware bypass, so a bank once dropped could never be installed again. The kernel
    keeps the Apps/UFS and USB domains for the boot instead (iommu.rs `platform_for`, smmu.rs `kept`) and records
    the process that made each as its holder. Only the holder maps, unmaps or publishes into it. A later
    DMA_DOMAIN_CREATE by a process holding the master's power lease, which passes to the next holder of the
    grant (qcom_power.rs), gets the same domain (`take_over`) once the holder is dying or gone and the kernel
    reads the master quiescent (`master_quiescent`): for UFS, the transfer and task lists stopped and both
    doorbells zero; for USB, the core powered and clocked as at creation and DSTS.DEVCTRLHLT set (the next dwc3d
    run halts the core itself first and points its event buffer away). The kernel then zeroes every leaf the old
    holder mapped, cleans the tables, invalidates the bank's own TLB and lets the pages go. SCTLR, SMR, S2CR and
    GR1 are not written, so the banks beside the Apps/UFS one keep their aperture. A live holder keeps the domain
    (Busy). A master that may still move data, or a bank that faulted, keeps everything pinned.
    The release does not wait for a next holder: when the holder has no threads left (process.rs, the same place
    the PCIe view's death is seen), `holder_gone` reads a proof that needs no holder (`master_stopped`) and, if it
    holds, clears the mappings at once and leaves the domain holderless. For UFS the proof is the lists and
    doorbells read stopped; for USB the kernel stops the core itself as dwc3d's stop does (Run/Stop cleared,
    DSTS.DEVCTRLHLT within 100 ms, as dart.rs gives xHCI, events off, event buffer pointed away). Without the
    proof everything stays pinned and the next holder's `take_over` retries with its own. Host tests:
    driver/adreno630/tests/smmu.rs (the UFS and USB take-over cases). To add a master (adrenod's GPU), give it
    a quiescence proof in `master_quiescent` that reads only registers the kernel trusts, and name it in `kept`.
  - *Handed-over domain.* Where the master cannot be stopped (DCP and SMC run iBoot's firmware; AGX's firmware
    epoch), the driver puts its domain handle in its handoff. The domain never closes, nothing is released,
    and the next run maps into it. It must also hand over which device addresses are in use, because the next
    run cannot read them back: `DmaSpace::next()` and `DmaSpace::adopt(domain, granule, next)` for the space,
    `DmaBuffer::adopt(memory, domain, iova, len)` for each live buffer (user/rt/src/pci.rs).
  - *M2 PCIe DMA view.* Its single handle carries TRANSFER. Its owner's death detaches the lease instead of closing it; the first live process
    that then uses the view's handle (map or authorize) becomes the owner. If no run took the handle over, its
    last handle closing seals the view, poisons its MSI scope and blocks SID0, as before (owner.rs).
  - *PCI through pcid.* Init gives each run a duplicate of the same `pci` connection. When the old run exits,
    init can pass a driver handoff and keep the connection's ownership, or request `RELEASE_FOR_RESTART` with
    the exited process and a private reply endpoint. pcid checks exit and uses the backend's existing stop
    and readback checks before releasing each function and its backing. Init reuses the connection only after
    a complete release receipt and after draining old replies. A missing, refused or invalid receipt leaves
    release unknown. A function that fails readback keeps its owner, DMA backing and IRQ routes. Direct IRQ
    disable returns `Busy` and keeps the routes when pcid cannot verify MSI and MSI-X are off. Plain MSI
    replacement verifies disable before retiring the old route and retains the new route if enable readback
    fails after programming. Indexed MSI-X requests retain routes per entry. Before it lifts the function
    mask, pcid masks and verifies every table entry with no active route. Even if some functions were
    released, init blocks the entire service until reset when any is quarantined or release is unknown.
    Independently owned connections may still use released functions. Use matched init and pcid binaries.
  - *No IOMMU* (Unmatched, rv64; aarch64 QEMU virt): DMA is trusted physical memory. The driver's own stop must
    quiesce the device. A crash cannot be proven safe; such a device is reset by the next run before it enables
    DMA, and the dead run's pins stay out of use until reboot (they count against the 64 MiB pin limit).
- **Hardware capsules** (`@hardware/apple-*`): a capsule is a one-message channel that its first reader
  consumes. On a `service` line init reads it once and gives every start a new channel with the same bytes and
  duplicates of its handles (handles without DUPLICATE go to one start only, logged). The capsule channel
  itself must carry DUPLICATE, set where the kernel issues it, as apple-audio's and apple-aop's are.
- **Authority bound to a process.** Several kernel owners bind to the first process by identity and keep it
  until reset: the M2 PMGR page, the PCIe DMA view, the Adreno ZAP slot. Under this contract such authority belongs to
  whoever holds the grant handle, and is released when that process exits, after the same kind of proof as a
  DMA group. Where the hardware itself is one-shot (TZ authenticating a modem or ZAP once), the driver's restart
  path is a handoff of the running session, not a second authentication.
  The Qualcomm power leases do this (qcom_power.rs): a lease is held by whoever last acquired it with the grant or
  presented a handle to it (a `PowerLease` handle carries TRANSFER, and PLATFORM_POWER_ACQUIRE takes one in place of
  the grant). It is released when its last handle closes or its holder has no threads left (`process_gone`); release
  changes no vote, since no profile has an off sequence. The next process with the grant then holds a UFS, touch,
  USB or Bluetooth lease; the modem, ADSP and GPU leases pass only with their handle, which their driver puts in its
  handoff. The modem's SecureFirmware session checks its clock and reset steps against the MSS lease's current
  holder, so modemd hands over the session and the lease handle together and its next run, having presented the
  handle, carries on (phone/modemd-handoff). The ADSP's session and the PAS13 slot still check the process that
  started them, so an ADSP or ZAP handoff also needs those to follow the lease. The key sources' "armed" flags follow their grant (qcom_custody.rs).

### 4. Clients reconnect

- **A run is never mistaken for the last one.** Init numbers a service's runs from 1 (`service-start`) and never
  reuses a number within a boot. Anything a provider hands its clients with a generation or epoch (a disk, a DMA
  or shared-memory window, a session) carries one made with `Service::generation(local)`, the run number above
  the provider's own count, so a restarted provider can never repeat a number its client already holds. A client
  that sees the generation change remounts or maps again and drops what it cached; it never keeps using a window
  from the old run. A provider that hands its window over to the next run (as apple-usbd's disk window now is)
  still reports the new run's generation. This is the gap that wrote zeros to hallow's data disk in run 252: a
  restarted apple-usbd counted its disk generation from 1 again, so fsd kept writing into the dead run's window.

- **Channels init wired** (`@x=channel`) stay open across a restart, because init holds the original end. The
  peer sees no disconnect. Protocols must therefore let a new run reset its peer: the provider sends a reset
  (its `service-start` or an equivalent) first on each start, and the client drops state tied to the old run
  (in-flight requests, cached objects). #2046's tray does this ("clear" on each start). The seat's writers do too:
  each run's first record is `SeatReset`, and windowd releases what that writer's earlier runs held
  (`aarch64/test-virtio.py seat-restart`).
- **Broker connections.** A provider re-registers its names on each start through
  `directory::Client::resumed` on the admin view init kept; the broker replaces the old registration. Client
  channels that came from an offer die with the old provider: the client sees `PeerClosed` and connects again
  through its view with `dross_rt::reconnect::Provider` (user/rt/src/reconnect.rs). It retries only the broker's
  UNAVAILABLE and a full view, within a bound (15 s by default), and says whether the connection reached a new run
  (the broker's `instance` changed), so the client redoes its session setup and drops what it held. It never
  resends a request whose outcome it didn't learn, unless the request is safe to repeat against a new run.
  - fsd's disk through the broker (the phone's `block/userdata`) connects again, asks the new run for its window
    and mounts afresh (aarch64/test-virtio.py `provider-restart`, mode `broker`).
  - `location/control`: oscar-gps uses `oscar_location_control::client::Client::reconnecting` on a view the
    launcher gives it as `location-view` (test-virtio `location-restart`: a status every 100 ms across a restart
    of phone-modemd's fake backend, none failed).
  - `files` (and the other file-protocol reaches): an app's `filesystem::Directory::from_bootstrap` connects again
    through the `files-view` the launcher gives beside the connection, after fsd restarts.
  - The launcher gives an app a view for each reach whose client reconnects (settings, location, files). The broker
    serves 256 views in all (`schema::MAX_VIEWS`, 32 until 2026-11-15).
- **Audio streams** are made by the provider's run and die with it. The provider registers `audio` on the broker
  (`audiod::factory`), and the launcher has the broker make each program with the `audio` reach an `audio-view`, a
  view of that service alone; the program connects through it, and each connection is a factory of its own
  (STREAM_OPEN). The client (`audiod::playback::Playback`) drops a stream that closed (PeerClosed) or that a new run
  refuses (NotFound) and opens another on its factory, connecting through the view again when the factory's run has
  gone too (the broker answers UNAVAILABLE until the next run registers). It retries within `reconnect::Policy`'s
  bound, at most one open (1 s) per write, and returns the frames written meanwhile as dropped: the program hears a
  gap, not an error. The view is the broker's, so it outlives the launcher's runs as well. oscar-quake uses it.
  Test-virtio `audio-restart`: two `initctl restart`s of audio-fake under a streaming app, one closing its streams
  and one handing them to a run that refuses them, with a launcher restart between them.
- **Init-wired clients** need no reconnect, only the new run's first message:
  - netd: a restarted NIC driver sends its Info first, and netd takes the same MAC and MTU as the same link again
    (test-virtio `network-restart`: 16 MiB over one TCP connection across a restart of the link's provider, and
    hallow's Wi-Fi owner on #283).
  - fsd on apple-usbd, apple-ans or virtiod: a new generation, or ESTALE (test-virtio `provider-restart`).
  - touch-seat's keys: a new run's first record (sequence 1 under a new epoch) starts the keys over, releasing what
    the old run held (phone/buttonsbridge tests). phone-buttonsd is still a `native` line.
  - windowd's scanout on hallow: apple-dcpd hands its session over, so windowd sees no change (hallow, 2026-11-13).
- **Not yet:** gpud is not a `service` on the Mac Pro, the Deck or the Unmatched, so Mesa's gpud_drm and the
  Unmatched's Cedar `present` channel can't outlive it. When it can restart, the client can't replay Mesa's
  objects: it must report the device lost (VK_ERROR_DEVICE_LOST) and let the app make them again, as native-agx
  does through its factory.

### 5. Developer entry point: `ship.py --restart NAME`

`dross/desktop/tools/ship.py --restart NAME --host HOST` builds NAME for the machine's architecture, writes it
to `/tmp/services/NAME` over SSH and waits for init's `service NAME: start N, shipped` line in the kernel log.
`/tmp` is RAM, so a reboot returns to the image's build; shipping the previous build is the rollback.

### 6. Init control: `initctl` from a root shell

Every image's init serves a control channel on a thread of its own (user/init/src/control.rs). unixd exposes it as
`/dev/initctl` (uid 0, 0600; anyone else gets EACCES) and the root carries `/usr/bin/initctl`
(unix/probe/initctl.c), so a root shell over SSH can:

- `initctl list`: every `service`, `native` and `start` line's program: number, kind, process id, state
  (running, waiting, stopping, stopped, exited, halted), starts, last exit code, and whether the run is a shipped
  build.
- `initctl stop NAME|NUMBER`: a service is stopped as for a shipped build (`stop`, its handoff kept for the next
  start, `%stop-ms`, then terminated) and stays stopped until `initctl start` or `initctl restart`. Any other
  program is terminated and not started again; this is the way to end a native process, which a shell's `kill`
  can't reach. A name two programs share is refused; use the number.
- A hosted service receives SIGTERM through the Unix instance that started it. Init keeps the same forced-stop
  deadline for a service that does not exit.
- `initctl restart NAME|NUMBER` / `initctl start NAME|NUMBER`: services only. A service halted for the session's
  end is refused.
- `initctl reset [--power-off]`: restarts (or powers off) without waiting for the session's end or any drain. The
  control thread answers first, then finishes the disks (the kernel bounds this), asks powerd for 1.9 s on its own
  route, and if the machine is still running 2 s after powerd accepted (or powerd refused or did not answer), the
  kernel resets it (SYSTEM_RESET; on Apple it ends in the watchdog; with `--power-off`, the exit init's own end
  uses). Each step is in the kernel log as `initctl: ...`. It works while init's main thread is stuck in a
  session end, as on hallow when a graphics drain failed and the session end never asked for the restart.

Wiring: init gives unixd the channel whenever the image has unixd. A native operator can receive a named channel
from a boot graph with `initctl CHANNEL`. This client can perform the same operations as the Unix root shell.
powerd's route is
`@initctl-power=system/initctl` on powerd's line, beside its `smc-system` (init makes the channel; hallow's
graph has it). powerd takes one platform request per boot: a forced request runs the action it names, whatever the
session chose, and after the session end's request it is refused and the kernel resets. Without powerd the
kernel resets at once. init_conf_check holds `initctl-power` to one taker, powerd, as `system/initctl`.

The protocol (dross_rt::initctl) is one 64-byte request per open and 96-byte records back; anything else is
refused. Requests are served one at a time: a service stop can hold the next request for its `%stop-ms`.

Test: user/init/tools/test-initctl-vm.py (AArch64 QEMU under HVF) wedges a session end the way hallow's was (a
graphics owner that never answers the drain) and, from a root script, lists, stops and restarts a service, ends a
native program and resets the guest through powerd's route and the kernel while the session end is still stuck.

### 7. Honest exceptions

- **The driver carrying the link.** Restarting apple-usbd (M2: USB Ethernet), ethd (indite), usbd (Deck: USB
  Ethernet), dwc3d (phones: USB console and SSH), virtiod (aarch64 QEMU) or the Wi-Fi owner when it is the only
  link drops the SSH session that sent the restart. They still restart under this contract: ship.py writes the
  file, disconnects, and waits for SSH to come back, which needs netd to re-attach the new link (section 4) and
  the driver to restart within the link's tolerance. A machine with a second link (wired plus Wi-Fi) keeps the
  session.
  dwc3d is the phones' only way in, so it has a lifeline. A restarted run that cannot bring the link back
  writes `fail` on `usbdone`, and init restarts the phone, which also brings back the image's own build (a
  shipped build lives in /tmp). That covers a bank the kernel would not release and a build that never comes up.
  The same happens when a host had configured the previous run and none configures the new run within 30 s,
  which covers a build that runs but never enumerates. A first run that fails waits instead of exiting, so a
  phone whose console failed at boot does not restart in a loop. On the Mac, usb_console.py and usb_host.py wait
  for the device to come back (`--rejoin`), find its port and interface again, and carry on; ship.py follows the
  phone to its new interface by USB serial.
- **Session roots.** init itself, unixd (every Unix process, the root mounts and SSH) and the broker carry the
  restart path and cannot restart through it. The data disk's fsd is a `service` in the one desktop graph and hands
  its open files and mapped memory to its next run (user/fsd/README.md, "Restarting"); an fsd serving the root
  (`root` line) or hallow's system disk is still `native`.
- **Deadlines.** The Deck watchdog must be fed within 120 s, the M2 loader watchdog within 60 s: their restart
  must complete well inside that, which a five-second stop allows.
- **Firmware one-shots with no stop.** The phones' modem and Wi-Fi (TZ-authenticated, cannot be stopped), the
  Adreno ZAP, acpid's `_INI`/`_REG`, and the Deck's PSP: these restart only by handing the running session over
  (section 2), never by starting the hardware twice.

## Status on hardware

hallow, integration ab8ab407 (2026-11-14, `initctl list` and the kernel log, run 251):
- Started as `service` lines: apple-watchdog, apple-smc, powerd, apple-pmgr, apple-pinctrl, dross-speaker-model,
  apple-audio, logd, apple-pcie-link (Wi-Fi), apple-aop, apple-agxd, apple-dcpd, apple-isp, apple-ans,
  camera-check, oscar-launcher, oscar-tray, boot-update. Still `native`: apple-usbd (waits for `%service=`
  lines), apple-mtp (a `service` line since, with a handoff: two restarts on hallow #297), fsd (a `service` in the graph since phone/fsd-restart), unix-netd, oscar-session.
- Every capsule was replayable: no "cannot duplicate" line at boot.
- Proven on hardware: apple-dcpd handing its session to a shipped build three times (results/driver-restart/
  hallow-dcpd-1); logd keeping the previous boots (kernel.1.log held the last boot from record 0 to its end);
  the batched PCIe DMA checks (Wi-Fi's DMA CREATE 64 ms to 14 ms).
- Proven on hardware: a crash restart with no handoff of a DMA master, apple-audio's ADMAC: the next start took
  SIO DART stream 2 back and served (results/apple-m2/20261110-preflight/audio/sio-reclaim-8eb7016a-1).
- Not yet proven on hardware: the PCIe view's release after a crash (#2023's next test), `initctl reset` through the real SMC, pcid's release between runs (x86).

## The audit

Records name how each driver starts, the grants it holds, the state a restart must preserve, what its clients
do today, and what blocks it. "In process" means the driver runs inside another program and must first become
its own `service`.

### Apple M2 (hallow)

| Driver | Grants | State to keep | Clients today | Blocks | Owner |
|---|---|---|---|---|---|
| apple-isp (camera, m2/camera) | ISP windows, 3-DART `Isp` group, firmware memory | none: each session powers on and off | broker `camera` | none: kernel proves power-off and releases the group (68bff254); unrun on hardware | #2052 |
| apple-dcpd (display) | ASC, mailbox, 3 adopted DART groups, display registers | iBoot's running DCP, IOMFB shared memory, DCP buffers, scanout surface | windowd-gpu `scanout` (init channel) and `scanout-view` | adopted groups cannot be released; RTKit/IOMFB cannot be re-handshaken | #2034 (reference) |
| apple-agxd (GPU) | `hardware/apple-agx` capsule, PrivateDma, firmware epoch | firmware epoch "until full reset", every GPU VM | launcher, windowd via `@+agx` factory | capsule consumed; preflight refuses a non-fresh GPU | #2026 |
| apple-aop (microphones) | `@!hardware/apple-aop` (move-only) | AOP started by us, AFK rings | broker `microphone` | move-only; refuses a running AOP | #2053 |
| apple-ans + nvmed (internal SSD) | coprocessor, NVMe, SART windows, physical DMA | SART entries (16), pinned buffers | fsd block | SART entries not revoked; restart after sleep never run | #2030 |
| apple-pcie-link %mode=wifi (BCM4387) | `apple-pcie-link`, `apple-pcie-dma` capsules | firmware we load, fixed-IOVA DMA region, MSI/RID2SID | netd link 2 (never re-attaches), `wifi/control`, Bluetooth bridge | PCIe DMA view one use per boot; capsule consumed | #2023 |
| apple-bluetoothd (m2/bluetooth) | duplicable `resource/apple-bluetooth-*` grants, init-wired owner channel | DMA region lent by apple-pcie-link (MAP on each start) | broker `bluetooth/control`, re-registered with `Client::resumed` | converted on m2/bluetooth 0f7b0992: `service` line, stop = bus mastering off, next run resets the function and boots firmware again; not yet run on hallow | #2051 |
| apple-smc | mailbox, SRAM, SPMI windows | iBoot's running SMC, endpoint 0x20 | powerd, apple-mtp, Wi-Fi radio rail | re-waking a started endpoint never run; critical path for restart and power | #2025 |
| apple-usbd | USB MMIO, IRQ, USB DART group | xHCI rings | **SSH link**, `/disk`, USB input | group stays busy; carries the link | #2050 |
| apple-mtp (keyboard, trackpad) | ASC, mailbox, FIFO, DART, IRQ | coprocessor started by us, HID firmware | seat (same init channel each run) | converted: `service` line; a stop waits for no command or frame in flight, lets go of every key and button, and hands over the DART domain, RTKit state and buffers, the interfaces and the trackpad firmware's storage; the next run sends the MTP nothing. A run that finds the MTP running with no handoff (after a crash) exits: no cold restart. Two restarts handed over and resumed on hallow #297; input after a restart not yet checked by hand | Settings lane (#2019) |
| apple-audio (speakers) | `hardware/apple-audio`, duplicable `hardware/apple-audio-playback` | amplifiers, MCA/ADMAC rings | audio leases | restarts with a handoff; after a crash the kernel stops ADMAC and the next run takes the stream back (hallow, 8eb7016a) | #2024 |
| apple-pmgr | PMGR capsule | hardware power states only | pinctrl, audio, Wi-Fi | kernel binds the PMGR page to one process | #2025 |
| apple-pinctrl | pinctrl capsule (GPIO166) | one pin | Wi-Fi reset | capsule exported once | #2023 |
| apple-watchdog | watchdog MMIO | session deadline | none | 60 s deadline | #2025 |
| powerd | SMC channels, broker admin | suspend and lid state | init `reboot powersystem`, launcher menu | single-use channel ends | #2025 |

### x86: indite (Mac Pro), Steam Deck, QEMU

| Driver | Grants | State to keep | Clients today | Blocks | Owner |
|---|---|---|---|---|---|
| gpud (AMD, driver/gpud) | pcid connection, firmware blobs, `display`, `client` channels | microcode, GMC, PSP/SMU (Deck), scanout | RADV via gpud_drm (`-EIO`, no reconnect), windowd present | pcid connection dies with it; client channels single-use | x86 integrator; gpud-dev already restarts it |
| pcid | ECAM, physical, IRQ, IOMMU roots | every function's owner, domains, MSI | every PCI driver | holds all PCI ownership: a session root | not restartable (session root) |
| usbd (xHCI) | pcid | rings, topology | fsd `-5`, netd exits, windowd exits | carries indite's root disk and input, the Deck's SSH link | x86 integrator |
| ethd (indite NIC) | pcid | rings, PHY | netd exits, netlog stops | indite's only link | x86 integrator |
| unix-nic (QEMU e1000) | pcid | rings | netd exits | netd re-attach | #2034 (x86 VM reference) |
| unix-netd | OETH, netservice, broker admin | sockets, DHCP | every network user | exits when its NIC goes | x86 integrator |
| nvmed (QEMU) | pcid | queues | fsd `-5` | fsd reconnect | x86 integrator |
| audiod (HDA, QEMU) | pcid | CORB/RIRB, codec | audio clients | single endpoint | x86 integrator |
| deck-input | 2 MMIO pages | I2C-HID handshake (redone each start) | seat | grants given once (becomes a service line) | Deck owner |
| deck-power, deck-watchdog | ioports, MMIO | none / 120 s deadline | none | grants given once | Deck owner |
| acpid | ACPI tables, regions | `_INI`, `_REG`, EC handoff | init `require`, S3 | firmware one-shots: handoff only | Deck owner |
| sdhcid | pcid | card init | fsd | session faults are permanent | Deck owner |
| virtiod (aarch64 QEMU) | virtio MMIO, IRQs, physical DMA | virtqueues for every class | fsd, netd, windowd | one process carries disk, network and display | #2034 |

### Unmatched (five)

Every driver runs inside rv-desktop, which is also the kernel's init: there is no init.conf. rv-gpu (Cedar
display, PCIe host, MSI receiver), the HDA thread and the xHCI host are in process; gpud (Cedar), nvmed, rv-net
and fsd are children rv-desktop spawns once. DMA is trusted physical (no IOMMU) and a crash leaks pins until
reboot. The good parts to keep: nvmed's shutdown-then-reclaim stop, rv-net's halt-then-reclaim, `UsbHost::stop`.
Conversion means five's session starting from init with `service` lines like the other platforms, with the PCI
broker in its own process. Owner: #2034, after the reference driver; the standalone rv-* acceptance images stay
as they are.

### Phones (OnePlus 6/6T, branches oscar/phone-shell, phone/gpu-shell)

Services in normal images: phone-buttonsd, powerd (read-only battery status), btd (phone/driver-restart), dwc3d
(phone/driver-restart-2), qcom-touchd (phone/touchd-userland). The UFS, USB, BT and touch power leases and the key
sources' "armed" flags follow their grant to the next run. The Apps/UFS and USB SMMU domains pass to the next holder
as above. qcom-touchd: the kernel grants power profile 4 (clocks and rails only), I2C12's registers, the touch
interrupt (pin 125 through the kernel's TLMM cascade) and the five touch pins; each run starts the sensor from reset
and writes the seat itself, sending a cancel first (driver/qcom-geni/COLD-PROBE.md). Normal-use images carry no
probe watchdog and no guard: each operation has its own deadline, none waits for another, a failure fails alone, and
power leases work without one (phone/WATCHDOG.md, "Normal use"). Leases follow their handle and are released on last
close or when their holder has gone (section 3). The owners' own once-per-boot flags (MSS start, WLAN start, RMTFS,
PAS slot) stay: TZ starts that hardware once. ufsd (phone/ufsd) is the one owner of UFS, a service: on stop it flushes
the disk and leaves both lists stopped and both doorbells clear, and the next run takes the Apps/UFS domain. fsd
connects again through the broker and remounts; phone-modemd reads the modem partition through it and connects again
if it restarts mid-read; boot-slots asks it to mark the booted slot. Still to do: the TZ sessions following their
lease. Handoff only (TZ one-shots): qcom-mss, Wi-Fi, Adreno (adrenod).
None of this has run on a phone yet. Owner: #2020.

## Adoption list

| Work | Owner |
|---|---|
| init `service`, `dross_rt::service`, handoff, VM test | done (#2052, #2034) |
| Kernel proven release for every DART/SMMU master kind; capsules re-givable; process-bound authority released on exit | #2034 |
| pcid release of a service's functions between runs | #2034 |
| Broker client reconnect helper; netd link re-attach | #2034 |
| `ship.py --restart` for aarch64, x86_64, riscv64 | #2034 |
| Reference: apple-dcpd with a handoff (hallow), unix-nic (x86 QEMU) | #2034 |
| apple-isp | #2052 |
| apple-usbd | #2050 |
| Bluetooth | #2051 |
| apple-audio | #2024 |
| apple-agxd | #2026 |
| apple-ans, nvmed | #2030 |
| apple-aop | #2053 |
| Wi-Fi owner, pinctrl | #2023 |
| apple-smc, apple-pmgr, apple-watchdog, powerd | #2025 |
| Oscar tray | #2046 |
| apple-mtp, virtiod, Unmatched session | #2034 |
| Phone drivers | #2020 |
| x86 and Deck drivers (gpud, usbd, ethd, netd, nvmed, audiod, Deck services) | #2034 after the reference, unless the x86 integrator takes them |
