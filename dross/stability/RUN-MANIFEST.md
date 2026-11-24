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
into the repository. An input on another machine is `HOST:/absolute/path`, read
with `ssh HOST`. Source provenance is explicitly a claim, not a build proof.

Validation is specific to the retained image, controller and acceptance scope:

| Profile | Retained physical or VM evidence | What it establishes |
| --- | --- | --- |
| `indite-boot` | Finite f869 full-app boot; combined `6ba5935d` native Quake run460; `a56da322` checks468 | Authenticated source, normal Linux return and exact restoration; the separate `6ba5935d` fixture also checks native D700 Memory import, world rendering and child cleanup. |
| `enlight-boot-current` | R5/d99 tickets235/236 | Headless native SSH/source, return to the running s2 Linux kernel and exact restoration. |
| `deck-boot` | `results/gpud-channels-1917/deck/run-3/result.json`, source `13fa4028` | Native SSH/source, normal SteamOS return and exact restoration. Apps and full-boot acceptance are explicitly unproved by that receipt. |
| `five-boot` | `6ba5935d` canonical run83; `a56da322` canonical run90 | Matched image/source, finite desktop interaction, normal halt and stock U-Boot restoration. Additional app/tool tests have their own receipts. |
| `phone-boot` | Two retained db99 HVF boots | Bounded boot/host-stop and unchanged input disks, rather than guest shutdown or app acceptance. |
| `cohort-desktop-lifecycle` | Two retained mixed-source Voyage VM runs | The fixture's required render/child/DMA/account cleanup and guest completion markers. |

Combined `6ba5935d` app evidence is indexed in
`results/continuing-work-20261107/native-stack-6ba5935d-20261109/RELEASE-QUALIFICATION.json`.
The `a56da322` native-process cut has separate build and VM records. Do not relabel
older evidence as a current-source run. The SD native-Quake product test92 uses a
separate SD controller; its world/input/cleanup and user-file preservation checks
do not expand the generic `deck-boot` adapter's acceptance scope.

Use the prepared runner for new runs. The older stability controller has fixed
boot-device/entry assumptions and incomplete exact-baseline restoration checks.

## Phone VM boot profile (bounded HVF validation)

This adapter uses the existing AArch64 desktop runner, with a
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

## Deck finite boot profile

Run on the Deck’s registered controller host; the runner handles the queue and
lock. The image must already contain a finite native run and its hardware watchdog. This
controller does not prove a watchdog is present by reading the EFI image.

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_40_CHARACTER_COMMIT --profile deck-boot --seconds 180 \
  --artifact HOST:/path/to/results/IMAGE/DROSS.EFI \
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
and waits for the finite guest to return before restoration. The focused recovery
tests also cover injected failures; a successful physical boot does not establish real SSH-loss or interruption recovery for every image.

Booting through the dock makes the firmware add PXE boot entries for the dock's Ethernet
(`EFI PXE 0 for IPv4|IPv6 (A0-CE-C8-6F-E7-2D)`, through `MAC(a0cec86fe72d,…)`), outside
BootOrder, and add them again after any removal. Restore keeps those entries and tolerates
exactly them (reported as `dock_pxe_kept`); a lookalike label, another path, or one in
BootOrder counts as a difference. Restore preserves every unrelated entry, and any other
EFI difference keeps the lease for reviewed recovery. `cargo xtask image deck -- ... --check --quake-data DIR`
builds a check image with the source report this profile reads.

## Deck observational return profile

Use `deck-observe-return` for an already finite diagnostic EFI that deliberately
has no native SSH or apps. This profile performs the same reviewed artifact
staging, one-shot selection, ordinary reboot and exact restoration as
`deck-boot`. It makes no native SSH probes and never invokes a camera/helper.
The existing `deck-boot` profile still requires authenticated native SSH and a
matching source report; it is unchanged as a qualification requirement.

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_40_CHARACTER_COMMIT --profile deck-observe-return --seconds 180 \
  --artifact HOST:/path/to/results/OWNER/finite-cpu/DROSS.EFI \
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
the guest reports no source marker. The retained observational run establishes
return/restoration only, as described below; native execution still needs its own evidence.

Concrete reference: `results/continuing-work-20261107/deck-release-788748ec/`
`physical-ticket26-cpu-control/finite-fixture.json` declares
`no_GPU_UI_storage_SSH: true`, child reset 20s and independent init reset 45s.
Its `stock-first.json` records a new SteamOS boot 74.835s after
`reboot-request.json`; `restoration.json` records the original EFI and exact
trace/settings restored. That demonstrates a return/restoration outcome, with
native entry and app/SSH acceptance unproved. Its old observer's camera calls
are not used by this adapter. Retain the current platform owner's actual fixture
and limits for the next run.

## Five finite boot profile

The two artifacts are the flat RISC-V Image followed by the seedless native
module bundle, as `cargo xtask image five` builds them. The image must emit
`rv-desktop: build FULL_COMMIT` and halt successfully. A desktop that runs until
Ctrl-D takes `--options FILE` (`five_run.py`): `expect`, the UART line to boot to;
`type`, `TEXT=>MARKER` lines typed at the serial console, then Ctrl-D; and
`required`/`failures`, UART lines the log must and must not have.

```sh
python3 dross/stability/run_manifest.py prepare --target five \
  --source FULL_40_CHARACTER_COMMIT --profile five-boot --seconds 240 \
  --artifact HOST:/path/to/results/IMAGE/kernel.Image \
  --artifact HOST:/path/to/results/IMAGE/desktop.bundle \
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
lease. Retained physical runs are listed in the qualification table above.

### Normal Five desktop standby

`five_desktop.py start` prepares a `five-desktop` manifest and starts the shared
controller independently of the calling terminal/chat (with `caffeinate -is` on
macOS). Run it on the registered controller, `ms.tdf.sh`, from a retained checkout
containing this helper. Read `gpuq rules` first. It requests its own Five ticket,
waits for its grant, and holds the existing unmatched-board normal queue/lock.
It never requests a separate device agent or changes firmware, power or disks.

For the retained normal build from source
`3434a5de1cf507f80bf495b18ccab32a6ffc6792`, after the coordinated main publication:

```sh
python3 dross/stability/five_desktop.py start \
  --source 3434a5de1cf507f80bf495b18ccab32a6ffc6792 \
  --kernel voyage.tdf.sh:/storage/results/native-release-3434-five-20261109/kernel.Image \
  --bundle voyage.tdf.sh:/storage/results/native-release-3434-five-20261109/desktop-normal.bundle \
  --seconds 43200 --out "$HOME/results/five-production-3434-20261109"
```

`cargo xtask run five` runs this for the last `cargo xtask build five`; the bundle is
the desktop graph's (`rv64/build-graph.py --platform five`). The profile validates the
seedless bundle and the graph's service modules and rejects test, probe and
input-injection modules. There are no customizable shell hooks or
readiness/teardown options. The root build's `normal-proof.json` retains its
normal-versus-test inventory comparison beside the two inputs above. Each run
retains its own hashed artifacts, module inventory, controller source hashes,
source marker, and actual U-Boot-verified kernel/initrd RAM SHA-256 receipts.

Starting the controller does not mean it is ready. `run/READY.json` is a fixed
startup receipt written only after the source, loaded RAM, the window server's first
frame, the launcher's list and its terminal, and the data disk match, with no
missing fonts or refused power request, with current controller/lease
checks. It explicitly has `final_acceptance: false`. `run/result.json` continues
to report the phase and heartbeat; readiness has `status: running` and
`safe_to_release: false`. The controller checks the lease and identity every
30 seconds and services yield requests through bounded normal shutdown.

```sh
python3 dross/stability/five_desktop.py stop \
  --out "$HOME/results/five-production-3434-20261109"
```

STOP works before staging, while queued, or while ready. Queued waits poll at
30 seconds and cancel their ungranted ticket. A running desktop receives normal
Ctrl-D with a 60-second halt bound. Success requires the launcher/owned-child,
GPU rings, GEM, USB DMA, network DMA, audio, Unix, fsd, NVMe and zero-account
teardown receipts, then powered JTAG restoration to identified stock U-Boot and
verified UART settings restoration. Only then can the outer supervisor release
or yield. Missing normal teardown or restoration retains **both** the gpuq and
legacy exclusions through the existing unsafe-handoff guard. A workload failure
remains a failure even if cleanup succeeds. Never cancel the running ticket to
stop the desktop; use STOP and wait for `run/result.json`'s `lease_action`.

The default lifetime is 12 hours; the maximum is 20 hours, leaving recovery
margin below the legacy 24-hour guard. Expiry takes the same normal stop path.
Final `pass` means that lifecycle and restoration completed; it does not establish
new app, video or hardware acceptance (`hardware_verified` remains false).

Before using this new controller unattended, the remaining hardware gate is a
coordinated short `five-desktop` run on the retained normal bundle: observe a
fresh READY and held exclusions, issue STOP, then verify complete teardown,
stock U-Boot/UART restoration and release. Keep that evidence distinct from
the prior finite `five-boot` acceptance. After it passes, start the 12-hour run
above into a fresh output directory and leave the controller holding custody.

## Indite and Enlight finite boot profiles

A check image (`cargo xtask image indite|deck --out DIR -- ... --check`) prints init's verdict at its `reboot`
line, before the last window: prepare its manifest with `--options` holding
`{"required": ["all checks passed"]}`, which the Deck and Mac runners look for in what native SSH captured. A Deck
check image also runs Quake's timedemo (`--quake-data DIR`); add `"quake check: PASS"` to its required lines
(deck/README.md, `--check`).
A Deck S3 image adds `--display-core --s3-cycles N` (and `--pm-probe` for the CMOS stage marks,
`deck/pm-marks.py`): after the checks, `powerd` takes the machine through N real S3 cycles before the
verdict. Require `Deck S3 cycle N of N resumed` as well. USB recovery appears as `xhci power:` lines.

Prepare an image that emits `/etc/dross-build.json` with `source_sha`, serves
`/usr/bin/logdump` through the configured test SSH identity, and returns to Linux
without intervention. Replace `indite` with `enlight` in both options for that
machine:

```sh
python3 dross/stability/run_manifest.py prepare --target indite \
  --source FULL_40_CHARACTER_COMMIT --profile indite-boot --seconds 180 \
  --artifact HOST:/path/to/results/IMAGE/DROSS.EFI \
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
lease for investigation. Indite's current-kernel profile has physical results
listed above. Enlight's strict default-return profile has no physical qualification
record here. The explicit Enlight current-kernel profile passed two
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

## Mac Pro benchmark

`--check --bench` (with `--quake-data DIR`, holding `id1/pak0.pak`) builds a Mac image that boots, runs a fixed set
of workloads, logs each result as a `BENCH` line and returns to Linux, with no data volume read or written. In order:
each CPU's clock (MHz from chains of dependent adds, each CPU alone, then all at once; the kernel asks for no
P-state), the self-test's null system call and cpu 0 <-> cpu 1 round trip timings five times
(`user/selftest/src/bench.rs`), a BusyBox shell starting `/bin/true` 1000 times, three times, 1 GiB from `dd` through a pipe to `cat`, three times, 1, 24 and 36 BusyBox shells each counting to 300000 at once, three
times each, then both gpuds and
Quake's `timedemo demo1` (969 frames, the desktop's own session, launcher and native vkQuake on the RADV driver module; its
Quake folder is a read-only RAM copy of the user's files that `ram-assets` serves, so still no disk) while
`drminfo gpud sensors` samples 06:00.0's clocks every 250 ms (02:00.0's, idle, for a second before), then the CPU
clocks again. SSH starts first, so a boot that resets midway still leaves the
runner its log (two of five boots of an image that started it last reset with nothing to show why); the runner's log
polls showed no clear effect on the numbers. The timedemo holds at the display's 60 Hz, as Oscar's swapchain offers
only FIFO, so it shows only regressions that drop frames. Build it on Voyage, where the tree has no `.git`:

```sh
cargo xtask image indite --source SHA --out DIR -- --firmware /lib/firmware \
  --host-key ~/.config/dross/deck-ssh/hostkey --authorized-key ~/.config/dross/deck-ssh/client.pub \
  --check --bench --quake-data /storage/results/hallow-games-20261107/data
```

Voyage's `~/claude-work/dross-tools` has no `glslc`, which the Mac build needs: put one on `PATH` first (Debian's, unpacked without root: `apt download glslc libshaderc1 ...; dpkg -x`). After an
rsync into an existing tree, `touch` the files that changed, or Cargo keeps the old objects (rsync restores the
source's older modification times). Then, from Pinkerton, boot it N times, one lease each, and reduce the logs:

```sh
python3 dross/stability/mac_bench.py run voyage.tdf.sh:DIR --boots 3 --out results/NAME
```

`OUT/manifest.json` is the `indite-boot` manifest (it also requires the last workload's lines), `OUT/boot-N` each
boot's run_prepared.py result and `OUT/summary.json` the numbers per boot and their median across passed boots:
null system call and round trip (ns, the median of five medians), fork/exec (us per start), the pipe (MiB/s), the parallel shells (s for 1, 24 and 36), Quake fps, the CPU clocks
and the D700s' sclk/mclk/temperature (06:00.0's over the timedemo). Running `run` again with the same OUT boots only the missing
boots; `mac_bench.py summary OUT` recomputes the summary. A boot whose lease is kept stops the series. Compare
trees over several boots each, interleaved. Four boots of main `8108d6a0` with this bench
(results/kernel-perf-20261109/mac-baseline) gave null system call 368.5-376.1 ns, round trip 6676-6737 ns, fork/exec
4450-4490 us, Quake 60.0-60.1 fps, CPUs at 3499 MHz alone and 3049 all at once, 06:00.0 at 850/1370 MHz.

## RV64 cohort VM profiles (bounded Voyage validation)

The first artifact is the RV64 kernel Image; the second is the seedless cohort
bundle. Both must be retained on one SSH host with the required QEMU binary. The adapter
runs there using the existing cohort virt geometry and a private, bounded QEMU
process. Voyage is the validated host; its `/home` and `/storage` paths are both
supported. Never run this RISC-V emulation on the Mac.

```sh
python3 dross/stability/run_manifest.py prepare --target cohort-vm \
  --source FULL_40_CHARACTER_COMMIT --profile cohort-boot --seconds 240 \
  --artifact HOST:/path/to/results/IMAGE/kernel.Image \
  --artifact HOST:/path/to/results/IMAGE/desktop.bundle \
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
