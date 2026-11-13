# Persistent full desktop

Build the full 6T profile on the Linux build host:

```sh
DROSS_SOURCE_SHA=FULL_COMMIT_SHA DROSS_BUILD_SHA=FULL_COMMIT_SHA \
MESA=/path/to/aarch64-mesa QUAKE_DATA=/path/to/id1 \
  python3 dross/aarch64/build-desktop.py --profile 6t --orientation portrait \
  --source-sha FULL_COMMIT_SHA --out /storage/results/6t-FULL_COMMIT_SHA
```

Copy the finished artifact directory to the runtime volume. Keep `data.img`: it holds saved files across VM restarts. Run on an ARM64 Mac or Linux host:

```sh
python3 dross/aarch64/phone.py --desktop /path/to/6t-FULL_COMMIT_SHA
```

This profile includes all ten desktop apps, the system keyboard, Home/search, fonts, dictionary, terminal, game data, trusted TLS and a 4 GiB writable disk. Save in `/disk/home`; Six opens the packaged source in `/disk/home/src`. The source tree is editable. This `--profile 6t` build includes Git and prepares the pinned on-disk Rust/Cargo/analyzer closure, unlike the regular desktop profile; see [tools and execution gates](TOOLS.md). Packaging is not proof of a successful build or language-server diagnostic. Build landscape separately with `--orientation landscape`; rotation is selected at boot. Each run retains separate serial/command evidence. No real Tailscale enrollment is performed by the builder.

This is QEMU virt with CPU-rendered desktop/QuakeSpasm. It omits the
hardware-only wgpu game. The profile supports ten apps; that is a packaging
claim by itself. Source `b5ad7b59` portrait HVF checks drew all ten apps and
passed a small Cargo build/run, Six build and analyzer error/correction cycle.
Source `db99fec3` portrait HVF checks
covered Notepad save, Six/Git, held-key Quake movement and five exact persisted
files after host quit/reopen. They did not prove guest-clean/power-loss recovery,
all ten apps or landscape. Separate cohorts verified the Doom window-fit and
RAM-node quota fixes. These results do not establish guest-clean shutdown or
physical-phone support; see [current scope](../STATUS.md).

# Touch layout emulator

Run real Oscar apps on QEMU virt with the OnePlus 6T framebuffer and 3× integer scaling. Portrait is 1080 × 2340 physical / 360 × 780 logical; landscape is 2340 × 1080 / 780 × 360. `--device 6` is the OnePlus 6: 1080 × 2280 / 360 × 760. The same runner supports the Deck's 1280 × 800 or 800 × 1280 framebuffer at scale 1. Host-window zoom never changes the guest framebuffer.

From the repository root:

```sh
python3 dross/aarch64/phone.py
python3 dross/aarch64/phone.py --device 6
python3 dross/aarch64/phone.py --orientation landscape
python3 dross/aarch64/phone.py --device deck
python3 dross/aarch64/phone.py --device deck --orientation portrait
```

The runner builds the kernel, init, virtio driver, compositor, session, system keyboard, launcher, a guest input test fixture, and the native programs of the one program table (`desktop/tools/ship.py`: Notepad, Six, Scrawl, Oscar, Lichess, webb3 and Every Control), as every image with no root to ship to carries them. Those that want a disk or a network start without one here. It needs QEMU with `virtio-multitouch-device`, Cargo and the `aarch64-unknown-none` / `aarch64-unknown-none-softfloat` Rust targets. macOS uses HVF and Cocoa; AArch64 Linux uses KVM and GTK. `--accel tcg` supports hosts without acceleration. It needs this checkout's Unix side for the root archive (`python3 dross/unix/build.py --arch aarch64`); no disk image or network is required.

It opens on Home, with an icon for each program; tap one to start it. The status bar shows the time, and a fixed Wi-Fi signal and battery level, since this machine has neither. Tap an editable field to type. Home's Running tab lists the live windows; pull down on Home, tap Search or press Cmd-Space to open the existing launcher. Selecting a running program activates it. Hide dismisses the keyboard while retaining editor focus; Keys or tapping the field reopens it. Escape dismisses the launcher. Close QEMU to stop. The machine has the Unix server and a 96 MiB disk in memory (`ramdiskd`), formatted at each boot and mounted at `/disk`, with `/home` for files and `/oscar` for shipped programs, as on a desktop's root disk; nothing on it outlasts the run. See [TOUCH.md](../desktop/TOUCH.md) for the implemented API and remaining design work.

Run the five headless acceptance checks:

```sh
python3 dross/aarch64/phone.py --check --out results/touch-6t-portrait
python3 dross/aarch64/phone.py --no-build --check --device 6 --out results/touch-6-portrait
python3 dross/aarch64/phone.py --no-build --check --orientation landscape --out results/touch-6t-landscape
python3 dross/aarch64/phone.py --no-build --check --device deck --out results/touch-deck-landscape
python3 dross/aarch64/phone.py --no-build --check --device deck --orientation portrait --out results/touch-deck-portrait
```

`--check` uses a real two-field guest fixture, the system keyboard and QMP multitouch events. It checks exact scanout dimensions; UTF-8 typing and a held accent; two-contact Shift; focus transfer while another key is held; secret-field redaction; hide/reopen; Home's Running tab and pull-down search; starting then activating Notepad without a duplicate process; and starting a program from its Home icon once. Every Control is left out of the check's boot image and installed on the disk 12 s after boot with `tools/ship.py`'s own commands; the check compares the bytes that arrived, waits for Home to show the program and starts it from there. It then starts GPS against the scripted receiver. Then three short boots share a 64 MiB file behind virtio-blk, as a phone's own storage outlasts a restart, each ended by one of the phone's restarts: init's `reboot` (what `usb_console.py --restart` asks for) and `reboot` from a shell (as over SSH). Both have the Unix server unmount the disk through fsd first; the check requires `vfs: /disk unmounted`, an ext4 superblock left clean with nothing to replay, files written without a sync read back on the next boot, and no second format. A machine cut off instead leaves the superblock dirty, which the check refuses. It exits after saving native-resolution PNG screenshots, serial/stderr logs, init configuration, binary hashes and source metadata. Success writes `PASS`. Output directories must be new or empty. Default evidence goes to a unique `results/` directory; regenerable boot bundles go under `dross/target/phone/`. `--no-build` reuses only this checkout's build outputs.

This is a layout emulator, not Snapdragon or Deck hardware emulation. It provides virtio multitouch, an absolute tablet and physical keyboard events. The scanout is a rectangle: in portrait the phones get an estimated camera cutout as `%cutout`, and each `NAME-panel.png` is that screenshot with the cutout and rounded corners drawn over it, which the guest never sees. It does not simulate panel physical density, sensors, haptics or firmware. Portrait and landscape use separate boots; live rotation is unsupported. Scaling expands compositor pixels, including text. Verify thumb reach, touch accuracy, physical size and scanout latency on the real devices.

The kernel accepts bounded `dross.display=WIDTHxHEIGHT` in `/chosen/bootargs`; absent/invalid geometry retains the 1280 × 800 default. The runner supplies matching GPU `xres`/`yres`. `%scale=3` affects output and seat transforms once; existing profiles keep scale 1. `%mobile=1` selects full-screen app placement and navigation. The keyboard receives a private bootstrap connection named `client/keyboard` and no display/device authority. No network listeners are opened; QMP uses a private temporary Unix socket.

The interactive `run-desktop.py` launcher supplies fresh host wall time for each
boot; see [`BOOT-TIME.md`](../rv64/BOOT-TIME.md). This does not change the clock
policy of the separate finite layout-acceptance runner.
