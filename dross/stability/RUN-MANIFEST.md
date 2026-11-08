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
