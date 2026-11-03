# Split from trashcan

Imported committed source from `fairfieldt/trashcan` at
`d7093a56355cdd1865b359bf7e39fc91f92f9053` on 2026-11-03.
History is filtered to `dross/`, `driver/`, the license, Git attributes,
development instructions and the three clock-measurement scripts.
Filtered commits have new IDs; the directory layout is unchanged.

No files were removed or changed in the original checkout. Uncommitted stability,
fuzzing and toolkit work was excluded so those agents can finish in trashcan.
Measurement archives and build outputs were not imported. Existing `results/...`
references still identify the original external evidence archives.

## Toolkit handoff

GUI toolkit work moved to this checkout on 2026-11-03 and continues here. The design,
`dross/desktop/TOOLKIT.md`, and its evidence, `results/dross/text-spike-20261103/`,
were moved rather than copied, so trashcan has nothing left to bring over for it.

## Bring over work completed after the split

Commit completed work in trashcan first. Review the changes from the recorded
baseline before applying them here. For example, from this repository:

```sh
git -C ../trashcan diff --binary d7093a56355cdd1865b359bf7e39fc91f92f9053 HEAD -- \
  dross/ driver/ scripts/with-clocks.sh scripts/clockmon.sh scripts/clocksummary.sh \
  > /tmp/dross-followup.patch
git apply --stat /tmp/dross-followup.patch
git apply --3way --index /tmp/dross-followup.patch
git diff --cached
# Resolve any conflicts, run the relevant checks, then commit and push.
```

This baseline patch is for the first follow-up sync. For later syncs, replace the
baseline with the trashcan commit last imported to avoid replaying changes.
Review new files explicitly; untracked files are absent from a Git diff.
Keep the old copies until the active agents have finished and their work has
been transferred and validated. Removal from trashcan is a separate step.

## Import validation

- Compared all 798 imported `dross/` and `driver/` files with the source commit:
  identical except the driver README's link to the external inference engine.
- `cd dross && cargo test -p acpi-tables -p pmm`: 8 tests passed.
- `cd driver && cargo test`: 44 tests passed.
- Cargo metadata resolved local paths for the kernel, drivers, desktop (including
  Doom and GPU packages), and POSIX tests.
- Netstack3 metadata requires the generated manifests from `prepare.py`, as
  documented in `dross/netstack3/README.md`; its fetched sources and generated
  manifests were not copied. No full OS, QEMU or hardware run was made for this
  repository-only split.
