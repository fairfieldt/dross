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
sequences and USB input are not implemented by this serial adapter.

The QEMU runs use an 800×600 RAM framebuffer and terminate after acceptance
checks. They do not exercise a physical GPU. On the Unmatched, the display is
the card's EDID-selected 1600×1200 surface. First-frame acknowledgement and
live serial input are validated on the physical board.

## Authority and lifetime

The native GPU implementation is now shared by the `rv-gpu` acceptance payload
and `rv-desktop`. The existing `rv-gpu` image retains its register, ROM, memory
and scanout checks and successful halt. The kernel bootstrap ABI is unchanged.

The compositor receives only a framebuffer memory capability, seat input,
supervisor lifetime and application channels. The terminal receives its window
channel and a one-use first-frame readiness endpoint. Neither child receives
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

The stock board DTB marks its PCIe root `dma-coherent`. SiFive's FU740 manual
v1p2, section 24.1, describes PCIe I/O coherence into the shared L2 cache.
That does not provide DMA address isolation: FU740 has no IOMMU backend here,
and `DMA_DOMAIN_CREATE` still returns NotFound. xHCI remains halted, with no
new host DMA enabled. USB work needs an explicitly trusted physical-DMA path,
retained buffer lifetimes through controller quiescence, and PCIe interrupt
routing. None of those properties is supplied by a volatile access or fence.
