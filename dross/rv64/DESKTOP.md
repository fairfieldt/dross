# Native RV64 desktop

The full builder includes a matching OSCR3 catalog, classic QuakeSpasm and a
separate hardware-only Quake wgpu GLES session. Software profiles expose ten
apps; supported hardware profiles expose eleven. Runtime helpers are not extra
apps. Six has editable source but guest Cargo/rust-analyzer support is deferred;
see the separate [Linux tools investigation](TOOLS.md).
See [current boundaries](../STATUS.md) before treating a dated run as release
acceptance. Five already has a native FU740 SPI SD block driver and tested
fsd/ext4 read-write, sync and warm-reset readback through `rv-sd-fs`. Default
desktop storage wiring still selects NVMe; SD desktop integration can reuse
that driver/service protocol. See [SD validation](VALIDATION.md#microsd-read-and-write-2026-11-06).
This does not cover the Deck's different SDHCI controller.

`rv-desktop` boots the tested Cedar scanout, then starts the existing native
`oscar-windowd` compositor and `trash` terminal client as separate RV64
processes. It does not require the Linux personality or userspace Unix server.

```sh
cd dross
./rv64/build.sh rv-desktop
python3 rv64/run.py --program rv-desktop --no-build --machine virt --cpus 4
python3 rv64/run.py --program rv-desktop --no-build --machine sifive_u --cpus 4
python3 rv64/run-unmatched.py target/dross-rv64-rv-desktop.Image \
    --port /dev/cu.usbserial-201201 \
    --log ../results/rv64/cedar-20261105/native-desktop-next.log \
    --live --expect 'rv-desktop: native terminal ready'
```

The hardware runner resets a powered board through JTAG, loads only RAM,
verifies the image and boots it. `--live` closes UART capture after the required
marker and leaves the desktop running. Open the UART at 115200 8N1 to type
ASCII into the terminal; Ctrl-D stops the desktop supervisor. Keyboard escape
sequences are not interpreted by this serial adapter. Physical USB HID input
is supplied by the shared native USB engine; keep devices attached at boot.

The QEMU runs use an 800×600 RAM framebuffer and terminate after acceptance
checks. They do not exercise a physical GPU. On the Unmatched, the display is
the card's EDID-selected surface, 1600×1200 on the tested monitor. With no
monitor, or one whose preferred mode it can't drive, it uses 1024×768 at 60 Hz.
There is no hotplug, so a monitor connected later keeps that mode until a reboot.
First-frame acknowledgement and live serial input are validated on the physical
board.

## With Linux programs

Booted from a module bundle holding `oscar-terminal`, `unixd`, `unix-netd`, `unix-terminal-bridge` and `rootfs.tar`, the
terminal is a shell on the Unix server. With `oscar-launcher`, more `oscar-*` modules and fonts, Super-Space opens the launcher,
which starts them, such as `oscar-term` for another terminal and `oscar-doom`. `rv64/cohort.py desktop` builds that bundle.

A terminal that closes or fails ends only itself. Ctrl-D on the UART stops the system.

With `rv-net` in the bundle, Linux programs and, through the launcher's broker, native ones reach the board's Ethernet. netd
leases its address by DHCP; the DNS server is set by hand, in `etc/resolv.conf` and the `dns-server` module, as netd doesn't yet
use the lease's. On the board, `wget http://example.com/` in the terminal's shell fetched the page, with DNS, through the LAN's
router, on the OpenGL desktop too: `results/rv64-linuxnet-20261106/gl-board/gl2.log`. Without GEM, as on QEMU, Netstack3 has loopback only. Without a physical GPU the supervisor checks itself on QEMU: keys through the seat
run a command in the shell, one terminal closes by Quit, one by its close box and one by failing, and the launcher opens
another terminal and Doom. `results/rv64-linuxprog-20261106/qemu4/desktop-qemu/uart.log`

## Files

With `nvmed` and `fsd` in the bundle, as `rv64/cohort.py` and `rv64/build-desktop.py` provide, the desktop mounts the ext4 on the
NVMe drive at boot and gives programs its `/home` as `files`, through the broker. Notepad and Scrawl save there. `nvmed` polls,
with one command at a time, and `rv-desktop` answers its PCI requests.

Installation is a separate destructive operation, not a prerequisite to repeat
a boot on an existing volume. Do not run the following historical provisioning
recipe against a populated or forensic drive. It replaces the selected first
32 GiB and requires explicit ownership/backup and controller authorization.
Make the fixture on Voyage, not the Mac:

```sh
python3 rv64/make-desktop-fs.py ../results/fixture.ext4 32
DROSS_RV_NVME_MODE=install DROSS_RV_NVME_FIXTURE=../results/fixture.ext4 sh rv64/build.sh rv-nvme
python3 rv64/run-unmatched.py target/dross-rv64-rv-nvme-install.Image --port /dev/cu.usbserial-211201 \
    --log ../results/install.log --expect 'install: programs exited well' --timeout 280
```

Only a filesystem with the UUID in `rv64/make-desktop-fs.py` is mounted, and only drives in `WRITABLE_DRIVES` are written: the
Intel 600p and QEMU's model. With no drive or another filesystem, the desktop comes up and programs run without `files`, so they
can't save.

`rv64/test-desktop-files.py` boots this under QEMU, with Notepad and Scrawl each saving, then after a reboot reopening and saving
a copy, and checks the result with Linux's `debugfs` and `e2fsck`. It covers a clean stop and reboot, not power loss.
The same check passed on the Unmatched with the 600p, keys through the test seat on the CPU compositor:
`results/rv64-desktop-files-20261106/board/`.

## Linux root on NVMe

`rv64/build-desktop.py --nvme-root --test` builds the full cohort with an `nvme-root` module and no `rootfs.tar` module. Populate an owned image on Voyage:

```sh
python3 rv64/make-desktop-fs.py ../results/desktop-root.ext4 1 --root target/rv64-gl/desktop-root.tar
```

This creates a new image and refuses an existing output. It keeps the same UUID and `/home` access as the files-only image. Installation replaces the image's entire range; preserve existing files before an upgrade.

The supervisor starts the native filesystem before Unixd, mounts it at `/`, and checks the required shell, loader, CPython and dynamic test program before starting Linux gpud, the GL compositor or apps. Native framebuffer/PCI preparation still precedes the supervisor callback. A missing drive, wrong UUID or missing required program ends this mode. It has no RAM archive fallback. Native programs still receive `/home` through the existing files service, and networking keeps the existing grants. Shutdown stops the Linux consumers and network, unmounts the Unix root, then stops the filesystem and NVMe driver.

## OpenGL compositor

With gpud and Mesa in a module bundle, the compositor runs on the GPU instead. `rv64/build-gl.sh`
builds the bundle; `MESA` names Mesa's install root and `ROOTFS` a RISC-V musl root.

```sh
MESA=... ROOTFS=... ./rv64/build-gl.sh
python3 rv64/run-unmatched.py target/dross-rv64-rv-desktop.Image --initrd target/rv64-gl/bundle \
    --port /dev/cu.usbserial-211201 --log ../results/TOPIC/boot.log \
    --live --expect 'rv-desktop: native terminal ready'
python3 rv64/run.py --program rv-desktop --no-build --machine virt --cpus 4 --memory 2G \
    --initrd target/rv64-gl/bundle --require 'rv-desktop: compositing through OpenGL'
```

`rv-desktop` prints `compositing through OpenGL`, or says why not and falls back to the CPU compositor.
Under QEMU there is no GPU driver, so `oscar-windowd-gl` runs on Mesa's software rasterizer, copies each
frame to display memory and compares every frame with the CPU renderer. Blended pixels may differ by 1,
because blenders round differently; anything else prints `MISMATCH`.

The window server records a frame and goes on; a thread holds the GL context, replays the frame, waits for
the GPU and flips. A window's pixels are a texture updated only where a present changed them. A client hears
FrameDone when the render thread takes its frame, so it can draw the next one during the composite. A thread reads the seat and writes the pointer to Cedar's hardware
cursor, so a window presenting whole frames can't delay it: at 10 whole 1000x700 frames a second, a cursor
write took 4.5 ms at worst with this thread and 15 ms without (`results/rv64-gpu-20261106/batch/w*.log`).

Unmatched, 7 boots with injected input, clocks 649.89 MHz engine and 499.50 MHz memory: keypress to flip
p50 17 to 34 ms, was 130; window drag 35 to 56 updates per second, was 7.5
(`results/rv64-gpu-20261106/batch/{t1,t2,t3,vseat1,vseat3,wseat1,wseat3}.log`).

A GPU job over the 1.5 s bound means only `frame late`, then `frame done after N ms`. Ten seconds with no ring
progress is `GPU stalled`, which ends the compositor. There is no reset, and `rv-desktop` doesn't recover.

Known limits:

- Some frames take 100 ms or more with no upload to account for them, and which GL call is slow varies.
  gpud's and the preload's call times don't explain them (`batch/w*.log`). They show as the drag rate's spread.
- Historical traces show a hart stopped at a fresh-memory store for seconds,
  with startup later continuing after debug intervention. The cause is unknown.
  Idle harts now wake every 10 ms as a workaround:
  the original report's pooled boot counts are not a controlled comparison. A later
  archive audit found 5 stalled outcomes in 17 watcher runs of image `511300b4`,
  whose exact source/dirty snapshot is unknown. Image prefixes are not commit
  IDs. Later matched no-tick controls did not reproduce the startup stall, so
  no cause or fix is established. See the source/time/denominator audit in
  `results/continuing-work-20261107/GRAPHICS-PROGRESS.md`. The idle-power cost is unmeasured.
- The display mode is read from EDID once, at boot. With the monitor unplugged from a splitter, it follows
  whatever else answers, and a later monitor may show out of range until the next boot.
- No Vulkan: Mesa has no Vulkan driver for this GPU.

## Authority and lifetime

The native GPU implementation is now shared by the `rv-gpu` acceptance payload
and `rv-desktop`. The existing `rv-gpu` image retains its register, ROM, memory
and scanout checks and successful halt. The kernel bootstrap ABI is unchanged.

The compositor receives only a framebuffer memory capability, seat input,
supervisor lifetime and application channels. The terminal receives its window
channel, a one-use first-frame readiness endpoint and read-only fonts, which the
image carries. Neither child receives
PCIe resources, GPU registers, interrupt authority or system control. The
supervisor retains duplication rights while delegating narrower display rights.

Before starting the terminal, the supervisor opens a shared-memory window,
presents two distinct frames, waits for their snapshot acknowledgements, and
checks that each color reaches the framebuffer. The existing window protocol
is reused. RISC-V I/O fences surround the compositor's framebuffer write
batches; x86 emits no new hardware fence instructions.

Both child processes run under one 128 MiB child budget. Closing the lifetime
channel stops the compositor; the terminal observes peer closure and exits.
The supervisor joins both processes, closes their handles, and verifies that
the child budget's charged bytes return to zero. On the board, UART receive
uses a granted wired interrupt and explicit ACK; shutdown disables receive
interrupts before closing the binding and mapping.

The build embeds compact RV64 ELF modules into the RAM-loaded supervisor.
`profile.release.debug=0` applies to these two desktop module builds only;
this keeps debug sections out of the bounded JTAG payload. The ordinary x86
build and the standalone desktop workspace remain unchanged.

## Physical evidence

`results/rv64/cedar-20261105/native-desktop-2.log` records four application harts
and shared-frame/terminal readiness checks. Image SHA-256:
`ea16f0fa5b7a91be04d2035531e99291eff04e1614b0e66ad30319afdb654cf1`,
3,863,232 bytes, U-Boot CRC32 `818d5623`.

`desktop-terminal.png` shows the existing terminal rendering `echo hello` and
its `hello` result after paced UART input. `native-desktop-cleanup.log` records
both child exits, surface/account reclamation and successful system halt.
The first hardware attempt correctly rejected an insufficiently duplicable
framebuffer handle; its failed transcript and remaining UART output are kept.

Both four-hart QEMU desktop suites passed, along with 13 desktop-native host
tests and the x86 native desktop binaries' cross-check. These are functional
acceptance results, not GPU acceleration or throughput measurements.

## HDMI audio service

`rv_audio::service` owns the Cedar HDMI audio function for the desktop's whole
life. It starts after GPU staging and only when the display's CTA block advertises
stereo 48 kHz PCM. Any failure leaves the display running without audio. Clients
get an endpoint from `Service::connect` and send audiod's PLAY/INFO/CLOSE messages.
PLAY moves a Memory handle holding at most one second of stereo 16-bit PCM, with a
deadline at most 2 s away that covers the clip and its drain. One clip plays at a
time, and RUN stops at the end of each, so a stalled owner cannot loop audio.

Ctrl-D stops USB, then audio, then the GPU owner, which restores AFMT and DVI mode.
If HDA stop cannot be proved, the display and DMA backing are retained and the
system halts with failure. UART Ctrl-G plays one 500 ms check clip: 440 Hz left,
660 Hz right, peak at most 256/32768.

## USB boundary

The explicit trusted physical-DMA API and its lifetime/reclamation checks are
described in [DMA.md](DMA.md). Serial input remains available alongside USB.
The shared USB engine now supplies physical keyboard/mouse input on the
Unmatched. See [USB.md](USB.md) for the explicit DMA/MSI backend and limits.

## Confirmed physical input and teardown

The user confirmed "Both work" for USB keyboard typing and mouse movement/click.
`results/rv64/cedar-20261105/usb-desktop-confirmed.png` shows the terminal's
`echo usb` / `usb` result and a moved pointer. UART Ctrl-D then recorded all
four USB observation flags, controller halt with all DMA reclaimed, compositor
and terminal cleanup with zero child-account charge, and successful system halt
in `usb-desktop-confirmed-cleanup.log`. The same RAM image is restored live
in `native-usb-desktop-live-2.log`. No media or persistent firmware was written.
