# GPU fault recovery in apple-agxd

A fault in one client's GPU work ends that client's realm; the firmware runs on and every other realm keeps its
GPU. Follows Aurora gpu.rs (handle_fault, handle_timeout, handle_channel_error, recover).

## What happens

- **Channel error** (event 8: memory, DM kill, aborted): the event names a pipe, an event slot and a stamp value.
  The slot is marked faulted. The job whose queue owns the slot sends DeviceControl RecoverChannel (tag 0xf) for
  that pipe's queue info and value, and waits for the firmware to consume it.
- **Fault or timeout** (events 0 and 1): the firmware halts. Every live entry of Globals' pending stamps is read,
  marked faulted and cleared, with the firmware's fault record logged; once FwStatus `halted` is set, the owner
  clears it and sets `resume`. If the firmware does not report halted within 100 ms, the owner fails as before.
- The faulted job gives back its exposed ring entries, ends its uses, unmaps its metadata and finishes without a
  completion stamp, its completion marked faulted. Hardware hands its realm to the service, which loses it as a
  lost connection: the realm is quarantined and retired once quiescent (its queue invalidated with DestroyContext).
  The client sees its connection close: a Vulkan program gets VK_ERROR_DEVICE_LOST; windowd reconnects through its
  factory and keeps the desktop on the GPU.
- While a fault or halt is open, the owner neither hands over nor starts an unmap of its own.

Offsets: Globals pending stamps 0x111a8 (0x100 × {info, value}), fault info 0x11a2c, compiled from m1n1 cf37927d
(results/apple-m2/m2-gpu/recovery-offsets/globals-offsets.txt); FwStatus halted 0x20, resume 0x30. RecoverChannel's
layout is asserted on Aurora's compiled DeviceControlMsg (execution/check.py).

## Not covered

- A job that runs past its deadline with no firmware event still fails the owner.
- An Unknown event, or an error in the owner's own bookkeeping, still fails the owner.
- Jobs of other realms whose stamps were pending when the firmware halted are ended too (as Aurora does), so their
  realms go as well; a fault while windowd is drawing may cost windowd one reconnect.

## Test on hallow

Build agxd with `--features inject-fault` (never in an image): one 960x600 render job (Quake's window) after 300
of them fetches its vertex control stream from an unmapped address. Ship it with `ship.py --restart apple-agxd`
onto a running desktop with the browser open, open Quake, and check: `agx inject` then the fault events, `firmware
resumed` or the channel recovery, `job … ended by a fault`, `realm=N lost to a GPU fault` and its retirement, with
agxd, windowd and the browser running on; then Quake opens and draws again on the same agxd.
