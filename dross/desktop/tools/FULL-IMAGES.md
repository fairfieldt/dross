# Full x86 desktop images

`../../deck/build-desktop.py` prepares the LCD Deck image.
`build-mac-desktop.py` uses the same complete runtime/app/data build for the
MacPro6,1: GPU 02:00.0 computes, GPU 06:00.0 displays, Ethernet 0c:00.0.
Enlight uses that profile only after checking its actual PCI identity.

Both entry points require explicit dedicated SSH key files, NIC address and
gateway, a verified source SHA, `--data` and private `--quake-data` containing
`id1/pak0.pak`. For Mac, `--firmware /lib/firmware` supplies
`amdgpu/tahiti_{ce,mc,me,pfp,rlc,smc}.bin` and
`radeon/TAHITI_{ce,mc,mc2,me,pfp,rlc,smc}.bin`. Deck uses its captured
`vangogh_*.bin` directory. No existing desktop root is an input.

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
