# AArch64 on QEMU virt

dross on QEMU's `virt` machine: native programs, Linux programs through `unixd`, and a virtio disk, network, display and
input through `virtiod`. QEMU loads the kernel directly, with no firmware. There's no physical board.

Native Apple Silicon work starts with the [M2 Air setup](apple/README.md).
The host tools and inventory are validated; native dross boot acceptance is pending.

## Build and run

For persistent phone-layout desktop or the smaller disk-free input checks, use
the [6T QEMU profiles](PHONE.md). Both use native framebuffer dimensions and 3x
UI scaling. This is emulation, not physical Snapdragon support acceptance.

Needs Rust's `aarch64-unknown-none`, `aarch64-unknown-none-softfloat` and `aarch64-unknown-linux-musl` targets,
`aarch64-unknown-none` on the toolchain in `netstack3/rust-toolchain.toml`, Zig, QEMU, and e2fsprogs for disk images.

```sh
cd dross
python3 aarch64/run.py                     # kernel and native acceptance
python3 unix/build.py --arch aarch64       # the Unix userland
python3 aarch64/unix.py                    # Unix probe: 73 checks, with SSH over loopback
python3 aarch64/personality.py             # native controller suite
./aarch64/build.sh virtio
python3 aarch64/test-virtio.py             # disk, network, desktop
python3 aarch64/python.py probe.py         # CPython, on a root on the virtio disk
```

The runners use HVF on a Mac and KVM on an arm64 Linux host. `aarch64/run.py --accel tcg --cpu cortex-a72` covers a CPU
without PAN that needs its data cache cleaned for instruction fetch, which an M3 doesn't.
`aarch64/run.py --overflow-test [fresh|boot|far|irq]` overflows a kernel stack instead, and requires the kernel to
report `kernel stack overflow`: a fresh guarded stack, the boot CPU's own, a jump past the guard page with a store
there, or a jump 1 MiB away and a timer interrupt.

### Interactive desktop

Build in a clean checkout with the prerequisites above, then copy the output directory to an ARM64 machine with QEMU:

```sh
DROSS_LINUX_ARCH=aarch64 sh desktop/gpu/build-mesa-rv64.sh /path/to/mesa
export MESA=/path/to/mesa QUAKE_DATA=/path/to/id1
python3 aarch64/build-desktop.py --out /path/to/desktop --source-sha "$(git rev-parse HEAD)"
python3 aarch64/run-desktop.py /path/to/desktop
```

`QUAKE_DATA` holds your existing `pak0.pak`. The builder fetches the pinned Freedoom data itself. Mesa's cross-build
also needs Ninja, flex, bison, llvm-strip and Python venv support, as its script documents.

The VM uses four CPUs, 4 GiB RAM, hardware virtualization, a 1280×800 software display, and a persistent 1 GiB ext4
data disk. Rebuilding preserves an existing `data.img`. Terminal opens first; Super-Space opens the launcher for
the ten-app software catalog (including Notepad, Scrawl, Six, Every Control,
Oscar, webb3, Python, Doom and classic Quake). On macOS, Option is the guest's Super key: Option-Space opens the launcher
and Option-S saves. Ctrl-Option-G grabs or releases input. Files saved through the apps live in `/disk/home` from the terminal. Run `sync`
before closing QEMU. The root archive is temporary; keep your files on `/disk`.

Outbound networking uses QEMU user networking with no incoming forwards. No audio device is connected. This is
the software compositor; Quake uses Mesa softpipe on the CPU, without Radeon acceleration. The regular desktop does not include Git, Cargo or rust-analyzer.
`--profile 6t` adds Git and the [on-disk development tools](TOOLS.md), with
separate Cargo build/run and Six language-server acceptance gates. The hardware-only
Quake wgpu entry is omitted. `manifest.json` identifies the source and immutable artifact hashes, checked at startup;
`serial.log` contains the guest's source marker. QMP and monitor sockets stay local to the output directory.

File access goes through the service broker, giving each app start a fresh connection. Webb3 opens its Settings
without a device key; add your server (for example, `https://webb3.tdf.sh`) and key there.
Its preferences and drafts use the persistent data disk.

The builder also includes pinned ARM Tailscale and starts its userspace daemon.
It remains logged out until explicitly enrolled. `/var/lib/tailscale` points to
`/disk/.tailscale`, mode 0700, outside the GUI apps' `/home` file grant. The
launcher passes the local SOCKS proxy `127.0.0.1:1055`; native Webb3 sends its
server name through that proxy without a DNS grant. No auth key is packaged.
Choose the node's enrollment, tags and access policy before connecting it to a
real tailnet. Startup checks and disk-path persistence passed two private ARM
TCG boots; enrolled identity persistence and real-server access remain unproven:
`results/continuing-work-20261107/arm-state-check/`.

Quake uses its existing `r_scale 2` setting: a 320×200 3D view within its 640×400 window. On hallow's M2, two full
timedemos each measured 14.2 fps, versus 6.9/7.1 fps at full resolution. Evidence: `results/continuing-work-20261107/hallow-games/`.

### ABI checks

For the ABI checks, build the fixtures with `linux/a64-signal-test.sh` and `linux/unix-regression-tests.sh`, then:

```sh
printf 'check linux-abi 0\ncheck a64-signal 0\ncheck vm-reuse 0\ncheck ram-sparse 0\nreboot\n' > target/a64-checks.conf
python3 aarch64/unix.py --conf target/a64-checks.conf \
  --module linux-abi=unix/target/aarch64/esp/modules/linux-abi \
  --module a64-signal=target/linux-abi/a64-signal \
  --module vm-reuse=target/linux-abi/vm-reuse-aarch64 \
  --module ram-sparse=target/linux-abi/ram-sparse-aarch64
```

The native acceptance program is the shared `user/rv-smoke`, which keeps its name.

## What the kernel takes from the device tree

The kernel doesn't assume QEMU `virt`, so that it can boot on the OnePlus 6T. Firmware can enter it at EL1 or EL2, at any
4 KiB-aligned load address, with the tree anywhere in RAM.

| It reads | For |
| --- | --- |
| `/memory` nodes and `/reserved-memory` | The direct map. `no-map` regions stay out of it, and a phone can reset if they are read. |
| `/chosen/stdout-path`, with options or an alias | The UART: PL011, or Qualcomm GENI only with `console=ttyMSM0` in bootargs, since firmware may leave its clock off. |
| A `simple-framebuffer` node, with `reg` or `memory-region` | A second console, and the only one on a phone with its case closed. |
| `/chosen/rng-seed` | The random generator. Under 32 bytes, the kernel stops: `kaslr-seed` is too short to seed from. |
| `/psci` `method` | `hvc` or `smc`. With no method, CPUs other than the first stay off and the kernel can't reset. |

Only `linux,dummy-virt` powers off when it finishes. Elsewhere, the result stays on screen for 30 s, then it resets. A CPU
firmware refuses is logged and left out.

`aarch64/test-layouts.py`, which needs `aarch64/build.sh virtio`, boots stock QEMU in these shapes, including the phone's memory map, CPU numbering and framebuffer.
The kernel's `audit-test` feature checks each `no-map` page is untranslated, since QEMU won't fault on reading one. With
`--tcg`, on a Linux host, it runs on `cortex-a72`, and tests that use `-kernel` get a GIC with two security states, as the
phone's has.

## Starting the devices

The kernel gives init the transports as `resource/virtio` and `resource/virtio-irq`, the DMA grant as
`resource/dma-physical`, and their location as `virtio-base`, `virtio-count` and `virtio-irq`. With a GPU present it also
gives `display` and the `display-*` values a firmware framebuffer has, plus `display-phys`. `virtiod` serves what it is
given channels for:

```
channel disk
channel ethernet
channel seat
native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq @resource/dma-physical=resource/dma @disk=disk @ethernet=ethernet @seat=seat @display=display %base=$virtio-base %count=$virtio-count %irq=$virtio-irq %display-phys=$display-phys %width=$display-width %height=$display-height %stride=$display-stride
native fsd @disk=block @root=service %writable=1
```

`@disk` speaks usbd's block protocol, `@ethernet` OETH, and `@seat` the desktop's input packets, so `fsd`, `unix-netd` and
`oscar-session` start as they do on x86.

QEMU needs the modern virtio interface, and the devices:

```sh
qemu-system-aarch64 -machine virt,gic-version=3 -accel hvf -cpu host -smp 4 -m 2G \
  -global virtio-mmio.force-legacy=false \
  -kernel target/dross-aarch64.Image -initrd MODULES -nographic \
  -drive if=none,id=disk,format=raw,file=DISK -device virtio-blk-device,drive=disk \
  -netdev user,id=net -device virtio-net-device,netdev=net \
  -device virtio-gpu-device -device virtio-keyboard-device -device virtio-tablet-device
```

`rv64/pack.py` makes `MODULES`. `aarch64/guest.py` shows a whole boot.

## How it is put together

- **Boot.** A Linux-format Image, linked at `0xffffffff80200000` and relocatable to any 4 KiB-aligned physical load
  address. Firmware enters at EL1 or EL2 with the device tree's address in x0; EL2 entry configures EL1 and drops to it.
  GIC system registers are accessed only when the CPU advertises that interface. `/chosen/rng-seed` seeds the
  kernel's generator. These entry mechanisms still require a supported interrupt controller to run the kernel.
- **Memory.** 48-bit addresses and 4 KiB pages. User space is TTBR0, below `USER_TOP`, as on x86; the kernel is TTBR1.
  `DIRECT_MAP` covers the RAM window. Device registers have a second alias with device attributes, the first GiB of
  physical addresses at `0xffff808000000000`. `mem/address_space.rs` is shared with RV64; `arch/aarch64/paging.rs` has the
  table format. All user translations use ASID 0 and are invalidated when a CPU changes space. TLB invalidation broadcasts,
  so it takes no interrupts. A leaf changing to another translation is invalidated in between, as the architecture requires.
- **Registers and traps.** `REGISTER_WORDS` is x0-x30, sp, pc, pstate and TPIDR_EL0. The kernel is soft-float, so traps
  leave FP alone and FP state switches with threads, as on x86. Fatal kernel exceptions report from a per-CPU stack.
- **Interrupts and time.** GICv3, with sources named by INTID. The kernel masks a source when it delivers it, and
  `IRQ_ACK` unmasks it. Scheduling uses SGIs and the virtual timer. PSCI starts CPUs and powers off. QEMU exits zero
  either way, so the runners look for `aarch64: shutdown (success)`.
- **Devices.** `user/virtiod` speaks virtio 1.x over MMIO on wired interrupts. QEMU's transports share 4 KiB pages, so one
  process owns them all. There's no IOMMU: `virtiod` is trusted with coherent physical DMA under the same grant as RV64's
  drivers, which provides no device isolation.

## Limits

- QEMU `virt` only. Up to 32 CPUs, and RAM within its window below 256 GiB.
- virtio-mmio only: no virtio-pci, no MSI, no pcid. One disk and one network device are served; more are ignored.
- The display defaults to 1280x800; `dross.display=WIDTHxHEIGHT` in the kernel command line selects a bounded framebuffer geometry. It is copied to the device at 30 Hz, however little changed.
- `AT_HWCAP` reports FP and ASIMD only. No SVE or SME state is saved, and neither is enabled.
- Zig 0.14.1's `__clear_cache` omits the barrier after `ic ivau`, and on an M3 under HVF that runs stale code. Programs that
  generate code should use the full sequence: see `linux/a64-signal-test.c`.

## Results

See [VALIDATION.md](VALIDATION.md) for dated port evidence and
[STATUS.md](../STATUS.md) for profile-specific acceptance limits. A successful
build is not an all-app pass on every layout or a physical-phone result.
