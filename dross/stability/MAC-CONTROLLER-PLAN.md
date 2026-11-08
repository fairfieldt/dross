# Indite/Enlight controller-mode adoption plan

This records the coordinated transition and rollback. Enlight and Indite's
executed windows are recorded below.

## Verified context

The implementation session reports hostname `pinkerton`, `Darwin arm64`, and
Tailscale IPv4 `100.101.45.117`. DNS for `ms.tdf.sh` resolves to that same address.
Thus `ms.tdf.sh` is the registered controller route to this actual Pinkerton
session; it does not imply that the shell is running on a different machine.
The runner checks address equality at invocation and again after ticket grant.
A changed alias or invocation from another machine causes refusal.

At preparation, both Mac registrations used agent mode, target-host SSH routes
and `/home/fairfieldt/trashcan-exp/.lock`. Both were converted in the separate
idle windows recorded below. Agent registrations
remain rejected before the prepared runner requests tickets. The full lifecycle needs a controller-mode queue:
its lease survives target reboot and a yield request, and one outer `gpuq run`
on Pinkerton covers all target SSH operations including restoration.

## Scope and prerequisites

Convert the existing queue names, one machine at a time, after root has confirmed
that its physical run is restored/released, its active build is complete, and
there are no running, queued or held tickets. Do not create a parallel boot queue:
it would allow GPU work to overlap a reboot. Existing GPU and lock-only callers
must first agree to use the same controller queue and route. If any caller is
unaccounted for, leave the current registration unchanged.

Source-verified CLI behavior: `hardware add` rejects an existing name; there is
no update command. `hardware remove` rejects running/queued/held tickets. Remove
and re-add preserves the machine's SQLite history; do not delete its database.
Controller registrations cannot specify a managed service or target lock.

Before the change, save `gpuq hardware list`, `gpuq --on NAME --json status` and
its history in a fresh results directory. Capture the installed
`gpuq-agent.service` unit and enabled/active state during the coordinated window.
Local deployment sources identify that unit and its existing target lock; the
live unit must agree before issuing the following commands.

## Exact change, only after those gates

For Indite, using the actual Pinkerton controller session:

```sh
# After the active owner has returned/released and the queue is empty:
ssh indite.tdf.sh 'sudo -n systemctl disable --now gpuq-agent.service'
gpuq hardware remove indite
gpuq hardware add indite --mode controller --ssh ms.tdf.sh \
  --description 'Indite Mac Pro 6,1; whole-machine reboot and D700 lease; Pinkerton SSH controller'
gpuq --on indite --json status
```

Repeat separately for Enlight with `enlight` and `enlight.tdf.sh` once its own
window is clear. Do not execute the service change against an unverified unit. No
other service, in particular no Voyage model service, is involved. Do not restart
the hub or replace its live configuration; the CLI persists registry changes.
Record every command and receipt. Do not alter unrelated machine registrations.
This CLI has no atomic update: root must coordinate an idle maintenance interval
with every caller. If remove refuses because a new ticket arrived, preserve that
ticket, restore the captured agent enabled/active state, and abandon the change.
If add fails after successful removal, inspect whether it was accepted before
retrying; if it was not, restore the captured agent registration and service
state immediately. Do not leave a machine unregistered or cancel another
caller's ticket to complete the transition.

The new status must report `machine.controller: true`, `machine.ssh: ms.tdf.sh`,
no managed service/lock, and an empty queue. Run the read-only
`controller_identity.inspect('indite')` / `inspect('enlight')` check from the
prepared source. It must match the local tailnet address to the registered route.
Then root may schedule a finite pilot with the prepared command and a new result
directory. Keep physical adoption blocked until the pilot proves exact EFI,
GRUB/custom.cfg, trace and file restoration under the reviewed image.

## Caller routes after conversion

The prepared boot command stays:

```sh
python3 dross/stability/run_prepared.py --manifest /retained/indite-run.json --out /retained/results/indite-run-1
```

Ordinary Linux GPU users must hold the same machine's controller ticket from
Pinkerton for their entire remote command. Their existing target legacy lock
stays inside that remote workload command until all such callers migrate:

```sh
gpuq --on indite run TICKET -- ssh indite.tdf.sh \
  'flock -- /home/fairfieldt/trashcan-exp/.lock COMMAND'
```

They must explicitly release only after the workload and owned processes stop.
There is no automatic GPU-idle reclaim/probe in controller mode. Boot/recovery
must never overlap a direct legacy caller. A yield request permits the current
controller command to finish recovery; cleanup does not start a fresh
`gpuq run` on the rebooted target. Unsafe results retain the ticket and guardian
until verified recovery or explicit recorded handoff.

## Rollback, only with verified safe hardware and an empty queue

If the new route or pilot cannot be qualified, keep custody while restoring the
hardware first. Do not remove an unsafe ticket to force rollback. Once safe and
released, restore the exact captured agent registration (description, route,
service and lock fields), using the following source-verified baseline only if
it still matches the saved live record:

```sh
gpuq hardware remove indite
gpuq hardware add indite --mode agent --ssh indite \
  --description '2x FirePro D700' --lock /home/fairfieldt/trashcan-exp/.lock
# Only if the captured state was enabled and active:
ssh indite.tdf.sh 'sudo -n systemctl enable --now gpuq-agent.service'
gpuq --on indite --json status
```

Use the corresponding captured Enlight values for that machine. Restore its
prior enabled/active service state, not an assumed one. Verify agent reporting,
registration fields and history. Update `gpuq/deploy/hub.json` and its related deployment documentation in their
own reviewed change before any later deployment can overwrite the accepted registry.

## Enlight current-kernel pilot preparation

Read-only preparation on 2026-11-08 found a unique generated entry for the running
`7.3.0-rc7-p2p-s2`, with its existing root UUID and matching installed initrd.
The audited normal fallback still resolves to older `7.3.0-rc7-p2p`; do not boot
that older kernel merely to align an old profile. The explicit
`enlight-boot-current` profile reuses Indite's one-shot current-kernel return and
keeps all exact restoration checks. The old `enlight-boot` profile still refuses
this mismatch. No GRUB configuration or custom-file edit is needed.

Concrete selected-entry proof, raw baseline snapshots, unchanged R5 headless EFI
hash/source mix and prepared manifest are retained under
`results/continuing-work-20261107/enlight-runner-pilot-preparation-20261108/` in
`CURRENT-KERNEL-REVIEW.md`, `pilot-current-record.json`,
`current-s2-runner-profile-v2.json`, and `prepared-current.json`.
This proves read-only preparation, not physical qualification of the new adapter.
The previous `REVIEW.md` records the initial rejection; its proposed baseline
alignment is superseded by the current-kernel plan. Preparation itself left the
registration unchanged; the subsequent coordinated execution is recorded below. Five MiB per card of idle driver
memory is not a run gate and does not justify unloading the driver.

## Executed Enlight window, 2026-11-08

Fresh read-only inspection matched the reviewed s2 host/config/custom/environment
baseline, enabled/active agent unit, empty queue, no legacy holder and no compute
or DRM caller. Only Enlight was converted using the commands above. Local route
identity matched100.101.45.117. Its agent is now disabled/inactive; the queue
remains controller mode on `ms.tdf.sh`, empty and released after validation.
Other machine registrations were verified unchanged in that window. No other service changed.

The unchanged R5 headless artifact passed two one-command runs, tickets235/236,
on source402b05f7. Native SSH/source, a new s2 Linux boot, exact raw GRUB state,
EFI settings, USB inventory and trace restoration passed both times. Invocation
times were390.019/383.737s; baseline/staging before reboot147.537/148.032s.
No power recovery was used. This is headless runner qualification, not full-app,
current-release, graphics or watchdog acceptance. Indite/Deck/Five adapter
physical qualification remained separate at that point.

Initial ticket234 hit the60s USB volume-sync bound before BootNext. The guardian
retained custody through verified exact preboot restoration and explicit handoff;
only then was the failed ticket released. The source fix matches R5's explicit
image flush/fsync before the bounded volume sync. No deadline or restore check
was relaxed. Evidence, timings, transition receipts and rollback captures:
`results/continuing-work-20261107/enlight-shared-run-physical-20261108/REPORT.md`.
Retain the captured agent-mode rollback above if coordinated rollback is needed;
do not run it with an active or unsafe ticket. Update deployment configuration
in its own reviewed change before any future deployment can overwrite this
accepted live registration.

## Executed Indite window, 2026-11-08

After the final f869 guest build completed, the empty queue, idle legacy lock,
no GPU callers and enabled/active agent unit were recorded. Indite was converted
to controller mode on `ms.tdf.sh`; its agent is disabled/inactive. The existing
network custom.cfg is 856 bytes and skips its network include when the generated
header sets `boot_once`. The current-kernel profile now recognizes that exact
three-file hash cohort; Enlight and normal-default checks remain unchanged.

Initial ticket433 stopped at baseline before staging, selection or reboot
because the earlier validator accepted only Enlight's custom file. Root verified
the same Linux boot and unchanged EFI/GRUB, recorded a custody handoff and released
it. The corrected controller passed88 tests. Ticket434 then passed native
SSH/source, return to the same s2 kernel in a new Linux boot, and exact EFI,
GRUB/custom/environment and file restoration. Automatic preboot preparation took
17.967s; baseline through restored return took359.437s. No power recovery was used.

Separate app acceptance on that finite f869 image exercised all11 catalog apps,
files, Six Git/Cargo/program execution, Doom/classic gameplay and two60s wgpu
sessions with clean client/server closes. Trusted injected input and native
scanout snapshots do not establish physical HID or human cursor acceptance, nor
quiet frame rate. The runtime requested reboot; this is not full graceful GPU
teardown proof. Ticket435 independently verified saved bytes after Linux return
and unmounted the data volume. Evidence:
`results/continuing-work-20261107/release-indite-f869/`.
