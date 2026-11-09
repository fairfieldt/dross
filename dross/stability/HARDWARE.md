# Oscar hardware acceptance

Use a finite image from a successful validation snapshot. Reserve the whole Mac
through gpuq before changing boot state, even for CPU-only kernel tests: reboot
would otherwise interrupt another agent's GPU work. Build and analyze locally;
release the lease between hardware runs.

## Controller reservations: Five and Deck

Five (the HiFive Unmatched) and the Deck are registered as `five` and `deck` in
gpuq, with `ms.tdf.sh` as their controller host. Reserve the whole device before
UART/JTAG access, video capture, boot selection, disk access or power changes.
Read `gpuq rules`, request and wait, then execute on the controller:

```sh
gpuq --on five run ID -- unmatched-board run --name '#TASK' --class normal --seconds 180 -- COMMAND
gpuq --on deck run ID -- lockf -t 3600 /tmp/deck.lock COMMAND
```

Keep the old locks inside the lease until every caller has migrated. If a runner
already takes that lock, wrap the runner only once. Controller leases require
explicit release after device state and owned resources are safe; a lost client
heartbeat does not release the device. Build before reserving it.

Five must stay powered: JTAG warm reset works, but the A00 needs its physical
power button after an AC cut. The Uno/relay power-button controller is not wired.
Do not cut its smart plug for unattended recovery. Preserve the original NVMe
power-test evidence before any writable mount or root installation; see
`results/continuing-work-20261107/STORAGE-PROGRESS.md`.

On the Deck, use only the removable USB identified in [its recovery notes](../deck/README.md#hardware-and-recovery).

While a Dross boot entry with a full device path exists (the SD desktop's `Dross SD`), the
Deck firmware boots it instead of SteamOS on a plain reboot, whatever BootOrder says
(`results/deck-bootorder-20261109/`). That entry exists only during a `deck_boot_target.py`
Dross session; a prepared run refuses to start while one exists, and remove it with
`deck_boot_target.py CONFIG steamos OUT`. If a run still lands in an armed Dross that is not
its own, the runner reboots it once, which returns through its armed BootNext to SteamOS.
Do not use its NVMe or unplug its hub while dross runs. Start with a finite image
and verify a changed SteamOS boot ID, consumed BootNext, unchanged BootOrder and
restored USB image before promoting a longer test. The 2026-11-07 CPU pilot
returned to SteamOS 78.058 seconds after requesting reboot and restored the
original USB EFI. This proves that bounded CPU iteration, not GPU or app recovery:
`results/continuing-work-20261107/deck-pilot/`.

## Machines and recovery

| Machine | Smart switch shortcuts on pinkerton | Notes |
| --- | --- | --- |
| indite.tdf.sh | `Quadra Power Off`, `Quadra Power On` | These control indite's Home plug named espresso; they do not control incite. Wired Oscar address is 192.168.0.66. |
| enlight.tdf.sh | `computer1poweroff`, `computer1poweron` | Wired Oscar address is 192.168.0.252. The user corrected the original typo and confirmed both shortcuts use computer1*. |

Sources: task 1750's indite power-cycle history and local
`~/.claude/projects/-Users-fairfieldt-dev-trashcan/memory/indite-smart-plug.md`;
[task 1761, user message 1771](https://webb3.tdf.sh/#/s/codex%3A01a1a26a-b9e7-7673-b4c6-e35343f1f658?item=01a1a32f-0ed7-7a22-8f81-215c0c5425ae)
and [the user's explicit correction, task 1761 item 1792](https://webb3.tdf.sh/#/s/codex%3A01a1a26a-b9e7-7673-b4c6-e35343f1f658?item=01a1a330-d637-7ab3-a59c-4408c7016e9c).
`shortcuts list` was checked on 2026-11-03.
Always check current leases and the machine's actual state; history is not a
reservation. Do not change an active desktop or another agent's selected image.

Explicit STOP/recovery pilots passed on both Macs:
`results/stability/indite-stop-pilot-20261103/` and
`results/stability/enlight-recovery-pilot-20261103/`. Both preserve an interrupted
workload result, verify the switch sequence and Linux/boot restoration, remove
owned EFI state and release the lease. Indite's initial overnight run was later
stopped at the user's request for a hands-on GUI demo; the replacement eight-hour
run is on enlight in `results/stability/enlight-overnight-v3-20261103/`.

For a hung owned indite test, bound each shortcut invocation with `timeout 30`
and retry once if needed. After power off, wait four seconds before power on.
Keep one-shot boot selection so recovery boots Linux. Prefer a normal reboot
when the tested OS responds. A power cycle is a fallback, not the test's normal
completion path.

## Boot procedure

Prepare the finite image with the staging helper, using a free receiver port and
the receiver's actual tailnet address and LAN MAC:

```sh
python3 dross/stability/stage-hardware.py \
  --baseline results/stability/BASELINE \
  --machine indite \
  --receiver-ip 100.121.199.1 --receiver-mac 24:6e:96:37:bf:40 \
  --port 6678 --duration-ms 30000 --out results/stability/indite-next-acceptance
```

The helper requires a passing `qemu` or `full` cohort, including normal, audit and
soak boots at SMP 1 and 4. Its `native-soak-smp4` step's physical, stack-table
and heap counters all return to baseline. It rejects the older retained-table
cohort even though that cohort passed its former gate. It checks every artifact hash, verifies
and extracts its source archive, then rebuilds only the bundled loader. Its finite
init runs the native recovery checks, POSIX/dynamic-linking fixtures and bounded
churn workload before reboot. It records
all selected inputs and the final EFI hash. The retained ESP must contain `unixd`;
the image includes that tested server and requires the POSIX check count recorded
in the baseline. It does not reserve, install or reboot
a machine. The requested output directory must be new. Both indite and enlight
images were packaged through this helper for the recovery acceptance cohort.

The baseline also requires `native-soak-log-reader-smp4`: a 30-second strict
churn run with an active served `/dev/kmsg` reader and timed futex waits. Its
reader follows ethd's batching loop without requiring a NIC. Readiness and
periodic progress records verify that it remains active through the run.

To compile an isolated snapshot locally and run its native boots on Voyage with
KVM, use `python3 dross/stability/run.py --suite qemu --qemu-host voyage.tdf.sh
--out results/stability/BASELINE`. The runner transfers only its private ESP,
boot script and watchdog into a new `/tmp/oscar-*-native` directory. It runs QEMU
with low CPU and I/O priority and copies serial and timeout evidence back before
archiving each tested ESP. It does not alter another checkout or boot tree.

1. Read `gpuq rules`, inspect `gpuq --on MACHINE status`, request a lease and wait
   for it. Use `ssh MACHINE.tdf.sh 'gpuq run ID -- CMD'` for host mutations.
2. Record firmware entries, BootOrder, BootNext, GRUB environment, kernel/uptime,
   interface addresses, PCI identities and ESP mount. Reject an existing BootNext
   or nonempty GRUB next_entry; those may belong to somebody else.
3. Package with `dross/stage-image.py --esp` pointing to the runner's retained
   tested ESP. Its exact kernel/selftest/pcid/usbd/service inputs remain unchanged.
   Select a finite init.conf, matching rootfs and explicit Linux fixtures. No USB
   filesystem is mounted for CPU/native recovery acceptance.
4. Start a private netlog receiver on a free UDP port, explicitly bound to the
   receiver machine's tailnet address. Do not use the current wildcard-bound
   netlog-listen.py helper. Record its PID, and verify a raw Ethernet probe from
   the target reaches it before reboot. A larger receive buffer helps boot bursts;
   missing success evidence never counts as a pass.
5. Transfer the EFI over encrypted SSH to a private temporary file. Assert its
   SHA-256. Create a new ESP directory and a `--create-only` EFI entry, checking
   that BootOrder remains unchanged. Select it with BootNext. On indite, arrange a
   one-shot GRUB selection of its recorded normal Linux entry for the subsequent
   return; this bypasses the shared netboot default without changing that server.
6. Reboot once. Collect the native recovery markers, page-table audit marker,
   complete POSIX and other fixture results, and final successful exit. Wait for
   the machine to return to Linux with a bounded host deadline. A failed assertion,
   missing required result, unexpected reboot, or hang fails the run.
7. Verify Linux return, unchanged BootOrder and consumed BootNext/GRUB selection.
   Remove only this run's EFI entry, EFI file/directory and transfer file. `/tmp`
   may already have been cleared by reboot; cleanup must allow an absent transfer
   file. Verify all are absent, stop only the owned receiver, then release gpuq.

Retain source snapshot reference, image/module hashes, init.conf, build/install
and cleanup commands, preflight and restored host state, logs, and acceptance.json
under `results/stability/`. Preserve failed runs separately from retries.
Hardware results must distinguish controller checks, actual audio/video output,
network transfers, disk persistence, and GPU execution. CPU/native acceptance has
no sustained GPU-clock result.

## Timed single-boot soak

Package from the latest passing native cohort, adding `--duration-ms 28800000`
for eight hours. `hardware.py` supports indite and enlight with their confirmed
smart-switch pairs. Reserve about 500 minutes through gpuq
after building the image, then wait for the lease. Run a short timed pilot and
a cancellation/recovery pilot before the first unattended promotion.

```sh
nohup caffeinate -is python3 -u dross/stability/hardware.py \
  --out results/stability/enlight-overnight-RUN --ticket TICKET \
  > results/stability/enlight-overnight-RUN/controller.log 2>&1 < /dev/null &
```

The controller on pinkerton prevents idle sleep and runs independently of the
chat turn. `status.json` reports phase, last epoch, expected finish time and any
failure; `memory.jsonl` and `netlog.txt` retain every measurement immediately.
`memory.json` provides periodic and final snapshots. Reaching `soaking`
is startup evidence, not an overnight pass. `acceptance.json` is written only
when the controller finishes. Success also requires all boot checks, a matching
timed completion marker, return to Linux, unchanged boot state and owned-file
cleanup. No automatic retry changes a failure into a pass.

To cancel, create an empty `STOP` file inside that run's evidence directory.
Cancellation preserves diagnostics and power-cycles the owned RAM-only test back
to Linux, then restores boot state and releases the lease. A gpuq yield request
takes the same recovery path before yielding. Recovery failure is recorded and
requires attention; it never records a pass. The controller checks the lease
every 30 seconds and saves its notices. Do not cancel its lease first while it
still needs to restore the machine.

The first timed lane uses the same kernel boot throughout. It stresses native
processes, threads, IPC/handles and exact account/physical/heap reclamation.
Netlog continuously uses the real NIC. USB is enumerated at boot; sustained USB,
TCP connections, disk writes, audio and GPU work require separate device lanes.

## First hardware finding

`results/stability/indite-hardware-20261103/` retains the first baseline boot.
Native recovery and all four injected page-table failures passed. POSIX failed
its immediate socket rollback assertion with 512 extra charged bytes. The socket
collector upgrades weak endpoint references while tracing and drops its temporary
owners after unlocking; each endpoint holds a 512-byte charge. Another CPU can
therefore finish a failed syscall before the collector releases that reference.

The revised POSIX regression runs 128 rounds and requires return to the exact
account baseline within two seconds, logging any initially delayed charge. It
allows no residual-byte tolerance. Hardware retry must demonstrate that this
accounts for the observation; the failed original run remains a failure.
