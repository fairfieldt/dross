# Run input manifest (partial workflow)

This records the requested target, declared source commit, finite profile and
artifact hashes. It does not establish that the artifacts were built from the
claimed commit or that the profile really causes a bounded guest return. Retain
the build evidence alongside it. The phone VM adapter below consumes this format; preparing or verifying a
manifest never accesses hardware.

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_40_CHARACTER_COMMIT --profile finite-smoke --seconds 120 \
  --artifact /path/to/retained/DROSS.EFI --out /path/to/retained/manifest.json
python3 dross/stability/run_manifest.py verify /path/to/retained/manifest.json
```

A manifest is create-only. Reverification fails if a retained input changes.
Inputs and manifest must be outside `target/`; no image bytes or keys are copied
into the repository. Source provenance is explicitly a claim, not a build proof.

This is not the requested one-command run workflow. The physical adapters,
lease and nested-lock handling, fresh baselines, staging, bounded return,
restoration, structured results and VM adapters remain to be implemented and
reviewed. In particular, do not use the old stability controller as a generic
adapter: it has fixed boot-device and entry assumptions and its cleanup does not
verify the complete current baseline. Physical behavior remains unverified.

## Phone VM boot profile (mock-tested only)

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
claim is not independent proof of build origin. The adapter has not been run
on a VM; hardware adapters and all their safety guarantees remain outstanding.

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

## Five finite boot profile (injected tests only)

The two artifacts are the flat RISC-V Image followed by the seedless native
module bundle. The profile requires a finite image that emits
`rv-desktop: build FULL_COMMIT` and halts successfully.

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
then uses `unmatched-board run --class normal` inside gpuq. It verifies the
board identity at a stock U-Boot prompt after a powered JTAG warm reset, uses
the existing RAM-only runner, captures UART/JTAG logs and source marker, then
warm-resets to the verified stock prompt again. It never performs an AC cycle,
firmware write or persistent U-Boot environment write. UART settings are
restored after each console. Failure to verify the final prompt retains the
lease. It has not been physically tested.
