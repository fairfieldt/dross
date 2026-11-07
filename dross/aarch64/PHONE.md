# Touch layout emulator

Run real Oscar apps on QEMU virt with the OnePlus 6T framebuffer and 3× integer scaling. Portrait is 1080 × 2340 physical / 360 × 780 logical; landscape is 2340 × 1080 / 780 × 360. The same runner supports the Deck's 1280 × 800 or 800 × 1280 framebuffer at scale 1. Host-window zoom never changes the guest framebuffer.

From the repository root:

```sh
python3 dross/aarch64/phone.py
python3 dross/aarch64/phone.py --orientation landscape
python3 dross/aarch64/phone.py --device deck
python3 dross/aarch64/phone.py --device deck --orientation portrait
```

The runner builds the kernel, init, virtio driver, compositor, session, system keyboard, launcher, Notepad and a guest input test fixture. It needs QEMU with `virtio-multitouch-device`, Cargo and the `aarch64-unknown-none` / `aarch64-unknown-none-softfloat` Rust targets. macOS uses HVF and Cocoa; AArch64 Linux uses KVM and GTK. `--accel tcg` supports hosts without acceleration. No disk image, Linux userland or network is required.

Notepad opens at startup. Tap an editable field to type. Home switches to the live app list; pull down there, tap Search or press Cmd-Space to open the existing launcher. Selecting a running program activates it. Hide dismisses the keyboard while retaining editor focus; Keys or tapping the field reopens it. Escape dismisses the launcher. Close QEMU to stop. This profile supplies no filesystem, so Notepad's open/save operations are unavailable. See [TOUCH.md](../desktop/TOUCH.md) for the implemented API and remaining design work.

Run the four headless acceptance checks:

```sh
python3 dross/aarch64/phone.py --check --out results/touch-6t-portrait
python3 dross/aarch64/phone.py --no-build --check --orientation landscape --out results/touch-6t-landscape
python3 dross/aarch64/phone.py --no-build --check --device deck --out results/touch-deck-landscape
python3 dross/aarch64/phone.py --no-build --check --device deck --orientation portrait --out results/touch-deck-portrait
```

`--check` uses a real two-field guest fixture, the system keyboard and QMP multitouch events. It checks exact scanout dimensions; UTF-8 typing and a held accent; two-contact Shift; focus transfer while another key is held; secret-field redaction; hide/reopen; Home pull-down search; and starting then activating Notepad without a duplicate process. It exits after saving native-resolution PNG screenshots, serial/stderr logs, init configuration, binary hashes and source metadata. Success writes `PASS`. Output directories must be new or empty. Default evidence goes to a unique `results/` directory; regenerable boot bundles go under `dross/target/phone/`. `--no-build` reuses only this checkout's build outputs.

This is a layout emulator, not Snapdragon or Deck hardware emulation. It provides virtio multitouch, an absolute tablet and physical keyboard events. It does not simulate notch/corner safe areas, panel physical density, sensors, haptics or firmware. Portrait and landscape use separate boots; live rotation is future work. Scaling expands compositor pixels, including text. Verify thumb reach, touch accuracy, physical size and scanout latency on the real devices.

The kernel accepts bounded `dross.display=WIDTHxHEIGHT` in `/chosen/bootargs`; absent/invalid geometry retains the 1280 × 800 default. The runner supplies matching GPU `xres`/`yres`. `%scale=3` affects output and seat transforms once; existing profiles keep scale 1. `%mobile=1` selects full-screen app placement and navigation. The keyboard receives a private bootstrap connection named `client/keyboard` and no display/device authority. No network listeners are opened; QMP uses a private temporary Unix socket.
