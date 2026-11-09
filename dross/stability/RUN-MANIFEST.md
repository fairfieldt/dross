# Prepared finite runs

This records the requested target, declared source commit, finite profile and
artifact hashes. It does not establish that the artifacts were built from the
claimed commit or that the profile really causes a bounded guest return. Retain
the build evidence alongside it. Preparing or verifying a manifest never accesses
hardware.

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_40_CHARACTER_COMMIT --profile finite-smoke --seconds 120 \
  --artifact /path/to/retained/DROSS.EFI --out /path/to/retained/manifest.json
python3 dross/stability/run_manifest.py verify /path/to/retained/manifest.json
```

A manifest is create-only. Reverification fails if a retained input changes.
Inputs and manifest must be outside `target/`; no image bytes or keys are copied
into the repository. Source provenance is explicitly a claim, not a build proof.

The Enlight current-kernel profile has two physical headless validations with
retained d99 R5 inputs. Indite's current-kernel profile passed a finite f869
full-app boot and exact return/restoration, with app acceptance recorded separately.
Deck and Five adapters remain validated through injected tests only. The phone boot profile has two isolated HVF validations on Pinkerton using retained db99fec3 inputs. The RV64
desktop lifecycle profile has two real Voyage VM validations using the retained
mixed-source cohort described below. These do not validate current release images. Do not use the old stability controller as a
generic adapter: it has fixed boot-device and entry assumptions and its cleanup
does not verify the complete current baseline.

## Phone VM boot profile (bounded HVF validation)

The first runnable adapter uses the existing AArch64 desktop runner, with a
private copy of the prepared disk and a finite host deadline. Prepare the four
files from a retained 6T desktop directory once:

```sh
python3 dross/stability/run_manifest.py prepare --target phone-vm \
  --source FULL_40_CHARACTER_COMMIT --profile phone-boot --seconds 120 \
  --artifact /retained/6t/kernel.Image --artifact /retained/6t/desktop.bundle \
  --artifact /retained/6t/data.img --artifact /retained/6t/manifest.json \
  --out /retained/6t-run.json
python3 dross/stability/run_prepared.py --manifest /retained/6t-run.json --out /retained/results/run-1
```

Repeat the second command with a new results directory. The runner checks the
prepared hashes and the build manifest, copies the disk before boot, retains
serial/controller logs, and ends the VM at the profile deadline. The observed
source marker and absence of selected fatal markers are a boot check, not proof
of guest shutdown or app acceptance. A build manifest agreeing with the source
claim is not independent proof of build origin. Two isolated HVF runs passed the 30-second boot/host-stop profile. Their input
disk remained unchanged and both private disks were closed after stop. Evidence:
`/Volumes/Green/dross-shared-phone-validation-20261108/REPORT.md`.

## Deck finite boot profile (injected tests only)

Run on the Deck controller host after a validation window is coordinated. The
image must already contain a finite native run and its hardware watchdog. This
controller does not prove a watchdog is present by reading the EFI image.

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_40_CHARACTER_COMMIT --profile deck-boot --seconds 180 \
  --artifact voyage.tdf.sh:/storage/results/IMAGE/DROSS.EFI \
  --out /path/to/retained/deck-run.json
python3 dross/stability/run_prepared.py --manifest /path/to/retained/deck-run.json \
  --out /path/to/retained/results/deck-run-1
```

The second command rechecks the image, requests and waits for gpuq, and holds
`lockf /tmp/deck.lock` inside the lease. It records the fresh host, boot and
removable USB baseline; creates an owned temporary EFI entry and file; selects
BootNext; performs one normal reboot; captures authenticated native logs; and
waits for a new SteamOS boot. It verifies the original EFI and exact firmware
settings and restores the pre-run boot trace. A source match is a guest report,
not independent build-origin proof. `result.json` records the outcome and
whether restoration was verified. No camera, audio or default devices are opened.

A pre-existing BootNext, unrecognized USB, mounted USB partition or other unsafe
state is rejected. If a remote stage command times out or disconnects, SteamOS
fails to return, or restoration is uncertain, the ticket is retained. Inspect
`result.json`, `supervisor-error.json`, and the ticket before intervening; never
repeat the boot blindly. Interruption writes `STOP`, stops further native probes,
and waits for the finite guest to return before restoration. The implementation
is mock-tested only; physical operation and preparation time are unverified.

Booting through the dock, the Deck's firmware adds `EFI PXE 0 for IPv4/IPv6
(A0-CE-C8-6F-E7-2D)` boot entries for the dock's Ethernet. Restore removes those, when the
baseline has neither and they are not in BootOrder, and lists them in the receipt; any other
EFI change keeps the lease. The first physical deck-boot run (`results/gpud-channels-1917/deck/`)
found them. `cargo xtask image deck -- ... --check` builds a check image with the source report
this profile reads.

## Deck observational return profile (injected tests only)

Use `deck-observe-return` for an already finite diagnostic EFI that deliberately
has no native SSH or apps. This profile performs the same reviewed artifact
staging, one-shot selection, ordinary reboot and exact restoration as
`deck-boot`. It makes no native SSH probes and never invokes a camera/helper.
The existing `deck-boot` profile still requires authenticated native SSH and a
matching source report; it is unchanged as a qualification requirement.

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_40_CHARACTER_COMMIT --profile deck-observe-return --seconds 180 \
  --artifact voyage.tdf.sh:/storage/results/OWNER/finite-cpu/DROSS.EFI \
  --out /retained/deck-cpu.json
python3 dross/stability/run_prepared.py --manifest /retained/deck-cpu.json \
  --out /retained/results/deck-cpu-1
```

Here `--seconds` is the observation budget for a new SteamOS boot; it does not
receive the SSH profile's additional 360s allowance. Individual SSH calls and
staging/restoration operations retain their existing finite command timeouts.
A pass means only `acceptance_scope: return-restoration-only`: a new SteamOS boot
was observed and the original EFI, trace and firmware settings were verified
restored. The result separately records native entry, native SSH, guest source,
apps and full-boot acceptance as unproved when no evidence exists. It never
infers guest execution from an absent SSH service, elapsed time or BootNext
consumption. Any available native observations or failure markers remain in the
result and `observation.json`; they do not expand this profile's acceptance scope.

A missing new boot, stage error, interruption or failed restoration is still a
failed run. Unsafe results retain the ticket and legacy lock until recovery or
explicit handoff. Artifact identity and declared source are retained even when
the guest reports no source marker. Physical qualification remains pending.

Concrete reference: `results/continuing-work-20261107/deck-release-788748ec/`
`physical-ticket26-cpu-control/finite-fixture.json` declares
`no_GPU_UI_storage_SSH: true`, child reset 20s and independent init reset 45s.
Its `stock-first.json` records a new SteamOS boot 74.835s after
`reboot-request.json`; `restoration.json` records the original EFI and exact
trace/settings restored. That demonstrates a return/restoration outcome, with
native entry and app/SSH acceptance unproved. Its old observer's camera calls
are not used by this adapter. Retain the current platform owner's actual fixture
and limits for the next run.

## Five finite boot profile (injected tests only)

The two artifacts are the flat RISC-V Image followed by the seedless native
module bundle, as `cargo xtask image five` builds them. The image must emit
`rv-desktop: build FULL_COMMIT` and halt successfully. A desktop that runs until
Ctrl-D takes `--options FILE` (`five_run.py`): `expect`, the UART line to boot to;
`type`, `TEXT=>MARKER` lines typed at the serial console, then Ctrl-D; and
`required`/`failures`, UART lines the log must and must not have.

```sh
python3 dross/stability/run_manifest.py prepare --target five \
  --source FULL_40_CHARACTER_COMMIT --profile five-boot --seconds 240 \
  --artifact voyage.tdf.sh:/storage/results/IMAGE/kernel.Image \
  --artifact voyage.tdf.sh:/storage/results/IMAGE/desktop.bundle \
  --out /path/to/retained/five-run.json
python3 dross/stability/run_prepared.py --manifest /path/to/retained/five-run.json \
  --out /path/to/retained/results/five-run-1
```

The command retains and validates inputs before requesting the Five lease,
then uses the installed `unmatched-board` normal queue and lock helpers inside
gpuq. A small guard retains that lock after unsafe controller exit; the CLI
timeout cannot release it prematurely. It verifies the
board identity at a stock U-Boot prompt after a powered JTAG warm reset, uses
the existing RAM-only runner, captures UART/JTAG logs and source marker, then
warm-resets to the verified stock prompt again. It never performs an AC cycle,
firmware write or persistent U-Boot environment write. UART settings are
restored after each console. Failure to verify the final prompt retains the
lease. It has not been physically tested.

## Indite and Enlight finite boot profiles

Prepare an image that emits `/etc/dross-build.json` with `source_sha`, serves
`/usr/bin/logdump` through the configured test SSH identity, and returns to Linux
without intervention. Replace `indite` with `enlight` in both options for that
machine:

```sh
python3 dross/stability/run_manifest.py prepare --target indite \
  --source FULL_40_CHARACTER_COMMIT --profile indite-boot --seconds 180 \
  --artifact voyage.tdf.sh:/storage/results/IMAGE/DROSS.EFI \
  --out /path/to/retained/indite-run.json
python3 dross/stability/run_prepared.py --manifest /path/to/retained/indite-run.json \
  --out /path/to/retained/results/indite-run-1
```

The complete Mac controller runs inside one controller-mode gpuq command,
including its SSH host operations and recovery. A fresh `gpuq run` is never
started for cleanup after a yield request. The controller
checks fresh host, disk, EFI and GRUB state, stages an owned EFI file and
one-shot entry, performs one ordinary reboot and captures authenticated native
logs. It requires a new Linux boot and matching source report. Indite selects a
verified current-kernel GRUB entry for the return; the `enlight-boot` profile
requires its effective default to resolve to the current Linux kernel. For
Enlight with a different running kernel, explicitly prepare
`--profile enlight-boot-current` to select its unique generated current-kernel
entry once, using the same return policy as Indite. The selector comes from the
fresh kernel, root UUID and parsed menu; callers do not edit boot IDs. An absent
or ambiguous entry, wrong kernel/root/initrd or pending selection causes refusal.
Present custom configuration still requires the exact audited R5 bytes, ownership,
mode and configuration hashes. The old default profile keeps its strict equality
checks.

The baseline retains raw GRUB config/default/custom snapshots and original
environment bytes. Config/default/custom files are never rewritten: changes
fail restoration rather than overwrite another caller. The owned one-shot
environment change is restored byte for byte. Before release, exact prior EFI
settings, kernel/root, GRUB state, trace and EFI file inventory are checked or
restored. No automatic power cycle is attempted. A disconnected staging command,
missing Linux return, unexpected boot change or failed restoration retains the
lease for investigation. Indite and Enlight's default-return profile have not
been physically tested. The explicit Enlight current-kernel profile passed two
headless runs on 2026-11-08, tickets235/236, with the unchanged retained R5 EFI
SHA256849d1713… and declared d99 runtime. Commands returned0 in390.019/383.737s;
automatic baseline/staging before reboot took147.537/148.032s. Both proved native
SSH/source, new s2 Linux boot and exact restoration, without power recovery.
They do not prove current-release apps, graphics or hardware-watchdog operation.

The initial ticket234 stopped before BootNext because the60s volume sync bound
expired. Custody remained held through exact preboot recovery. The copy path now
matches R5's explicit image flush/fsync before the separately bounded volume
sync; no acceptance predicate or command deadline was relaxed. Failure evidence
and both successful one-command runs are retained in
`results/continuing-work-20261107/enlight-shared-run-physical-20261108/REPORT.md`.

## Indite check images (indite-check)

For an image whose root is Indite's Oscar disk, such as a GPU check that uses the
disk's Mesa: the runner can put files the image needs in `/dross-run` on that disk,
keeps the image's network log, judges the run by it, and runs steps while the image
is up. `stability/mac_check.py` describes the options. On Voyage, from `dross/`:

```sh
cargo xtask image indite --init-conf my.conf --disk files/ --module NAME=FILE \
  --out /storage/results/RUN
```

The init.conf boots from the disk (a `root` line), reaches `/dross-run/NAME` for its
files and ends with `reboot`; the build adds the source marker after the root moves.
Then, on the controller:

```sh
python3 dross/stability/run_manifest.py prepare --target indite --profile indite-check \
  --source FULL_40_CHARACTER_COMMIT --seconds 600 --options options.json \
  --artifact voyage.tdf.sh:/storage/results/RUN/BOOTX64.EFI \
  --artifact voyage.tdf.sh:/storage/results/RUN/disk.tar --out /path/to/run.json
python3 dross/stability/run_prepared.py --manifest /path/to/run.json --out /path/to/results/run-1
```

`/dross-run` must not exist before staging and holds only the archive's top-level
files, marked with the run's token. Restoration removes it, then `e2fsck -fn` must
be clean, or the lease stays held. The verdict needs the source marker, every
`required` marker and no `failures` marker in the network log, every step run and
each `expect` seen in its step's output. Steps over native SSH use the Oscar disk's
own dropbear: its host key is in `~/.config/dross/indite-oscar/known_hosts`.
`results/gpud-channels-1917/runner/` is the first run.

## RV64 cohort VM profiles (bounded Voyage validation)

The first artifact is the RV64 kernel Image; the second is the seedless cohort
bundle. Both must be retained on Voyage under `/storage`. This uses the existing
cohort QEMU virt geometry on Voyage and a private, bounded QEMU process; it never
uses Mac TCG.

```sh
python3 dross/stability/run_manifest.py prepare --target cohort-vm \
  --source FULL_40_CHARACTER_COMMIT --profile cohort-boot --seconds 240 \
  --artifact voyage.tdf.sh:/storage/results/IMAGE/kernel.Image \
  --artifact voyage.tdf.sh:/storage/results/IMAGE/desktop.bundle \
  --out /path/to/retained/cohort-run.json
python3 dross/stability/run_prepared.py --manifest /path/to/retained/cohort-run.json \
  --out /path/to/retained/results/cohort-run-1
```

The guest must report `rv-desktop: build FULL_COMMIT`, `init: all checks passed`
and a successful halt or system exit marker. Missing markers, failure markers,
SSH errors and deadline expiry fail the run. The remote watchdog stops only its
own QEMU process. The retained desktop fixture failed this boot profile’s
unchanged check-marker requirement. Its separate desktop lifecycle profile
passed twice, as described below.

## Ownership and hardware gates

Before requesting any hardware ticket, the command requires controller-mode
registration and checks that the registered controller's DNS address matches
this machine's actual tailnet address. The same check runs after the wait.
Read-only verification on this host matched `ms.tdf.sh` and local tailnet address
`100.101.45.117` for Deck, Five and the coordinated Enlight controller adoption.
Indite and Enlight both use controller mode with `ssh=ms.tdf.sh` (`gpuq --on NAME
--json status` shows `controller: true`).
The run command itself never changes queue registrations.

On an unsafe result, the controller keeps the gpuq command and any legacy lock
alive. It waits until recovery is verified or an operator records an explicit
handoff in the result directory's `HANDOFF.json`, containing the matching numeric
`ticket` and a nonempty `reason`. Invalid or unrelated handoff files do not release
anything. Handoff releases local exclusions but does not mark recovery safe or
release the gpuq ticket. Never kill the guardian to clear a lock.

GRUB `custom.cfg` is recorded and checked. Present executable custom configuration
is accepted only for the exact audited Enlight R5 configuration, defaults and
custom-file hashes. The audited generated fallback exception is limited to that
exact configuration pair. Unknown executable includes are rejected.

The real retained desktop fixture uses `cohort-desktop-lifecycle`, which requires
its existing render, terminal, DMA, child-reap, Unix-stop, zero-account and final
surface-reclamation gates plus a successful guest completion. `cohort-boot`
retains its separate `init: all checks passed` requirement; the first validation
attempt under that profile remains a failure despite its guest exit code 0.
Evidence: `results/continuing-work-20261107/shared-run-validation-20261108/`.

The exact deferred Indite/Enlight registration and caller-route plan is in
[MAC-CONTROLLER-PLAN.md](MAC-CONTROLLER-PLAN.md). No registration or service
changes were executed during VM validation. Enlight was subsequently converted
in the coordinated physical window recorded in that plan.

The minimum owner-supplied hardware pilot contracts are in
[HARDWARE-PILOTS.md](HARDWARE-PILOTS.md). Hardware runs need no approval beyond
their gpuq lease and the machine's lock.
