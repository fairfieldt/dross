# dross

[Current source and acceptance boundaries](STATUS.md) separates source
capabilities from exact tested cohorts. Full images and hardware checks require
matching platform, service, driver, window protocol and app artifacts.

[Native RV64 bring-up](rv64/README.md) covers QEMU and the hardware-tested HiFive Unmatched handoff.
[AArch64 on QEMU virt](aarch64/README.md) covers the port with virtio devices.
[32-bit x86](i586/README.md) covers the kernel for PCs with no APIC or SSE, first the Sony VAIO PCG-C1MSX.

See [One architecture for every Dross platform](ARCHITECTURE.md) for the platform contract (what the kernel keeps,
how devices are described, the standard device-class interfaces, restart and reconnect), the shared code, each
platform's gaps and the migration plan.

See [Stability plan and validation](STABILITY.md) for the test matrix, failure and
retry checks, evidence format, and remaining milestones.

See [Crash and freeze diagnostics](DIAGNOSTICS.md) for what the log says when a program crashes, the kernel panics
or a CPU stops, where hallow keeps that log, and how to symbolize it.

See [Native program interfaces](API.md) for handles, memory objects, messages,
object-wait subscriptions and deadlines, and [Memory ownership and allocation](MEMORY.md)
for reclamation and allocation budgets.
See [Oscar application API design](API-DESIGN.md) for the proposed public SDK and
service contracts, including process launch and service discovery.
See [Native application stack](APP-STACK.md) for the native programs and Linux adapters.
See [Native networking interfaces](NETWORKING.md) for network capabilities,
TCP connections, readiness events and deadline behavior.
The first [owned Rust SDK](user/rt/README.md) and draft
[bootstrap and directory protocols](protocol/README.md) are implemented, including
a native C interoperability test.

dross is Oscar's Rust kernel. Its Mac Pro 6,1 drivers (`driver/`: gpud for the
D700s, tbd for Thunderbolt, ethd for Ethernet) run as user programs. LCD Deck,
RV64 Unmatched and AArch64 virt profiles share kernel/runtime services with
platform-specific devices. QEMU provides repeatable CPU tests; physical device
checks retain their own exact source and hardware evidence.

Status: dross boots from UEFI, brings up all CPUs and the IOMMU, and runs user programs: processes, threads with
CPU affinity, channels and notifications, memory objects, and handles as capabilities, including device memory, I/O
ports, MSIs and DMA domains. init runs a self-test of all of that at boot, then starts pcid and drivers; a driver
for QEMU's `edu` device checks the whole driver path (BAR, MSI, DMA through the IOMMU, and a blocked DMA), and
usbd drives USB keyboards and mice on an xHCI controller.

dross also runs Linux executables on musl, static or dynamically linked: gpud, tbd and ethd run on it unchanged,
built for `x86_64-unknown-linux-musl`, with gpud-platform choosing its dross backend at run time. Their unit tests
pass on dross, and each driver reaches its device through pcid. gpud and ethd also
run on a physical Mac Pro under dross. Vulkan rendering through gpud has passed
exact-pixel checks there. This does not establish that every driver or graphics
path has been tested on hardware.

| Path | What |
|---|---|
| `boot/` | `dross-boot`, the UEFI loader: loads `\dross.elf` from its own volume, builds the page tables, hands over (`x86_64-unknown-uefi`) |
| `bootinfo/` | The handover between loader and kernel: memory map, RSDP, framebuffer, the page table layout |
| `kernel/` | The kernel (`x86_64-unknown-none`) |
| `acpi/` | Parsers for the static ACPI tables (RSDP, XSDT, MADT, MCFG, HPET, DMAR, FADT, `\_S5`); tested on the Mac Pro 6,1's own tables (`acpi/tests/macpro61`) |
| `pmm/` | The physical frame allocator (a bitmap; contiguous, aligned and below-a-ceiling allocations) |
| `abi/` | The system call interface (numbers, errors, rights, flags) |
| `user/rt/` | `dross-rt`, the Rust runtime and native SDK: system calls, owned handles, entry, heap, threads, synchronization, bootstrap messages |
| `user/init/` | The first process: holds the root resources and starts the rest |
| `user/selftest/` | Checks the kernel from user space at every boot |
| `user/pcid/` | Owns PCI config space; gives drivers their functions (filtered config access, BARs, a DMA domain each, MSIs) |
| `user/rt/src/pci.rs` | The driver side: pcid's protocol and a small platform interface (`Device`, `Mmio`, `DmaSpace`, `IrqEvent`) |
| `../driver/platform/src/dross.rs` | The dross backend of `gpud-platform` (feature `dross`, no `std`): the interface gpud, tbd and ethd use on Linux |
| `user/edutest/` | A driver for QEMU's `edu` test device, written against `gpud-platform` as gpud is: the driver path end to end |
| `linux/python/` | Alpine's CPython under the userspace Unix service, and CPython's own tests as the measure of Linux compatibility |
| `user/python/` | MicroPython as a native program, on the terminal's stream and a directory capability |
| `user/usbd/` | xHCI driver for boot HID, mass storage and CDC-ECM Ethernet, including boot-attached hubs |
| `user/unixd/` | The native Unix service: Linux system calls, ELF loading, descriptors, files, processes and signals |
| `linux/dyntest/` | A dynamically linked C program that dlopens a library: checks the dynamic linking path |
| `linux/posixtest/` | A Rust `std` program that checks the Linux interface (its own workspace: it needs unwinding) |
| `linux/rootfs/` | Files Linux programs see (packed into the `rootfs.tar` module) |
| `linux/*.conf` | What init runs: `qemu-init.conf` for `run-qemu.sh`, `macpro-init.conf` for a first boot on a Mac Pro |

## Building native programs

The [native Rust standard library](toolchain/README.md) can cross-build ordinary
`std` applications for dross. Six can build and run native applications using the existing unixd-hosted
toolchain; native compiler hosting is later work.

Run the platform build scripts from their documented working directory. Cargo
finds configuration relative to its invocation directory, not just a supplied
`--manifest-path`. In particular, builds invoked from `dross/` inherit
[`.cargo/config.toml`](.cargo/config.toml); a standalone fixture outside that tree
does not. Use the relevant platform script/configuration rather than copying
x86 flags to ARM or RV.

Before staging a native ELF, check its target machine, `ET_EXEC` (type 2), absence
of a dynamic interpreter, and entry point inside an executable `PT_LOAD`. Then
require an actual execution marker in a CPU boot. Architecture and absence of
an interpreter alone do not prove the loader accepts it. Unixd Linux programs
are a separate class: dynamic PIE/`ET_DYN` with the matching musl loader is valid.
Retain the source/module hashes with that proof.

Build directories are disposable. Before retiring completed scratch, preserve
images, manifests, failed attempts and logs outside `target/`. Use
[`scripts/retire-scratch.py`](../scripts/retire-scratch.py) in preview mode, inspect
its ownership/retention checks, then use `--delete` only for the reviewed paths.
Never remove an active checkout or another worker's build outputs.

## What the kernel does at boot

1. The loader maps all physical memory (RAM and everything below 4 GiB) at `0xffff800000000000` with 2 MiB
   pages, and the kernel image at `0xffffffff80000000`; it allocates the kernel's stack, a trampoline page
   below 1 MiB and the page tables below 4 GiB, then leaves boot services and jumps.
2. The log goes to COM1 (QEMU) and to the firmware framebuffer (the Mac Pro has no serial port).
3. CPU features (x2APIC and NX are required), the frame bitmap from the UEFI memory map, GDT/TSS with separate
   stacks for double fault, NMI and machine check, an IDT covering all 256 vectors.
4. ACPI: the tables above, checked; the VFCT (VBIOS images) is located for gpud.
5. Time: the HPET as reference, the TSC calibrated against it (median of three 10 ms runs).
6. Interrupts: the 8259s masked, every I/O APIC input masked, the local APIC in x2APIC mode with LINT1 as NMI.
   The APIC timer runs in TSC-deadline mode when the CPU has it (the Mac Pro does), periodic otherwise.
7. SMP: each CPU in the MADT gets INIT and STARTUP IPIs; the trampoline goes from real mode straight to long
   mode on the kernel's page tables. Each CPU loads its own GDT/TSS/IDT and x2APIC, then takes a test IPI.

8. The identity map goes; every process shares the kernel half of the page tables.
9. VT-d: translation on with every device blocked until something attaches it to a DMA domain; reserved
   regions (RMRRs) identity-mapped for their devices first.
10. init starts from the `init` module with a bootstrap message: the other modules and the root resources.

Faults in the kernel print the registers and stop the machine (in QEMU, end the run with a failure); faults in
user mode end the process.

## The kernel's interface

System calls take handles: per-process integers naming kernel objects, each with rights (`abi/src/lib.rs`).

- **Processes and threads.** `SPAWN` loads a static ELF from a memory object and passes one handle (a bootstrap
  channel). Each CPU has its own run queue; idle CPUs can take eligible threads whose time slice ended elsewhere.
  Affinity masks constrain placement and migration. A CPU with nothing to do and no deadlines takes no timer
  interrupts. FPU/SSE/AVX state is saved with XSAVE.
- **Memory objects.** Pinned and zeroed at creation, mapped with `VM_MAP` (read/write/execute) into any number
  of places, and into DMA domains. `MEM_PHYSICAL` makes one from device memory (uncached), only outside RAM.
- **Channels** carry bytes and handles (which move); writes don't block, reads wait with a deadline.
  **Notifications** are 64 bits that signals OR in and a wait takes; a server binds its channels and interrupts
  to one notification and waits there.
- **Event queues** observe object conditions through explicit subscriptions. Each
  subscription reserves room for one event and must be rearmed after delivery.
  **Timers** signal expiration at an absolute monotonic deadline. The contracts
  and examples are in [Native program interfaces](API.md).
- **Resources** are the root capabilities: physical address ranges, I/O ports (loaded into the TSS bitmap when the
  process runs), interrupt vectors (`IRQ_MSI` gives the MSI address/data to program and signals a notification),
  the IOMMU (creating DMA domains, attaching devices) and the system (ending a run). init narrows them with
  `RESOURCE_SUB` before handing them on.

## Build, install and run

From `dross/` in any checkout, for any target in [platforms.toml](platforms.toml):

```bash
cargo xtask build TARGET     # builds this checkout's HEAD commit, with every input it needs
cargo xtask install TARGET   # puts the last build on the machine (a no-op where it boots from RAM)
cargo xtask run TARGET       # boots it under the machine's gpuq lease and returns once it is ready
cargo xtask stop TARGET      # normal shutdown
cargo xtask status           # what each target last built and whether it is running
```

No other arguments are needed. `build` pushes the commit to the target's builder in platforms.toml (voyage; hallow
builds on pinkerton, whose Homebrew LLVM cohort the M2 GPU's Mesa needs) and builds it there in that target's
persistent tree. It builds the browser and its GL provider from this tree, keyed by their
sources so an unchanged browser is reused. It takes every pinned download from the input store first
([tools/pinned.py](tools/pinned.py)), so an upstream mirror dropping an old version can't break a build. A file no
step can build, such as Quake's `pak0.pak`, is pinned by SHA-256 in platforms.toml and kept in that store. `run`
uses the last build and holds the machine's gpuq lease until `stop`. Builds and sessions are recorded under
`~/.local/state/dross/platforms/TARGET/`.

Hallow (the M2 MacBook Air) is driven from pinkerton over its development cable. `run hallow` boots the last build
into RAM through the m1n1 gate and holds it until `stop`, which ends the session and starts the installed image.
`install hallow` checks the build in RAM, installs it on DROSSBOOT from there and starts it; it stays up with no
lease held. Hallow's installed stage 1 is still gate v3, which stays at m1n1 whenever pinkerton is attached, so with
the cable in the installed image starts only through these commands (aarch64/apple/platform_session.py). Both set up
the controller tools (aarch64/apple/host-setup.py) in the checkout's target/ themselves.

The Mac Pro (`indite`) and the Steam Deck (`deck`) build on voyage and keep an installed image beside their own OS
(Debian, SteamOS), which installs it. Their firmware, SSH host key and authorized keys, Quake's data, the pi runtime
and the Deck's boot target are declared inputs in platforms.toml; no build reads a path of voyage's. `install`
takes a gpuq lease of its own and puts the build there: on indite, DROSS.EFI and a GRUB loader under
`/var/lib/dross/indite/` (stability/indite_install.py); on the Deck, the EFI image on the microSD card, from SteamOS,
without creating a boot entry (stability/deck_install.py). `run` boots the installed image once and returns when the
desktop is ready, which for every target means the log shows a frame, the launcher's list and its first app starting,
with no failure (stability/desktop_ready.py); indite also waits for trashcan's model to answer. `stop` returns the
machine to its own OS and releases the lease (stability/mac_installed.py, stability/deck_boot_target.py). A run is
bounded to 20 hours (`--seconds`).

The Sony VAIO PictureBook (`vaio`) builds its i586 image on voyage. On a resident VAIO, `install` sends the
image over the direct cable to Dross and stages it as a trial. `run` restarts into that slot; `stop` restarts into
the installed Dross, not XP. A trial that does not boot OK has a watchdog and a previous slot. The slots and
data disk live in ordinary files on D:, without changing the partition table or formatting the disk. XP remains
available for recovery and one-off hardware kits; those kits use separate files on C:, not the installed desktop.
See [On the Sony VAIO](i586/README.md#on-the-sony-vaio) for first setup, the one-run menu and rollback.

The virtual machines are targets too: `x86-vm` (q35 under KVM on voyage), `aarch64` (QEMU virt under HVF on pinkerton,
built there in hallow's tree), `five-vm` (Five's desktop graph on QEMU virt riscv64, TCG on voyage, never on the
Mac) and `vaio-vm` (the VAIO's graph on QEMU pc, a Pentium with 112 MB, under KVM on voyage). `install` does nothing for them: the build is the image. `run` copies the build to the VM's host and boots it
headless there ([tools/vm_session.py](tools/vm_session.py)), and returns once the launcher has listed exactly the
catalog's apps and started the terminal, with nothing panicked or without its fonts. It prints how to reach the VM: an
SSH line (x86-vm and aarch64; five-vm and vaio-vm have no network card) and a VNC address with its password, both on the host's
127.0.0.1 (through an `ssh -L` tunnel for voyage). The VM stays up until `stop`, which ends it as a shell's `reboot`
would, through powerd (over SSH, or typed into five-vm's and vaio-vm's terminal); QEMU exits at the reset. Each run boots a fresh
copy of the build, data disk included, so files saved in a VM go with its session. The host keeps each session's
records (serial log, READY.json and the screen at readiness, result.json) under its builder root's `runs/`.

`q800` (Motorola 68040 under TCG on Pinkerton) runs the native Oscar desktop with a persistent ext4 SCSI disk and Apple Sound Chip playback.
`run` waits for Notepad's first window and prints the VNC, recovery serial, and live deployment endpoints.
`stop` checks filesystem shutdown before quitting QEMU. See [the Quadra runbook](m68k/README.md) for controls, apps and smoke tests.

If one of these commands can't do something a target needs, fix the command (tools/platform.py, platforms.toml).
Don't work around it with a script.

### The nightly build check

Every target must build every time. [tools/nightly_builds.py](tools/nightly_builds.py) checks that each night: a
launchd job on pinkerton (the controller for every builder) moves its own checkout to `forgejo/main`'s head and runs
`cargo xtask build TARGET` for each target in platforms.toml, one at a time (voyage builds at nice 19 and idle I/O).

```bash
python3 tools/nightly_builds.py install [--branch main] [--at 01:30]   # the launchd job and its checkout
python3 tools/nightly_builds.py run [--branch B] [--target T]           # a check now, of this checkout
python3 tools/nightly_builds.py status                                  # each target's last result
python3 tools/nightly_builds.py uninstall
```

Results are in `~/.local/state/dross/nightly/`: `results.jsonl` (target, pass or fail, commit, minutes, log, build
directory) and `runs/STAMP/` (each target's log, `summary.md`). When a target that passed on its last check fails, the
check says so in `NOTIFY.md` and as a macOS notification on pinkerton. webb3 takes messages only from an agent's task,
so the job can't reach the inbox itself: an agent reading `NOTIFY.md` passes it on. Its builds keep their own
platform state, so `cargo xtask run` still boots your last build; of its own builds, the last two per target keep
their images and older ones only their logs.

## Building images

`cargo xtask build` runs this for you. One command builds a platform's image, from `dross/`, with every step it
needs:

```bash
cargo xtask image PLATFORM --out DIR [OPTIONS] [-- ARGS]
```

| Platform | Builds | Options |
|---|---|---|
| `qemu` | x86 QEMU: `DIR/esp`, for `PREBUILT=1 ./run-qemu.sh` after copying it to `target/esp` | `--init-conf FILE` |
| `q800` | Motorola 68040 QEMU Quadra 800: `DIR/kernel.elf` and `DIR/boot.bundle` ([m68k/README.md](m68k/README.md)) | `--test` builds the GNU hardware-only fixture instead |
| `indite` | Mac Pro desktop, `DIR/DROSS.EFI`: the whole runtime with the pinned Mesa ([FULL-IMAGES.md](desktop/tools/FULL-IMAGES.md)); `--check` for the GPU checks on both D700s; `--check --bench --quake-data DIR` for the benchmark ([RUN-MANIFEST.md](stability/RUN-MANIFEST.md), Mac Pro benchmark) | `-- ` the arguments of `desktop/tools/build-mac-desktop.py` |
| `deck` | Steam Deck desktop, `DIR/DROSS.EFI`, with the same pinned Mesa; `--check --quake-data DIR` for the GPU checks and Quake's timedemo (deck/README.md) | `-- ` the arguments of `deck/build-desktop.py` |
| `five` | HiFive Unmatched desktop, the one desktop graph (`rv64/build-graph.py --platform five`): `DIR/kernel.Image`, `DIR/desktop.bundle`; builds Mesa r600 once per tree | `--quake-data DIR`; `-- ` the arguments of `rv64/build-graph.py` |
| `aarch64` | AArch64 QEMU virt or OnePlus 6T desktop; builds its software Mesa once per tree (`MESA` names another) | `-- ` the arguments of `aarch64/build-desktop.py` |
| `five-vm` | Five's desktop graph on QEMU virt riscv64 (`rv64/build-graph.py --platform five-vm`): `DIR/kernel.Image`, `DIR/desktop.bundle`, `DIR/data.img`, for `rv64/run-graph.py` on an x86_64 host | `--quake-data DIR` |
| `x86-vm` | x86 QEMU desktop (`desktop/oscar/platforms/x86-vm.toml`: q35, Intel IOMMU, e1000, NVMe, xHCI, HDA), `DIR/DROSS.EFI` and `DIR/data.img`; run with `desktop/tools/run-x86-vm.py DIR` on an x86_64 host with KVM (`--check SECONDS` waits for the session) | |
| `hallow` | M2 MacBook Air desktop, `DIR/kernel.Image` and `DIR/desktop.bundle`: always the whole machine and the whole catalog (the GPU, Wi-Fi and Bluetooth, speaker audio, the microphones, the camera, the display service, the browser), with no option to leave a part out; builds Mesa once per tree, fetches the trackpad firmware and the pinned speakersafetyd source once, and builds the speaker safety model (`toolchain/speaker-safety/build-native.py`) | `--quake-data DIR`; `--browser ELF` (default `desktop/browser/target/aarch64/oscar-browser-window`, where `desktop/browser/tools/build.py --arch aarch64` leaves it; every desktop takes it the same way); a missing one stops the build. `--gpu-check` runs `oscar-vkcheck` on the GPU at boot; `--quake-timedemo` makes Quake run `timedemo demo1` when it starts; `-- ` the arguments of `aarch64/apple/desktop.py` (`--hostname NAME` if not hallow, its storage options, `--dcp-settings SETTINGS`, and checks such as `--mic-check [MS]`, `--wifi-check`, `--camera-check`) |

`--source SHA` names the tree's commit where it has no `.git`. `DIR` is new for each build and outside `target/`;
it gets the artifacts, `build.log` and `image.json`, the source and each artifact's SHA-256, which
`stability/run_manifest.py prepare` takes for a hardware run as `HOST:DIR/NAME` or a local path
([RUN-MANIFEST.md](stability/RUN-MANIFEST.md)). A build needs Rust (with the targets in `rust-toolchain` files),
Zig, clang, glslc and, for Mesa, meson, ninja, flex and bison. The steps are the scripts it names in `build.log`.

## Building and running

Needs the Rust targets `x86_64-unknown-uefi` and `x86_64-unknown-none`, Zig for fsd's freestanding lwext4 build,
and, for `run-qemu.sh`, QEMU with OVMF
(Homebrew's `qemu` has both).

```bash
cargo test -p acpi-tables -p pmm        # host tests, including the Mac Pro tables
./build.sh                              # target/esp: EFI/BOOT/BOOTX64.EFI, dross.elf, modules/
./run-qemu.sh                           # SMP=24 MEM=8G by default; PROFILE=release for an optimized build
```

`run-qemu.sh` boots a q35 machine shaped like the Mac Pro (Ivy Bridge CPU, 12 cores x 2 threads, an Intel
IOMMU with interrupt remapping) plus QEMU's `edu` device and an xHCI controller with a full-speed keyboard and
a high-speed mouse. Once usbd reports its devices ready, the script types "ab", moves the mouse and clicks
through QEMU's monitor. It exits 0 when init reports that every check passed (usbd saw the input) and the kernel
logged the IOMMU fault for the edu driver's deliberate DMA to an unmapped address. The log is in
`target/qemu.log`. Measured on QEMU 11.1
(TCG on an arm64 Mac): the API foundation audit build passes 75 native and 28 POSIX
checks with one CPU, and 80 native and 28 POSIX checks with four CPUs. The default
kernel audit build also passes 80 native and 28 POSIX checks with four CPUs.
The Unix audit build also passes 80 native and 28 POSIX checks on a physical
Mac Pro 6,1 with 24 logical CPUs, including the native Rust and C service clients.
Timings under TCG reflect
the emulator and the host's timer coalescing; use hardware runs for latency work.

Under TCG on macOS the host coalesces QEMU's timer wakeups: 1 kHz APIC timer ticks arrive 2-18 ms apart and the
missed ones are dropped. The timer check is therefore strict (count within 10%, no early tick) only on hardware;
in a VM it checks that ticks arrive. TCG has no TSC-deadline timer, so QEMU runs the periodic path.

## Linux programs

A process started with `SPAWN_LINUX` gets Linux's system call numbers; its native dross calls still work with
`NATIVE` set in the number (`dross-rt` sets it, so gpud-platform's dross backend works inside a Linux program).
The kernel forwards Linux calls to the native `unixd` service (`user/unixd/`).
The service owns the following compatibility behavior and uses generic kernel
capabilities for memory, threads, execution contexts and process control:

- programs: static, static-PIE, and dynamically linked ones (their PT_INTERP, musl's dynamic linker
  `/lib/ld-musl-x86_64.so.1`, is loaded beside them and started with the auxiliary vector it needs);
- memory: anonymous and memfd mappings, files mapped by copying them (private, or shared read-only), `munmap`
  and `mprotect` of any range (mappings split), reservations, `membarrier`;
- threads: `clone` for threads, futexes (waking the oldest waiters), TLS (the FS base is part of a thread's
  state), clear-tid on exit; `sched_setaffinity` and `sched_getaffinity` enforce and report inherited CPU masks,
  and `getcpu` reports the thread's current CPU;
- files: a read-only tree from the `rootfs.tar` module, the ACPI tables in `/sys/firmware/acpi/tables` (gpud
  reads the VFCT there), `/dev/null`, `/dev/zero`, `/dev/urandom`, stdout and stderr into the kernel log;
- Unix sockets (stream, datagram, seqpacket) with `SCM_RIGHTS`, pipes, memfd, eventfd, poll;
- time, sleeping, `getrandom` (RDRAND);
- an fd for a dross handle (`HANDLE_FD`): a notification polls readable while bits are pending (tbd polls its
  interrupts with sockets), a memory object can be mapped (tbd hands its NHI's BAR to clients that way).

Not there: fork and exec, signal delivery (handlers are accepted; an abort ends the process), epoll, file
writes, and networking: ethd's and tbd's TAP interfaces need a network stack inside dross, so ethd can't run its
`run` mode and tbd runs streams only (`--net none`). (The `unix` kernel feature adds these, with a userspace TCP/IP stack
behind sockets, and epoll: `unix/README.md`.)

```bash
./build-linux.sh        # target/linux: posixtest, gpud, tbd, ethd, test-*, dyntest and rootfs.tar
./run-qemu.sh           # now also runs the unit tests, posixtest, the drivers' probes and dyntest (linux/qemu-init.conf)
```

`build-linux.sh` builds static musl executables with `rust-lld` and Rust's own musl, gpud's Linux C with
`zig cc`, and dyntest and its library with zig against musl's dynamic linker, which it takes from Alpine's
minirootfs (downloaded once into `target/alpine`, checked by SHA-256); `FIRMWARE=DIR` adds `DIR` as
`/lib/firmware` (gpud's `init` and `serve` need Tahiti's microcode there, from linux-firmware).

## On a Mac Pro

dross runs on a Mac Pro 6,1 (E5-1650 v2, 6 cores x 2 threads, 48 GiB). Measured there (release build, booted once
with `grub-reboot` from Linux's GRUB, which chainloads the loader on the EFI system partition):

- "boot ok" 390 ms after the loader: 12 of 12 CPUs, each CPU's 1 ms TSC-deadline timer fires after 1000 us, the
  TSCs agree within 300 cycles, VT-d on with the USB controllers' reserved region identity-mapped;
- the self-test's 15 checks pass; 10 ms deadlines take 10.00 ms on every CPU; preemption shares a CPU evenly;
- the drivers' 42 unit tests pass as Linux programs;
- gpud's read-only probe passes on both D700s through pcid (config space, BARs, each card's VBIOS from the VFCT,
  memory controller registers, DMA buffers in the GPU's IOMMU domain); tbd's probe passes on a Thunderbolt
  controller; usbd brings up the Fresco Logic FL1100;
- `gpud init` brings both D700s up under dross as under VFIO: memory controller and GART through the IOMMU, the
  CP, RLC and SMC microcode (Tahiti's files from linux-firmware in the rootfs, `FIRMWARE=` in build-linux.sh), SI
  power management, and ring and IB tests on all five rings (gfx, two compute, two SDMA; IB tests 22-24 us, fence
  interrupts as dross notifications), 670 ms per card; `gpud dma-smoke` passes on both (the DMA engine writes VRAM
  and host memory, through the AGP aperture and the IOMMU, and its writes to unmapped addresses are stopped);
- `ethd serve` drives the BCM57762 for Oscar's network stack over a channel (OETH, `dross/unix/ethernet`): from
  the stack's side, an ARP request goes out and the gateway's reply comes back through it (0.6 ms);
- ethd sends the kernel log to the LAN (`ethd netlog`, below); at the end `reboot` resets back into Linux;
- with the `unix` kernel feature (`unix/README.md`), Oscar's Unix userland runs on the real network: ethd serve,
  Netstack3 netd and Dropbear. The service supports both native capability clients
  and the existing Linux socket adapter. Throughput measurements from the previous
  stack do not describe this implementation; see `netstack3/VALIDATION.md`.

Channel messages between threads on two CPUs: 2.7 us one way to a thread blocked in the kernel on a halted CPU
(p50; p99 2.8 us), 1.4 us to one spinning on non-blocking reads, round trips 5.6 us (p99 6.4 us, max 6.7 us over
1000). An earlier mean of 116 us was another thread busy on the same CPU (ethd bringing its link up) costing whole
time slices; new threads now go to the CPU with the fewest threads.

Without a serial console, the log comes over the network: ethd's `netlog` mode reads `/dev/kmsg` (dross's log
from boot) and sends each line as a UDP datagram to the netconsole port, and `driver/ethd/netlog-listen.py` on
another machine prints them. `init.conf` starts it before anything else: `start ethd netlog 0000:0c:00.0 --ip
ADDR --to RECEIVER --to-mac MAC` (macOS drops broadcasts from 0.0.0.0, so give real addresses). On hardware a
panic, a fatal kernel fault or init.conf's `reboot` resets the machine after 1 s (the FADT reset register), a
Linux program's `reboot(2)` or `kill(1, SIGTERM)` (BusyBox `reboot`, e.g. over SSH) after 300 ms, each unmounting the disks first, and pcid clears the C600 LPC bridge's
"stay off after power loss" bit during PCI startup so the Mac Pro comes back when AC returns.

What init runs comes from `init.conf`: `start PROG ARGS` (a Linux program) and `native PROG ARGS` (a dross
program) run before the self-test, up to the first `wait`; `channel NAME` makes a channel whose ends go to
programs as `@NAME=HANDLE` (a NAME that isn't a channel passes a duplicate of init's own handle, such as
`module/trash` or `display`); `netservice NAME` registers one end of a channel as the kernel's network service
(`unix` kernels) and hands the other to the stack; `mount NAME PATH` puts the read-only filesystem served at the
other end of channel NAME at PATH (`unix` kernels); `%KEY=VALUE` passes a value, `%KEY=$NAME` one of init's (the
kernel's `display-width` and so on); a `native usbd` line replaces the usbd init starts by itself; then, in order, `wait CHANNEL
[MS]` (init's end of the channel gets a message, e.g. netd's `ready`), the remaining `start` lines, `check PROG
CODE ARGS`, `native-check PROG CODE ARGS`, `sleep MS` and `reboot`.
Use `@!NAME=HANDLE` to transfer one bootstrap handle without duplicating it. This consumes NAME and all
aliases of its slot before sending. A failed launch closes the owned move; the source cannot be retried.
It does not consult named channels. `@NAME=HANDLE` and retained `@+NAME=HANDLE` keep their duplicate behavior.
Init's `resource/system` and `resource/ioport` slots, including alternate names for those slots, cannot be moved.
`native-check` starts a native program, waits for its exit code and supplies only
the capabilities named on that line; it does not add a PCI connection.
`check-timeout MS` sets the deadline for subsequent `check` and `native-check`
commands (default ten minutes, maximum 25 hours). A timed-out check fails the boot.

Some of this has fixed capacities: a `channel NAME S` has S + 1 ends, each process's
bootstrap is one message (64 handles, 64 KiB), and the `broker` seed holds 32 entries
with views of at most 16 rules. `user/init/tools/init_conf_check.py` checks a
configuration against them, reading the limits from the source; `cargo xtask image`,
`build.sh` and every bundle packed by `rv64/pack.py` run it, so a graph that would run
out fails the build. The broker's provider table has no fixed size, and a provider it
refuses (out of memory, an endpoint it can't bind) is logged and fails the boot in init.

### Oscar's desktop

The desktop (`desktop/`: a window server, toolkit, Trash shell and terminal) runs on the firmware framebuffer.
The kernel hands init the framebuffer as `display` with its geometry; while a program has it mapped, the log
stays off the screen (a panic or a reset still draws). usbd is the seat. With the `unix` kernel and the staged
userland (`unix/stage-hw.py`), the terminal runs BusyBox's shell on a PTY through `unix-terminal-bridge`:

```
channel seat
channel term
native usbd @seat=seat %width=$display-width %height=$display-height
start unix-terminal-bridge @term=terminal %columns=82 %rows=24
native oscar-session @module/oscar-windowd=module/oscar-windowd @module/oscar-terminal=module/oscar-terminal @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf @module/NotoSansMono-Regular.ttf=file/NotoSansMono-Regular.ttf @display=display @seat=input @term=terminal %app=terminal %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
```

(82 by 24 cells is the terminal's default 760 by 500 window.) On the Mac Pro it draws on the 1600 by 1200
framebuffer, and a keyboard and mouse on the rear ports work. usbd used to switch a port's power off when it
reset it (its mask of the port bits to keep lacked port power; QEMU's controller ignores that bit).

### Disks

usbd drives one USB mass storage device through bulk-only transport and serves READ, WRITE and FLUSH on its
`block` channel, with a shared 1 MiB DMA window. fsd runs lwext4 outside the kernel and selects the first Linux
filesystem GPT partition (or `%partition=N`), else the whole disk. Mounts default to read-only. Add `%writable=1`
to fsd's bootstrap to enable supported journaled ext4 writes, which survive power loss, with shared file mappings.
Writable reads use bounded range requests; read-only model/library access retains shared snapshots with a bounded
kernel cache. Filesystem features, persistence rules, supported operations and current limits are in
[fsd/README](user/fsd/README.md).

```
channel disk
mount root /disk
native usbd @disk=block
native fsd @disk=block @root=service
```

The root can be on the disk too:

```
channel disk
channel rootup
native usbd @disk=block
native fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=$boot-epoch
root rootfs rootup 30000
start /bin/busybox sh /etc/rc
```

`root NAME READY [MS]` moves `/` to the filesystem server once it reports on channel READY. The kernel keeps `/dev`,
`/proc`, `/sys` and `/run`, whatever the disk has under those names; everything else, including what `rootfs.tar`
provided, comes from the disk. On a writable disk that includes `/tmp`, which is emptied at each boot; a read-only disk
leaves `/tmp` in memory, 8 MiB a file. If the server doesn't report within MS (30 s by default), the boot stays
on `rootfs.tar`, without which only the kernel's directories exist, and checks are marked failed. Only what reaches
the disk has to be a boot module (init, pcid, usbd, fsd), since a program name starting with `/` is a file on the
root, for `start` and `native`, and `@/PATH=NAME` hands a program a file on the root as memory. `include PATH` runs
more lines from a file on the root; what they start has no PCI. Without a `root` line nothing changes: QEMU tests and native-only images boot as they did.

`linux/mkroot.py IMAGE MIB SOURCE...` makes a root image from directories and tar files, for example
`linux/mkroot.py target/root.img 2048 target/linux/rootfs.tar`. It works on regular files only; its help says how to
put the image on a partition from Linux. `%epoch=$boot-epoch` gives fsd the clock for file times, from the RTC.

`linux/disk-test.sh` checks read-only access in QEMU; `linux/disk-write-test.sh` checks writes and persistence
across two boots of the same disposable USB image. The earlier read-only implementation was measured on the
Mac Pro, from a SanDisk Extreme Pro on the FL1100's SuperSpeed port, formatted on Linux: the listings, a 50 MB file's hash, and a
7 GB GGUF (6652 MiB in 22.6 s, 308 MB/s, its SHA-256 as on Linux).

### Vulkan

`gpud serve` runs under dross on both D700s, and Alpine's musl builds of the Vulkan loader and Mesa's RADV (from
an Alpine root on the ext4 disk) reach them through `libgpud_drm.so`, as on Linux: `vulkaninfo` lists both GPUs
(RADV TAHITI, Mesa 26.1.6). Run with `LD_LIBRARY_PATH` naming the Alpine root's `lib` and `usr/lib`,
`VK_DRIVER_FILES` an ICD file whose `library_path` is relative to it and `LD_PRELOAD` the shim (built for musl
with `zig cc -target x86_64-linux-musl -shared`). gpud serves the channels its bootstrap message names `client`,
and a program reaches it through one named `gpu` in its own: `start gpud serve ADDRESS @NAME=client` and
`@NAME=gpu` on the program's line, through an init.conf `channel NAME`. A program that reads its bootstrap
message with dross_rt has the shim find the channel there; one that doesn't (trashcan, the Vulkan checks) runs
with `GPUD_CHANNEL=bootstrap`, and the shim reads the message itself. A parent with a `gpu` channel gives each
program it starts a connection of its own (`dross_rt::protocol::gpu::connections`). Each host buffer is a
Memory object of its own, which the client maps through its handle. What it took: memory objects behind an
address for DMA (`VM_MEMORY`); `open` and `stat` of `/proc/self/fd/N`; one inode per open file in `fstat`, the
same through every descriptor (the shim finds its device's file by it); and copies between memory objects page
by page and kernel buffers sized by programs allocated fallibly (mapping LLVM's 182 MB library asked the 64 MiB
heap for all of it).

### trashcan on Oscar

trashcan itself runs on dross: built for musl in an Alpine container (Alpine's Rust and shaderc), from the ext4
disk, with Vulkan as above. It needs timeline semaphores, which libgpud_drm.so doesn't give the kernel driver
(no timeline syncobjs): Mesa 25 emulates them, Mesa 26 (Alpine 3.24) no longer does, so the Vulkan stack is
Alpine 3.22's (Mesa 25.1.9). Measured on the Mac Pro: Qwen3.5-9B with its MTP draft on both D700s, 42.7 tok/s
decode (46 on Linux), and `trashcan serve` with the Responses API on port 8000, started from init.conf.

`oscar-chat` (also `ocsar-chat`) talks to it from Oscar's shell, and `oscar-chat-gui`, a native program, is the
desktop's chat window (`desktop/chat`). They reach the server on the same machine through netd's loopback interface:
127.0.0.0/8 and the machine's own address route through Netstack3's loopback
device. Receive shutdown and send shutdown are separate operations, so a server
can stop reading a request and still send its response.

```
channel chatwin
channel chatnet
native unix-netd ... @chatnet=native/connect
native oscar-chat-gui @chatwin=window @chatnet=network %server=127.0.0.1:8000
native oscar-session ... @chatwin=client/chat
```

### Network boot

A test machine boots the newest build over the network, so a deploy is a build and a reset:

```bash
./build-linux.sh && INIT_CONF=YOUR.conf PROFILE=release NETBOOT=1 ./build.sh   # target/netboot/dross.efi
./netboot.sh dross     # publish the completed image; linux selects the normal default
# An isolated, already tested image can be published directly:
./netboot.sh dross target/my-test/BOOTX64.EFI
```

`stage-image.py` can package an already tested ESP into an isolated loader and
SHA-256 manifest. Supply `--esp`, `--init-conf`, `--rootfs` and `--out`; add test
programs with `--module NAME=FILE`. It leaves the live network-boot tree intact.
Publish its `BOOTX64.EFI` with `netboot.sh` when the image is ready.

`NETBOOT=1` builds the loader with the kernel and modules (stripped, 18 MB) built in, since a network boot has no
volume to read them from; `NETBOOT=1 ./run-qemu.sh` boots it from an otherwise empty volume. Serve
`target/netboot/` over HTTP and let the machine's GRUB (2.12) fetch `boot.cfg` at every boot, from
`/boot/grub/custom.cfg`:

```
if [ -z "${boot_once}" ]; then          # not after grub-reboot
    insmod efinet
    insmod http
    insmod chain
    net_ls_cards
    net_bootp                           # configure the firmware's network cards
    sleep 1
    net_add_dns ROUTER                  # DHCP gave GRUB no DNS server
    set dross_server=SERVER:PORT
    source (http,${dross_server})/boot.cfg
fi
```

`netboot.sh dross` copies the completed loader to a path named by its SHA-256 hash,
then atomically publishes `boot.cfg` pointing to it. An optional image argument
selects a separate tested build. A boot cannot fetch a half-written replacement.
`netboot.sh linux` atomically empties the configuration; without the server the
machine boots its normal default. On the Mac
Pro (Apple's firmware gives GRUB the BCM57762 through SNP), GRUB fetches the image in a second; from `reboot -f`
to dross's "boot ok" takes 59 s, most of it the firmware.

Linux is not part of the normal iteration loop. Keep SSH running in the dross
test configuration and omit its `reboot` line to inspect completed checks. Upload
and run changed applications over SSH. Close GPU clients before restarting their
driver so its fence and buffer retirement can finish. For a kernel change,
publish the new image on the host, then run `reboot -f` from dross. GRUB loads the
published image directly. Select `linux` before a reboot when recovery or an
independent disk check is needed.

Without the server, copy `target/esp/dross.elf` and `target/esp/modules/` to the root of the EFI system partition
and the loader to `EFI/dross/BOOTX64.EFI`, add a GRUB entry that chainloads it and `grub-reboot` into it.

Bugs only the hardware showed, now fixed: an AP's local APIC ignores unmasking LVT entries while it is software
disabled (its timer never fired, so timed waits hung); new threads started with MXCSR 0 (every floating-point
exception unmasked: gpud's tests died of a SIMD exception); pcid protected the largest possible MSI capability and
so refused the BCM57762's MISC_HOST_CTRL right after it; the dross DMA backend never reused device addresses; the
IOMMU's page tables lacked the snoop bit, so the GPU's no-snoop writes (its AGP aperture) went around the CPU caches
and the CPU kept reading stale data. Open: writes the IOMMU blocks log no fault on the real unit (they do in QEMU).

## The Mac Pro 6,1, as dross sees it

From the 12-core model's ACPI tables (`acpi/tests/macpro61`) and Linux on the same machine:

- 24 CPUs, x2APIC IDs 0-11 and 16-27; two I/O APICs (GSIs 0-23 and 24-47); LINT1 is NMI on every CPU.
- One VT-d unit for all devices, 46-bit DMA, **no interrupt remapping**: the unit reports it (ECAP 0xf020de: IR,
  EIM, QI), but the DMAR table's INTR_REMAP flag is clear and it lists no IOAPIC, so Linux and dross both leave it
  off. A device that can DMA can also write MSIs; the kernel refuses DMA mappings over the MSI window and never
  takes an interrupt on vectors 16-31 for an exception. One reserved region (RMRR) for the USB controllers at
  00:1a.0 and 00:1d.0.
- ECAM at 0xe0000000 for buses 0-255; HPET at 0xfed00000; reset by writing 6 to I/O port 0xcf9; soft-off
  is SLP_TYP 7.
- The TCO watchdog can't be used: the firmware locks its NO_REBOOT bit (Linux: "unable to reset NO_REBOOT
  flag, device disabled by hardware/BIOS").
- The Apple SSD's AHCI controller runs on legacy INTx under Linux (IRQ 16), not MSI.

## Where it is going

The kernel keeps only what needs ring 0 or is global to the machine; everything with a device behind it is a
server.

- **Kernel**: CPUs, physical memory (pinned, contiguous, 2 MiB pages), address spaces, threads and a scheduler
  that pins and can leave cores tickless for busy polling, IPC and shared memory, interrupts delivered as
  notifications, timers, the IOMMU's page tables (DMA safety depends on knowing when memory is freed; one GPU's
  BAR must be mappable for the other), capabilities for MMIO and I/O port ranges, a few MSRs (thermal status,
  P-states), reset and power-off, the log.
- **Servers**: init (holds capabilities, restarts servers), pcid (enumeration, config space with the MSI
  capability and command register filtered, bus resets, AER), gpud, tbd, the Ethernet driver with a TCP/IP
  stack, the SMC (fans: it must set full speed before any GPU work), storage (AHCI, read-only model store), and
  the engine with RADV on a POSIX layer.
- **Data paths** (Thunderbolt streams, GPU submission and fences) run through shared-memory rings mapped into
  the engine, busy-polled on dedicated cores; the servers own setup, teardown and recovery.

usbd traverses boot-attached hubs, including nested routes and transaction-translator ancestry. QEMU keyboard
and mouse checks pass behind two nested full-speed hubs; high-speed/SuperSpeed hub code needs physical
acceptance. Hub hotplug and general HID report descriptors are not supported. On the Mac Pro the rear ports are on a Fresco Logic FL1100
(1b73:1100, MSI); low-speed devices and the FL1100's quirks are untested.

`gpud-platform` builds without `std` now (its VFIO backend and mock need the `std` feature, which stays the
default) and has a dross backend. What it doesn't do yet: resets (pcid has none), the expansion ROM, mapping
memory by address into a DMA domain (`map_external`; peer BARs will come from pcid as memory objects), and
counting interrupts (a notification reports one however often it fired).

Networking now uses the userspace [Netstack3 service](netstack3/README.md).
ThunderboltIP integration remains separate work.
