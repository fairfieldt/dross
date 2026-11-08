# Run input manifest (partial workflow)

This records the requested target, declared source commit, finite profile and
artifact hashes. It does not establish that the artifacts were built from the
claimed commit or that the profile really causes a bounded guest return. Retain
the build evidence alongside it. No physical or VM runner consumes this format
yet; preparing or verifying a manifest never accesses hardware.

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
