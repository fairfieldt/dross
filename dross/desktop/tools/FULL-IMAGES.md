# Full x86 desktop images

`../../deck/build-desktop.py` prepares the LCD Deck image.
`build-mac-desktop.py` uses the same complete runtime/app/data build for the
MacPro6,1: one gpud owns 02:00.0 and another 06:00.0, each serving its clients'
channels; windowd and current app rendering/native import select 06:00.0 (`gpu-bus=6`). Ethernet is 0c:00.0. This is not a cross-GPU import path or a
dual-D700 full-desktop acceptance claim.
Enlight uses that profile only after checking its actual PCI identity.

Build either with `cargo xtask image indite|deck --out DIR -- ARGS` (README.md, Building images). Both entry
points require explicit dedicated SSH key files, NIC address and gateway, a verified source SHA, `--data` and
private `--quake-data` containing `id1/pak0.pak`. `--check` instead builds the bounded GPU checks, then a reboot;
on the Mac with `--data` it also starts trashcan from the data volume and asks it one question. `--trashcan DIR`
puts trashcan and its model in the Mac's data tree; the desktop starts it on both D700s with the image's Mesa. For Mac, `--firmware /lib/firmware` supplies
`amdgpu/tahiti_{ce,mc,me,pfp,rlc,smc}.bin` and
`radeon/TAHITI_{ce,mc,mc2,me,pfp,rlc,smc}.bin`. Deck uses its captured
`vangogh_*.bin` directory. No existing desktop root is an input.

For an existing Mac data volume whose server and model files have been verified,
use `--trashcan-in-place` instead of `--trashcan DIR`. This starts the installed
`/data/trashcan/trashcan` with the model paths above and the image's pinned Mesa;
it does not copy model files into the prepared data tree. Keep the existing data
volume when installing that image. This option is for the full Mac desktop;
the bounded graphics-only full check does not start the model server.
The installed server must implement the Dross SDK lifecycle contract: read
Bootstrap before DRM, preserve its private `control` channel, and on `stop`
close model/GPU resources before acknowledging and exiting normally. Init
retains that hosted Process and stops it before requesting driver drain.
Older server binaries without this contract are not deployment inputs.

The Mac output is `dross/target/mac-desktop/`; Deck uses
`dross/target/deck-desktop/`. Each contains `DROSS.EFI`, the bundle, module and
app hash manifests, generated `init.conf`, pinned Mesa provenance and a new
`data-root/`. Runtime gpud, shim, windowd, session, launcher and app modules are
built in the same checkout. The app list is bundled with them. Old persistent
program copies cannot override this cohort.

The complete RAM root carries pinned Mesa/musl, dedicated Dropbear identity,
fonts, spelling, Webb3 CA, Freedoom and optional links to tools. The new data
tree carries files, editable source with Git metadata, private Quake data and,
with `--six`, compiler/Git/language tools. Install the tree only to the confirmed
data volume, separately from building. No script here selects a boot, installs
an image or formats a physical disk. Keep the private image and game data out
of Git and public artifacts.

The full Mac image requires its prepared writable ext4 data volume. A pointer
or driver check without a data volume must use a deliberately bounded fixture,
not the full image's init.conf. Check actual volume capacity before choosing
the optional tools tree. `CARGO_BUILD_JOBS` governs both Cargo and Unix C
sub-builds; all outputs remain under this source's own targets.

SOCKS and direct numeric peer options match the Deck README. Stock Tailscale
is available for manual startup with persistent `/data/var/lib/tailscale`, but
no enrollment or auth key is included. Real server authentication, DNS and
physical GPU/input checks remain separate acceptance gates.

The hardware catalog now contains eleven apps, including separate classic and
wgpu Quake entries. Software profiles expose ten. OSCR3 server, keyboard and
all clients must match. A build/audit is not a physical all-app pass; consult
[STATUS.md](../../STATUS.md) before reusing an older acceptance cohort.

Firmware inputs can be host symlinks. The builder materializes the explicit
firmware bytes at their original guest names and records original/resolved paths,
SHA-256, package/source and licensing in `firmware-manifest.json`. Verify those
regular archive members; do not copy dangling symlinks without their targets.
