# Native RV64 desktop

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

Netstack3 has only loopback here for now. Without a physical GPU the supervisor checks itself on QEMU: keys through the seat
run a command in the shell, one terminal closes by Quit, one by its close box and one by failing, and the launcher opens
another terminal and Doom. `results/rv64-linuxprog-20261106/qemu4/desktop-qemu/uart.log`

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
