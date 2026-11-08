# Small finite adapter pilots

Hardware adoption remains pending a coordinated window after each platform's
active diagnostics finish. These requirements describe the current command,
without changing its success predicates or live controllers. Platform owners
supply retained artifacts; no build or physical dispatch is requested here.

For either platform, retain the exact source/build manifest, wrapper/init changes,
module hashes and finite-return evidence alongside the image under Voyage
`/storage/results/`. Record kernel/supervisor source separately when mixed.
Keep private images and keys unpublished, outside `target/`; controller identities
and client keys stay under `~/.config/dross/`. Package/build only in the owner's
isolated Voyage `/storage` work area with jobs4, nice19 and ionice3. The prepared
manifest records declared source and exact artifact hashes; matching guest text
is an additional observation, not independent build-origin proof.

## Deck diagnostics that intentionally omit SSH

For the current roughly 80-second CPU fixtures, qualify `deck-observe-return`
first. Supply the existing finite diagnostic EFI unchanged, with its declared
source, module/EFI hashes, reset/watchdog limits and prior return evidence.
Do not add network services or apps just to satisfy the SSH-required profile.
Use a 180-second explicit observation budget and a new result directory. The
full command and ticket26's 74.835-second reference are in
[RUN-MANIFEST.md](RUN-MANIFEST.md#deck-observational-return-profile-injected-tests-only).

This profile makes no native SSH or camera attempts. Only new SteamOS return
and exact restoration can pass. Native entry, guest source, apps and full boot
remain unproved without their own evidence. The same controller identity,
gpuq/legacy locks, owned EFI pathname compatibility, removable-device identity,
unmounted-partition and no-power-action requirements below still apply.
Timeout, interruption or uncertain restoration remains a failure with guarded
custody. `deck-boot` remains the separate strict SSH/source profile described next.

## Deck: one EFI, native SSH, finite ordinary return

Supply one `DROSS.EFI` using the owner's known-returning loader/kernel and the
existing minimal native network/SSH path. The retained
`deck-release-788748ec/minimal-control` preparation is the concrete module-level
reference: `dross.elf`, `init`, `pcid`, `acpid`, `usbd`, `unixd`, `unix-netd`,
`busybox`, `rootfs.tar`, `init.conf` and `watchdog.seconds`. Reuse the platform
owner's accepted modules; do not add new diagnostic kernels or copy/AST-edit a
per-run controller. This pilot needs no GUI apps, games, external log receiver,
video helper, storage installation or input injection.

Required guest contract:

- Preserve the accepted ACPI-ready guard and unfed **120-second hardware
  watchdog** behavior. Retain the owner's evidence that this loader actually
  arms it; presence of a `watchdog.seconds` file alone is not proof.
- Use the known USB NIC path and static address `192.168.0.206/24`; bring up the
  existing native network service and development SSH listener on port 2222.
- Keep SSH available for the reference fixture's **50-second observation window**
  after network readiness, then request ordinary guest reboot. Every startup wait
  must have a finite bound; retain the actual `init.conf` and total bound. Do not
  add startup holds or depend on an external receiver acknowledging a log send.
- Successful authenticated SSH must run the adapter's arithmetic nonce command,
  return valid JSON from `/etc/dross-build.json` with `source_sha` equal to the
  prepared manifest, and return successfully from `/usr/bin/logdump`.
- Use the established development host identity/client authorization. The
  controller references `~/.config/dross/deck-ssh/client` and `known_hosts`.
  Key material must not appear in a committed fixture or report.
- Return automatically to a new SteamOS boot; no power button, S5, charger cycling,
  NVMe write, hub removal, firmware write or persistent boot-default change.

The owner should choose an image already demonstrated to return normally with
its current peripherals. A VM pass alone does not qualify the physical watchdog.
The adapter will use a new owned EFI folder/entry; it leaves the original
`EFI/DROSS/DROSS.EFI` in place. Check that the accepted loader has no dependency
on being launched from that original pathname. The removable USB must match the
current identity checks and have both partitions unmounted; the adapter refuses
an automounted or busy partition instead of unmounting user data. Baseline
BootNext must be absent and SteamOS must be the first normal boot entry.

Prepare once, substituting the retained artifact and full source SHA:

```sh
python3 dross/stability/run_manifest.py prepare --target deck \
  --source FULL_SOURCE_SHA --profile deck-boot --seconds 180 \
  --artifact voyage.tdf.sh:/storage/results/OWNER/deck-pilot/DROSS.EFI \
  --out /retained/deck-pilot.json
```

Then invoke:

```sh
python3 dross/stability/run_prepared.py --manifest /retained/deck-pilot.json --out /retained/results/deck-pilot-1
```

The observation deadline is the manifest's 180s plus the adapter's 360s return
allowance. Acceptance requires native SSH plus matching source, a changed
SteamOS boot ID, no selected fatal log marker, exact EFI settings/original image
and trace restoration, empty owned staging, and verified release. Any need for
manual recovery is a failed pilot; uncertain recovery keeps both exclusions.

## Five: Image plus finite RAM-only native bundle

Supply **two artifacts in order**: the flat RV64 kernel `Image`, then the seedless
native module bundle. The current `five-boot` profile accepts the existing
`rv-desktop` supervisor identity; it does not accept a bare `rv-smoke` image or
an arbitrary smoke program relabelled with a desktop source marker.

Required guest contract:

- Use a matched retained kernel/supervisor cohort. The flat Image must satisfy
  the existing `rv64/run-unmatched.py` layout checks: RV64 header, fixed relocation
  range, at most 32MiB, and no overlapping Image/DTB/initrd RAM ranges.
- Bundle format is `DROSSRV1`, page-aligned, at most 1GiB, with 1–48 valid uniquely
  named modules and an `init` module. Do not include `entropy.seed`; the existing
  runner supplies fresh entropy privately through its DTB path.
- Use the smallest **finite RAM-root rv-desktop acceptance variant** the owner
  already supports. Emit its real `rv-desktop: build FULL_SOURCE_SHA` line and
  finish with `rv64: shutdown unavailable; halted (success)` without typing,
  application launches, a seat script or manual Ctrl-D. The adapter supplies no
  interactive quit command. An ordinary interactive board desktop bundle is
  therefore **not eligible**, even if its source marker matches. The owner must
  identify a real finite variant before dispatch; this document does not claim
  an existing interactive artifact meets that requirement.
- The pilot must not install/mount a physical root or write unknown user data.
  Omit `nvme-root`, storage-install and filesystem-write test fixtures. Omit games
  and unrelated app assets. Keep whatever native compositor/support modules the
  chosen supervisor actually needs; do not remove modules merely to reduce size
  if doing so changes the accepted boot path.
- The existing network loader rejects private keys in the Image/bundle before
  leasing. Do not bypass that scan or add credentials to make this pilot work.
- Choose a finite variant documented to complete within **120 seconds after
  native boot**. Keep its actual bound in the fixture manifest. If its proven
  bound is longer, use that measured finite bound rather than lowering timeouts
  or extending an interactive run indefinitely.

Prepare once, preserving artifact order:

```sh
python3 dross/stability/run_manifest.py prepare --target five \
  --source FULL_SOURCE_SHA --profile five-boot --seconds 120 \
  --artifact voyage.tdf.sh:/storage/results/OWNER/five-pilot/kernel.Image \
  --artifact voyage.tdf.sh:/storage/results/OWNER/five-pilot/desktop.bundle \
  --out /retained/five-pilot.json
```

Then invoke:

```sh
python3 dross/stability/run_prepared.py --manifest /retained/five-pilot.json --out /retained/results/five-pilot-1
```

The adapter first retains/checks both inputs, then holds gpuq and the installed
normal-class unmatched-board queue/lock. Its existing loader uses powered JTAG
warm reset and RAM-only U-Boot commands. Baseline and final recovery must both
show `SiFive HiFive Unmatched A00`, serial `SF105SZ211900033`, and the stock U-Boot
prompt with autoboot interrupted. Acceptance also requires the exact guest source
line, successful native halt and UART-setting restoration. No AC cycle, firmware
partition or persistent U-Boot environment write is allowed. Failed final recovery
keeps the normal board lock and ticket until verified recovery or explicit
recorded handoff. UART/JTAG logs, input hashes and recovery receipts are required.

## Qualification scope

These first pilots qualify staging, identity, finite observation, return/recovery,
restoration and lock lifetime only. They do not replace the owners' full-app,
performance, persistence or hardware diagnosis campaigns. Do not queue a pilot
until root and the current platform owner agree the device is restored and free.
