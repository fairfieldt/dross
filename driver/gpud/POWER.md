# Private retained GPU phases

The native bootstrap `supervisor` capability retains its existing four-byte
little-endian command and eight-byte signed status protocol. The first reply
is readiness status zero. Requests carry no additional capabilities.

| Command | Action |
| --- | --- |
| 1 | Shut down an idle device with no display owner or live client VMs |
| 2 | Existing retained engine cycle: suspend, wait 100 ms, resume |
| 3 | Suspend retained engines and hold the request/cleanup gate |
| 4 | Resume retained engines and release the held gate |

Zero means success; failure is a negative errno. Commands 2–4 require the
supported Van Gogh device. Commands 2 and 3 require an acknowledged display
release. Live application VMs/BOs are allowed: the driver drains tracked fences
with a finite wait and retains every allocation, mapping and VM root.

The private supervisor thread owns the write guard across commands 3 and 4.
Public render requests and client retirement cannot pass it while suspended.
Command 4 keeps its exclusion until hardware resume and status delivery both
succeed. An abandoned token, channel EOF/error, malformed request while paused,
failed suspend/resume, or failed resume-status delivery quarantines the guard
and backing until reset. It never unlocks uncertain hardware for client
cleanup. Preflight rejection before a hardware transition leaves the running
device available.

A repeated suspend, a cycle or a shutdown while held returns Busy. Resume
without a held token returns Invalid Argument. A quarantined transition
returns I/O Error. `SIGUSR2` uses the same cycle path and returns Busy while
the private supervisor holds the gate.

`gpu-pmcheck` is a small native fixture supplied only with the private endpoint.
It reads initial readiness zero, sends command 3 and requires zero, waits
100 ms, then sends command 4 and requires zero. Schedule it during the external
retained Vulkan fixture's idle interval; that observer must verify exact
pixels afterward. The fixture does not open the public render socket, release
a display owner, enter platform sleep, or establish application idleness.

The combined artifact uses the restored C/shim baseline from `3a523bb`. It
does not include the failed GFXOFF initialization/disallow candidate from boot
66. The baseline's observed 200 MHz GFX clock after a hot engine cycle remains
unresolved. This protocol change does not establish platform S3 or DCN/DMUB/eDP
recovery.

The host tests compile the actual `power_gate.rs` module independently of
device code. They verify that cleanup blocks until explicit release, abandoned
or unwound phases keep the gate quarantined, competing readers have a bounded
acquisition wait, and a held phase rejects another transition without waiting
on itself.

`results/deck-20261104/boot74/native-latest-log.txt` and `gpu-cycle-result.txt`
record private commands 3/4 completing while the same live Vulkan device
retained its BOs and VM, with exact pixels before and afterward. Boot79 repeats
that proof around GPU + both USB pauses and checked ACPI Prepare/Arm/Abort.
Neither run enters platform S3.

## Clocks after a transition

The roughly 27% loss after commands 3 and 4 comes from cycling the engines without
power loss. It is not a gpud ordering defect, and no further driver change is planned.
Stock SteamOS 3.9.5 shows the same state after `pm_test=devices`: 6,165–6,359 frames
against 8,434–8,477 cold, 1,600 MHz reported, 1,034–1,057 MHz measured from shader cycles,
700 mV, with no recovery in 10 minutes. One such cycle fell to 200 MHz until a real S3.

Real S3 returns to cold performance. In `results/deck-20261105-power/main-b/` the same
gpud gave 9,132 exact frames in 15 s cold, then 9,182, 9,237 and 9,125 at about 1.4, 6 and
11 minutes after wake. In the same conditions, an earlier build reported about 1,580 MHz,
895 mV and 14 W under load after wake (1,588 MHz, 900 mV, 14 W cold) and 200 MHz at idle.
A live Vulkan client kept exact pixels across the sleep. Judge performance after real S3.
