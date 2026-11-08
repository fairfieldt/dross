# Development guidelines

Performance work targets a Mac Pro 6,1 with two D700s. Record the tested source, commands, correctness checks,
sustained GPU clocks (`scripts/with-clocks.sh`), and before/after results. Distinguish hardware upper bounds
from measured throughput and practical targets; retain only improvements supported by measurements.

Only add or retain an option when evidence shows a clear benefit for a supported use case. Experiments
are welcome, but remove failed or inconclusive candidate code and its switches after evaluation.
Keeping an experiment "off by default" is not a substitute for demonstrating a benefit. Performance
options need a repeatable improvement in the relevant end-to-end workload; an isolated kernel or
microbenchmark win is insufficient.

Code comments cite measurements as `results/...`; those archives are kept outside this branch.

# GPU job length

amdgpu resets the GPU when one job runs or waits longer than 2 s (the `lockup_timeout` default on 7.3), so
keep each queue submission well under that, and never leave GPU work waiting on a host event without a bound.

# Build output

On Voyage, source `~/claude-work/dross-tools/env.sh` before builds. Add
`~/claude-work/dross-tools/gbin` to `PATH` for `glslc`; the login shell does not
expose these tools by default. Use your own source/build tree under `/storage`.

Everything under a `target/` directory may be deleted at any time, so keep there only what a build can regenerate. Keys go in
`~/.config/dross/`; fixtures, images under test and anything to read later go in `results/`. Don't make a script read another
checkout's `target/`.

When a branch is merged or dropped, remove its worktree with `git worktree remove`. `scripts/clean-builds.py` deletes any `target/` in
this repo's worktrees that has been idle for 3 days, and runs daily on pinkerton. To keep a build longer, copy what matters to `results/`.

Retire a scratch tree on another machine with `scripts/retire-scratch.py`, never with `rm -rf`, and only when you finish with it. Name
each folder a build can regenerate with `--drop`; run it without `--delete` first. Logs, and whatever you didn't name, go to `results/`
with a record of what was dropped. A merge, a passing summary or a request to clean up doesn't make a log disposable: another task may
need it later, to compare a run or to explain a failure. To remove a log, ask the user.

# Repository layout and handoff

`dross/` and `driver/` are separate Cargo workspaces. The inference engine lives
in `fairfieldt/trashcan`; it is not a local workspace member. See `MIGRATION.md`
for the source baseline and pending work. Do not delete the original trashcan
copies while agents are still working there.
