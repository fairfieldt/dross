# Motorola 68040 / QEMU Quadra 800

`q800` boots the shared Dross kernel and native init into the Oscar desktop
on QEMU's 800×600 macfb display. Emulated ADB provides keyboard and mouse input.
The shared app catalog ships **Notepad, Scrawl, Every Control, Settings, and
Resource Monitor**. Notepad opens at login. Press **Command+Space** (Super+Space
on a PC keyboard) to open the launcher, type an app name, and press Enter.

## Build and run

The managed target builds and runs on Pinkerton. From `dross/`:

```sh
cargo xtask build q800
cargo xtask install q800   # no-op: the VM boots the built image
cargo xtask run q800
cargo xtask status q800
cargo xtask stop q800
```

`run` waits for the requested commit, the data filesystem, the launcher catalog,
and a presented Notepad window. Open the printed password-protected VNC endpoint. The separate
serial socket is a recovery console (`uname`, `echo`, `sleep`, `check`, `restart`, `shutdown`).
`stop` asks init to drain fsd, stops the SCSI service, and then quits QEMU.
If init cannot confirm shutdown, the keeper leaves QEMU running and reports why.
The session directory keeps the transcript, readiness screenshot, and `audio.wav`.

For live updates, use the command printed by `run` on the host that runs QEMU.
For example:

```sh
python3 desktop/tools/ship.py --host "$HOST_SOCK" --restart q800-input
python3 desktop/tools/ship.py --host "$HOST_SOCK" --restart q800-input --remove
python3 desktop/tools/ship.py --host "$HOST_SOCK" oscar-notepad
```

The last command uploads a build for the next launch of Notepad. The host socket
is local to that QEMU session; uploaded builds are lost at shutdown. Files and
settings persist on the data disk.

To build locally on macOS/arm64, use Rust/Cargo for xtask, Python 3.12+, Xcode,
CMake, Ninja, GNU `m68k-elf-gcc` and binutils, `mkfs.ext4` (e2fsprogs), and QEMU
with the `q800` machine.
The patched compiler uses this exact dated Rust distribution:

```sh
rustup toolchain install nightly-2026-12-12 --profile minimal --component rust-src
# OUT must be a new directory outside target/.
OUT=/tmp/dross-q800
cargo xtask image q800 --out "$OUT"
python3 m68k/test-q800.py "$OUT" --screens /tmp/dross-q800-screens
```

The first build produces the pinned patched LLVM in the checkout's `target/`
and uses it only for that build. See [compiler qualification](SHARED-KERNEL.md)
for the reason and separate allocator test. No Macintosh ROM or Linux guest
is needed. The smoke uses `-display none` and QMP to test the keyboard and
read the framebuffer. The QEMU `-initrd` is a Dross module bundle.

## Persistent data

The keeper creates `state/q800/data.img` under the builder root on first
run (normally `~/.local/state/dross/build/state/q800/data.img` on Pinkerton).
It is a sparse 256 MiB ext4 image attached as SCSI target 0 on the emulated
ESP controller. The keeper never reformats an existing file or opens a host
disk. It holds an exclusive lock for the lifetime of QEMU. Back up the image
only after stopping the VM. Documents live under `/home`; settings have a
separate `/settings` directory. Builds and transient run directories do not
replace the data disk.

## Hardware-only regression

The GNU boot fixture remains a separate **test image**, never the managed target:

```sh
GNU=/tmp/dross-q800-gnu
cargo xtask image q800 --test --out "$GNU"
python3 m68k/test-q800.py "$GNU"
```

It uses `-m 32M -display none`, with `"$GNU/kernel.elf"` and `"$GNU/init.elf"`.
The fixture asserts user-mode privilege faults, supervisor/MMIO isolation, and
read-only text, and rejects malformed ELF before attempting to enter user mode.

## Audio

QEMU's `q800` machine includes the Apple Sound Chip (EASC; `-M q800,easc=off`
selects the original ASC), mapped at `0x50014000` with FIFO A/B, control
registers and the EASC extended registers. The restartable `q800-audio` service
owns that 8 KiB device grant, runs the shared Dross `PROTOCOL_AUDIO` version 2
(`audiod::provider`) through the broker, and registers volume control for
settingsd. Applications use the same `audio-view` and playback client as other
platforms. The chip has no input path: playback only, no microphone or capture
(the Recorder is excluded for that reason).

QEMU's WAV backend is the deterministic capture path on a headless host. The
machine and backend flags are:

```sh
qemu-system-m68k -M q800,audiodev=snd -cpu m68040 -accel tcg -m 128M \
  -audiodev wav,id=snd,path="$RUN/audio.wav" ...
```

The managed `run` session records `audio.wav` this way. For live desktop sound
on a Mac with audio output, replace the WAV backend with
`-audiodev coreaudio,id=snd`. Without an audiodev, QEMU's q800 ASC initialization
fails with "no default audio driver available".

QEMU's WAV header is written at ASC open, but QMP quit leaves its RIFF/data
length fields zero; the PCM follows the 44-byte header to EOF. The capture test
and managed keeper normalize those two fields after QEMU exits. The ASC's native format is stereo
unsigned 8-bit at 22,257 Hz; QEMU resamples it to the backend (44.1 kHz stereo
S16 by default for WAV).

Service stop clears the ASC mode, resets both FIFOs, clears IRQ status and
zeroes hardware volume before exiting; a restart keeps the same device grant
and hands the system volume to the next run. A pure 1 kHz calibration tone and
mid-stream service restart are verified by:

```sh
cargo xtask image q800 --out /tmp/dross-q800-audio -- --audio-test
python3 m68k/test-audio.py /tmp/dross-q800-audio
```

The test starts a hidden 4-second 1 kHz client via the launcher, restarts
`q800-audio` over the serial B hostlink while streaming, checks the client
reconnect (one gap, no failures), and checks the captured WAV contains a 1 kHz
tone both before and after the restart. This proves playback only; there is no
capture capability.

## Scope

Single 68040, soft-float only, no physical Quadra or ROM boot validation.
There is no Unix/Linux userland, networking, Bluetooth, Wi-Fi, or microphone.
Notepad and Scrawl use the shared files provider on the persistent ext4 disk.
Settings are stored on the same disk in a separate private directory.
