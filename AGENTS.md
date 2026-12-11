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

# Develop on top of Dross

Bringing up a new system is different, but once a target boots Dross well enough to run its desktop or phone
shell (as the phones do now), build tests, examples and hardware features as ordinary apps and services on
that running OS, not as one-off boot images with their own screens, tethers or keep-alives. It should be quick
to write a test or example app and run it: ship it to an already running Dross when possible (preferred), or
add it to the image. Interactive sessions run like a normal OS; strict boot-time guards such as the phones'
progress-gated probe watchdog belong only in automated test images.

Every userland driver and service must be restartable and updateable on a running system: stop it, ship a new
build, and start it again with the same device grants, without rebooting. Its device must be quiesced (DMA and
interrupts stopped) before the grants pass to the new instance, and its clients must reconnect rather than fail.
A driver that only works when started at boot is unfinished; build its restart path along with the driver.

Dross is one cross-platform OS with one set of applications. Don't give a machine, port or image its own app
list or its own way to deploy: apps come from the shared program table and launcher registry, built for each
architecture, and reach running machines through the shared tools (`dross/desktop/tools/ship.py`). Extend those
for a new target rather than adding a parallel one; per-device code belongs in drivers and services, not apps.
An app may adapt its functionality and UI to the platform (screen size, touch, available services), but inside
the same app and code base: no forks, no phone-only or desktop-only copies that drift apart.

# Build, install and run: one command each, for every target

Every target in `dross/platforms.toml` builds, installs and runs from any checkout with exactly these, and nothing else
(dross/README.md, "Build, install and run"):

```sh
cargo xtask build TARGET     # the whole image, every input included, from this checkout's HEAD
cargo xtask install TARGET   # onto the machine, where it keeps one
cargo xtask run TARGET       # boot it under the machine's gpuq lease; returns when it is ready, and it stays up
cargo xtask stop TARGET
```

These are not optional conveniences. They have broken silently before, four times, and each time an agent spent a
session rediscovering how to boot a machine. The rules that keep them working:

- **If one of them fails or can't do what you need, fixing it is your task.** Fix `dross/tools/platform.py`,
  `platforms.toml` or the builder it calls, with a test, in the same branch. Never work around it with a script of your
  own, a copy from `results/` or another agent's tree, an installed copy, or a path you found by searching.
- **One builder per target: the current architecture's.** When a target moves to a new architecture (the one desktop
  graph, a new boot path), the move ends with the old builder deleted and `cargo xtask build` on the new one. Two
  builders for one target means the commands build the wrong one. Five shipped the standalone RV desktop for a week
  after it moved to the graph: no fonts for the terminal, no powerd, no reboot.
- **Every input comes from this tree.** Programs build from this tree (the browser and its GL provider included).
  Downloads are pinned by SHA-256 and fetched through the input store (`dross/tools/pinned.py`), because mirrors drop
  old versions. A file nothing can build is pinned by hash in `platforms.toml`. A build must not read another commit
  (`git show OLDSHA:…`), another checkout or a Mac-only path.
- **`run` checks the apps, not just a frame.** A target's ready check includes its launcher's apps starting without
  errors. "The desktop drew" is not "it works".
- **A new target or a new kind of image is added to `platforms.toml` and these commands in the same change.**
- **Every target is built every night** from main by `dross/tools/nightly_builds.py` (a launchd job on pinkerton). A
  target that stops building is written to `~/.local/state/dross/nightly/NOTIFY.md` on pinkerton (the job can't reach
  webb3): pass it to the user with message_user, and fixing it comes before new work on that target.
- **The VMs are targets** (`x86-vm`, `aarch64`, `five-vm`): use `cargo xtask run|stop` for them, not the runners by
  hand. `run` prints the VM's SSH and VNC addresses.
- **Each target names its builder** (`builder` in platforms.toml, default voyage). Hallow builds on pinkerton, because
  the M2 GPU's Mesa needs Homebrew's LLVM 20.1.8 cohort there; its macOS-sourced firmware and its test keys are
  declared inputs, so the build reads no macOS path. Indite and the Deck build on voyage; their firmware, SSH keys, pi
  runtime and the Deck's boot target are declared inputs too (a private key stays 0600 in the store, and only the image's
  own host key ever reaches a builder; client keys stay on the controller).

# GPU job length

amdgpu resets the GPU when one job runs or waits longer than 2 s (the `lockup_timeout` default on 7.3), so
keep each queue submission well under that, and never leave GPU work waiting on a host event without a bound.

# Build output

On Voyage, source `~/claude-work/dross-tools/env.sh` before builds. Add
`~/claude-work/dross-tools/gbin` to `PATH` for `glslc`; the login shell does not
expose these tools by default. Use your own source/build tree under `/storage`.
`scripts/builder-tools.sh` makes that folder from the pins in `.webb3/setup.sh`: run it on the
builder if the folder is ever missing (it was from 2026-11-26 to 2026-12-11, and every Voyage
target failed its nightly build in one second with `env.sh: No such file or directory`).

Everything under a `target/` directory may be deleted at any time, so keep there only what a build can regenerate. Keys go in
`~/.config/dross/`; unique fixtures and logs go in the primary checkout's `results/`. Keep images under test in the task's
build directory and delete them after use. Don't make a script read another checkout's `target/`.

# Worktrees and cleanup (mandatory)

- Reuse the worktree provided by the harness or already owned by your task. Do not create a new worktree for each experiment,
  build, test, revision, or integration attempt. Additional worktrees require an actual concurrent use that one tree cannot serve.
- Put manually created worktrees under `~/.local/state/dross/worktrees/TASK/`, not alongside repositories in `~/dev`.
- A task is not finished until it has deleted its disposable build output and inactive worktrees. This applies when work is
  merged, handed off, abandoned, or stopped; an unmerged branch or an idle agent session does not justify keeping a checkout.
- Put generated artifacts under `target/` or one task-owned build directory. Delete task-owned Cargo targets, build trees,
  temporary dependency/source copies, executables, EFI/kernel/rootfs images, disk images, bundles, and test VMs when their last
  build, test, or deployment consumer finishes. Clean failed and superseded attempts as you go. Never delete a running guest's
  backing files or another active task's artifacts; name the live consumer and retain responsibility for cleanup when it exits.
- Keep source in Git and retain only necessary logs, measurements, commands, source SHAs, and non-reproducible fixtures in the
  primary checkout's `results/`. Do not move rebuildable binaries, images, build trees, or source snapshots into `results/` to
  avoid deleting them. A fixture or disk containing unique user data is not disposable build output.
- Before removing a worktree, preserve uncommitted source and detached commits in Git, move unique evidence to the primary
  `results/`, and check live task activity plus running processes/open files. Remove the checkout with `git worktree remove`
  from outside it. Keep the branch/commits; do not retain the checkout merely because the branch has not been merged.
- Verify cleanup before reporting completion: list remaining task-owned worktrees and generated artifacts, and explain any
  still in active use. `scripts/clean-builds.py` is a three-day fallback, not a substitute for cleanup by the task that built them.

Retire a scratch tree on another machine with `scripts/retire-scratch.py`, never with `rm -rf`, and only when you finish with it. Name
each rebuildable source/build folder and generated image with `--drop`; run it without `--delete` first. Logs, and whatever you didn't name, go to `results/`
with a record of what was dropped. A merge, a passing summary or a request to clean up doesn't make a log disposable: another task may
need it later, to compare a run or to explain a failure. To remove a log, ask the user.

# Windows VMs

To build or test anything on Windows, make your own Windows 11 VM on `red` with
`scripts/winvm/winvm new NAME` (about a minute; SSH, Git, Rust MSVC and the VS C++ Build Tools are
installed, and the desktop is signed in for GUI runs, input, screenshots and display scales). Remove it
with `winvm rm NAME` when your task ends. Read `scripts/winvm/README.md` first; never touch VMs that
`winvm list` marks as not winvm's, or any template.

# Push what you commit

Push every branch you commit to, as you go, not just at the end: integration branches, child/agent branches,
proposals and archives. A long port must not live only in a local checkout; the M2 port reached 538 commits on
`port/apple-m2-20261110` without ever being pushed, so a stopped agent could have lost all of it. Push to
`origin` (GitHub and git.tdf.sh) and check that both took it. Never leave committed work local-only at the end
of a turn or when handing off, and land finished work on main promptly rather than accumulating it on a branch.

# Repository layout and handoff

`dross/` and `driver/` are separate Cargo workspaces. The inference engine lives
in `fairfieldt/trashcan`; it is not a local workspace member. See `MIGRATION.md`
for the source baseline and pending work. Do not delete the original trashcan
copies while agents are still working there.
