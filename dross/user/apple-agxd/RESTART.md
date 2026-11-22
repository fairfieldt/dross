# Restarting apple-agxd on a running system

How agxd meets dross/DRIVER-RESTART.md. The AGX firmware runs from the moment agxd boots its ASC until a
full reset: there is no second boot of it (firmware.rs, "retaining epoch until full watchdog reset"). So a new
agxd can only take over the epoch the old one started. A restart is a clean stop with a handoff.

## What the epoch is

Built once by `firmware::probe`, kept by the running owner:

- the UAT (uat.rs): context 0's owned table pages, five VA arenas (`next`, `end`), the firmware buffers, the
  12 I/O addresses and the publication flags;
- the firmware object graph (bootstrap.rs `Graph`): initdata, runtime, status, globals, calibration and stats
  buffers, 18 channels, the ring pointers (`tx_wptr`, `event_rptr`, `fwctl_wptr`) and the submission vote;
- RTKit (apple-rtkit `Rtkit`): the AP and IOP versions, announced endpoints, the firmware's buffers (syslog,
  crash log, ioreport) and the message queue;
- the hardware owner's queue state (hardware.rs): firmware queues, stamp counters, notifier thresholds.

Every firmware buffer is a `dma_private_buffer_create` allocation. The kernel pins each one in its
private-DMA list until agxd reclaims it (kernel/src/physical_dma.rs), whether or not a handle is open, so the
firmware never reads freed memory, even after a crash.

## CPU addresses and handles

Block CPU addresses are copied everywhere: Buffers, the graph, RTKit's `DmaBuffer`s, queue infos. So agxd maps
every firmware block (`NativeMemory::allocate`) into a fixed window of its own address space, at the next free
address there, instead of wherever `vm_map` puts it. The next run maps each handed-over block at the same
address; `vm_map` with an address maps exactly there and never replaces a range. Every recorded CPU address
stays valid, and nothing in the handoff needs rewriting. If any address is taken, the adoption fails.

A Block's memory handle is used only to reclaim it and for RTKit's `DmaBuffer`. Handles get new numbers in
the next run, so NativeMemory keeps them by physical address and the copies are looked up there.

## Stop

On `service/stop`:

1. Stop admitting. New CONNECTs and submissions fail with EAGAIN.
2. Disconnect every client. Each realm goes through the existing quarantine path: its jobs finish (each GPU
   job is bounded well under 2 s), then `owner_release_after_quiescence` retires its VMs and contexts through
   FWCtl. When this is done, the firmware holds no client objects.
3. Wait for the firmware to be idle: no job in flight, FWCtl consumed up to `fwctl_wptr`.
4. Close the mailbox interrupt binding. The kernel masks the source.
4a. Check the client ledger (uat/client.rs `Clients`) is settled: every VM retired, no retirement in progress,
   no bindings or owner uses, every backing released, the timestamp and kernel unmaps not pending or
   quarantined, identity certain. Only a settled ledger is handed over, and then only what the next run
   must not repeat: the id counter (VM generations, receipts) and the timestamp arena's cursor. Retired rows,
   released backings and free VA ranges stay behind; their ranges are not reused, and their table pages and
   orphans stay pinned (the table pages are among the blocks).
5. Write the handoff: the epoch above as bytes, and its handles (memory objects of the tables and buffers).
   `Service::stopped` carries up to 16384 handles (m2/driver-restart 29bf79db); the next run checks the
   count with its Reader, since handles that did not arrive are left out.
6. `stopped`, then exit, all within init's five seconds.

If step 2 or 3 does not finish in time, agxd does not hand over a half-retired epoch. It keeps its custody and
lets init end it, which is the crash case.

## Start

With `service/handoff`, `firmware::probe` adopts instead of booting:

- preflight expects the ASC running, which today is the refusal (`asc_may_be_running`);
- the epoch is rebuilt from the handoff, checked against the identity and firmware version it names;
- RTKit resumes at the recorded versions, with no management handshake;
- one FWCtl round trip (UpdateIdleTS) proves the firmware answers before any client is admitted.

## Crash

A crash leaves no handoff. The firmware's pages stay pinned, but no process knows the epoch, so the next run
refuses the GPU until a full reset, as agxd does now. Desktop programs then have no GPU.

## Clients

The factory channel (`@agx=factory`) is init's, so it stays open. Connections made through it close at the
stop. Clients see PeerClosed:

- oscar-windowd-gpu rebuilds its renderer and repaints. Its driver holds the session's factory (`gpu-factory`), and
  native-agx gives the lost anchor a fresh connection at its first touch (Files::revive); the old renderer is
  abandoned, not destroyed through its dead device. Without a GPU in 10 s it composes on the CPU;
- Vulkan programs (dross-native-vulkan) get VK_ERROR_DEVICE_LOST and exit. They are opened again by hand.

## Dependencies

- Init gives the `hardware/apple-agx` capsule to each run (bf415a1b). Every grant in it carries DUPLICATE
  (kernel/src/platform/aarch64/gpu.rs), so no `capsule ... cannot be given again` line is expected.
- Handoffs larger than one message (m2/driver-restart 29bf79db).
- agxd as a `service` line in aarch64/apple/desktop.py.

## Tests

- CPU: the epoch written to a handoff and read back gives the same state (FakeIo, as uat/client_tests.rs).
- Hallow: `ship.py --restart apple-agxd` on a running session, then oscar-vkcheck and the compositor run
  again without a reboot.

## Status

Built and on the integration branch: the fixed CPU window, the handoff of blocks, UAT, graph, RTKit and the
owner's state, the stop (owner_service.rs), the adopting start (preflight_adopted, firmware::adopt), agxd as a
`service` line, and the compositor's reconnect through `gpu-factory` (native-agx hold_factory, oscar-session,
oscar-windowd-gpu). Host checks: check-uat-allocation.py (14 tests), execution/check.py, apple-rtkit's tests.

On hallow, two restarts so far handed nothing over, and the desktop ended both times; the compositor saw the
GPU lost and tried for 10 s, as designed:

- results/apple-m2/m2-gpu/agxd-restart/hallow-20261113-1916: the handoff was tried once, in the pass that
  retired the last realm, and answered Busy. A stop now waits for the epoch to be ready (not_ready_to_hand_over)
  and logs what it waits for.
- results/apple-m2/m2-gpu/agxd-restart/slot-20261113-1949: five realms with 1143 buffers; at one retirement
  attempt per 10 ms two renderers were not retired within the 4 s deadline. A stop now tries on every pass.

- results/apple-m2/m2-gpu/agxd-restart/slot7-20261114-0317 (6834bded2): every realm retired in 100 ms, but the
  handoff waited on a finished retirement row (Complete) until the deadline; the settled check now counts only
  unfinished ones. The compositor kept the desktop by composing on the CPU, 10 s after the loss.

- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-0502 (c44a89dbc): the first handoff, 5 realms retired and
  12096 bytes with 166 handles handed over in 170 ms; the next run refused it at FirmwareReady because the adopting
  preflight required empty TLB-flush slots, which only a fresh boot leaves. It now accepts slots holding a finished
  cache-flush or unmap request.

- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-0531 (22d31d371): the stop failed every realm. While another
  realm's queue teardown held the kernel's unmap slot, windowd's job could not read its own queue (owner reads
  checked the whole realm); only bindings a pending unmap cuts are refused now (772116d5c).
- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1218 (e4530a68a): 4 realms retired in 50 ms (queue teardowns
  12 and 19 ms, none waiting), 9832 bytes with 125 handles handed over. The next run refused them at table
  admission: context 0 links a table page the first run allocated, outside the bootloader's grant. An adopting
  preflight now records such links without following them, and the adopted UAT refuses any that is not a
  handed-over table page; its publication layout takes the live context 0 and owner roots.

- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1243 (93e95f472): 3 realms retired, 8240 bytes with 96
  handles handed over; the adopting preflight and the UAT adoption passed. The graph's adoption then found none
  of its buffers: they are recorded by canonical GPU address and were looked up by raw address. Both match now.

- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1301 (65028db45): 3 realms retired, 8240 bytes with 96
  handles handed over. The next run adopted the UAT, the graph and RTKit, and the firmware answered its
  UpdateIdleTS (consumed at 4). The owner's counters, read last, failed: their Writer's own header had been
  appended after the epoch's fields and was read as the first counter. Only the fields after that header are
  appended now; the stopping run needs this, so it has to be in the image.

- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1319 (592f73b3b): both restarts handed over and resumed (8224
  bytes / 96 handles; then 10432 / 136 with Quake and the browser open). windowd stayed on the CPU: its renderer's
  device enumeration checked the lost anchor before any open, so the reconnect in Files::open never ran.
- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1402 (b827d11f7) and -1449 (6352a7600): force-closing the
  browser while another realm's queue teardown held the kernel's unmap failed every realm; a publish now waits while
  an unmap it would need is pending (005b4f0bd), and in -1449 Quake drew on (316 frames in 10 s, none dropped).
- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1513 (a0da2deaa): windowd reconnected 1 ms after the loss,
  then blocked for good destroying its old renderer through the dead device; it abandons it now (7bd25c5da).
- results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1534 (f26a0071c): everything passes. Two restarts on the
  running desktop (r2: 13784 bytes, 197 handles, with windowd, Quake and the browser on the GPU); windowd was
  drawing on the GPU again 131 ms after the first loss and 320 ms after the second, in the same process; force-
  closing the browser lost only its realm (retired in 222 ms) while Quake and windowd drew on.

A restart takes over the running firmware with every client retired and handed over, and the desktop keeps its GPU.
