# 32-bit x86 (i586)

The kernel and native programs for PCs the 64-bit kernel can't run on: one CPU, no APIC, no SSE, a BIOS. The
first such machine is the Sony VAIO PCG-C1MSX, a Transmeta Crusoe TM5800 with 112 MB
([hardware survey](../vaio/HARDWARE.md)).

Rust calls the architecture `x86`; here it is `i586`, after the instruction set the code is built for
(`i586/*.json`: Pentium instructions, no CMOV, no SSE). The kernel's architecture code is `kernel/src/arch/i586/`
and its machine code `kernel/src/platform/pc/`.

## Build and run

```sh
cd dross
./i586/build.sh                                   # target/i586/selftest.kernel and target/i586/selftest.bundle
./i586/run-qemu.sh target/i586/selftest.kernel target/i586/selftest.bundle target/i586/serial.log
```

`build.sh` needs a nightly-capable Rust (it builds `core` and `alloc` for the two targets) and Python 3.
`run-qemu.sh` needs `qemu-system-i386` and KVM, so it runs on an x86_64 Linux machine, never under TCG on the
Mac. It boots the kernel with a Pentium CPU model and 112 MB and exits 0 when init reports that every check
passed: the kernel's own audits (`audit-test`) and the native self-tests (`user/selftest`).

A bundle of other programs, with an `init.conf` to start them, for a driver's test:

```sh
./i586/build.sh bundle NAME path/to/init.conf PACKAGE[=BINARY]... [MODULE=path/to/file]...
```

Each build leaves `NAME.kernel` beside `NAME.bundle`, and they go together: the self-tests' kernel carries the
audits, and a plain bundle's kernel is built without them. (`target/i586/dross` is whichever was built last.)

From a machine with no KVM, `run-remote.sh` copies a build to a directory of the caller's own on one that has it,
boots it there and brings the log back:

```sh
./i586/run-remote.sh HOST DIR selftest target/i586/selftest.serial.log [extra QEMU arguments]
```

A disk image that a BIOS boots, for the machine's hard disk or a USB stick, and the test that boots it in QEMU:

```sh
./i586/disk.py target/i586/disk.img target/i586/selftest.kernel target/i586/selftest.bundle [--data EXT4]
./i586/test-disk.py target/i586/selftest.kernel target/i586/selftest.bundle target/i586/disk-test
```

GRUB's two files for starting Dross from Windows XP's loader (see "On the Sony VAIO"):

```sh
./i586/grub.py g2ldr target/i586/g2ldr        # target/i586/g2ldr/g2ldr and target/i586/g2ldr/g2ldr.mbr
```

All three run on the Linux machine: `disk.py` and `grub.py` need GRUB's `grub-mkimage` (GRUB 2.12), and
`test-disk.py` QEMU with KVM, `sfdisk`, `fsck.fat`, `grub-fstest`, `mkntfs` (ntfs-3g) and wimlib's
`wimcapture` and `wimapply`. Of this tree they need only `i586/*.py` and `tools/pinned.py`, in those two
directories, and a build. `test-disk.py` also boots the XP chain from `g2ldr.mbr` on, on an NTFS disk like the
VAIO's; its description says what it stands in for.

## Native programs

Programs are built for `i586/i586-unknown-none.json`: a Pentium's instructions, with the x87 for floating point.
A C compiler's default for 32-bit x86 is newer than that (Zig's has SSE2 and CMOV), and KVM runs whatever the
host's CPU has, so a wrong instruction would show only on the machine. `check-instructions.py` reads programs,
objects and archives and names every instruction a Pentium lacks:

```sh
./i586/check-instructions.py target/i586-unknown-none/release/fsd
```

One exception: MMX, in functions whose symbol has an `mmx` path component (desktop/core's `pixels::mmx`, the window
server's pixel loops), which run only after CPUID reports MMX. The VAIO's TM5800 has it, and so does QEMU's
`pentium`; SSE's additions to the MMX registers are refused there as anywhere.

Desktop programs build with the catalog's recipes (`desktop/tools/app_catalog.py`, architecture `i586`), which
give cargo the target and its unstable flags and send C through `desktop/tools/cc-native-i586`.

`test-native.py` builds, checks, boots and judges the native programs that need no device, on a machine with KVM
from one without:

```sh
./i586/test-native.py HOST DIR [storage | services | text | ui | network | tls]...
ACCEL=tcg ./i586/test-native.py HOST DIR      # QEMU's own Pentium
```

`storage` is fsd on an ext4 image that ramdiskd serves from a boot module, written and verified across a restart
of fsd. `services` adds powerd, the resource service and the settings service. `text` and `ui` render the text
corpus and the toolkit's scenes on the x87 and compare them with the host's goldens. `network` runs netd
(`netstack3/build-netd.py --arch i586`) and its loopback test. `tls` runs `tls-suites-check` (`desktop/tls`): ring's
known answers, then the apps' TLS client against a rustls server in one process, a handshake and an exchange for each
default cipher suite, key-exchange group and kind of server key, each timed. ring, under rustls, has no assembly and
no SSE2 for this target: its portable C and Rust (`desktop/vendor/ring/PROVENANCE.md`).

Memory a native program takes is pinned, and this machine has 112 MB for everything: a 32-bit program's heap starts
at 256 KiB and doubles, 2 MiB at a time at most (`user/rt/src/heap.rs`), and fsd keeps smaller caches
(`user/fsd/README.md`). `memory-check` (`user/service-check`) logs the free memory at a point of a boot and what
each running program maps, and fails below a floor; the cases above run it. The smallest program holds 1.3 MiB: the
kernel's 1 MiB main stack, its first arena and its image.

## On the Sony VAIO

The VAIO keeps Windows XP and its disk's layout: the MBR, the extended partition's tables and the partition types are
never written, and no volume is formatted. Dross lives on the second partition, D: (partition 5 to Dross: the NTFS
logical drive in the extended partition, which XP had left empty), as two ordinary NTFS files XP makes once:
`D:\dross\boot.img`, the boot slots (a FAT image of `user/boot-slots`'), and `D:\dross\data.img`, the data disk (ext4,
a copy of the one XP-era sessions used on C:). Dross writes only inside their clusters, through filedisk, which is
atad's sole client (`desktop/oscar/platforms/vaio.toml`). XP's loader reaches GRUB through one more line in
`C:\boot.ini` (`C:\g2ldr.mbr="Dross"`, then GRUB's `g2ldr`, then `C:\dross\grub.cfg`, `vaio/xp.py`'s menu), and GRUB
starts the image the slots choose from D: by default; XP is one choice away in both menus.

GRUB opens `boot.img` and the slot's image (`boot.bin`, a tar of the kernel and the bundle) with `loopback` and passes
the slot it loaded on the command line (`dross-boot-slot=boot|trial|previous`), which init gives boot-update and
ali-watchdog. A trial gets one start: GRUB records it in its environment block on C: (`dross_tried`, from the slots'
`dross/trial` marker) and arms the ALi M7101's watchdog (5 minutes) before loading it; boot-update confirms it once
init reports booted OK (`/etc/booted-ok.sh`), and ali-watchdog then stops the watchdog. A trial that never boots OK is
reset by the watchdog, GRUB finds it tried and loads `previous.bin`, and boot-update puts the slots back (the failed
image kept as `failed.bin`). Every start, boot-update writes what the next one loads to `/disk/.dross-boot/slots`.

Once, from XP, over the direct cable through XP's telnet service (see `vaio/xp.py`'s header for the login file):

```sh
cargo xtask build vaio
cargo xtask install vaio        # fetches and checks the build; Dross doesn't answer yet, so it prints the next line
./vaio/xp.py resident BOOT_BIN G2LDR G2LDR_MBR   # D:\dross, GRUB on C:, Dross from D: the default
./vaio/xp.py restart            # XP switches the machine off; the clock's alarm starts it, and GRUB Dross
```

`resident` refuses a D: holding anything but `RECYCLER`, `System Volume Information` and `\dross`, copies
`C:\dross\data.img` to D: (C:'s stays), makes `boot.img` with the build's image in its boot slot, puts GRUB's loader
and menu on C:, and runs `setup`. Each file goes in under a new name and is renamed once whole; run again, it keeps
what D: has. From then on XP is out of the loop: `cargo xtask install vaio` sends the build's `boot.bin` to the running
Dross over SSH (`desktop/tools/ship_boot.py`; boot-update installs it as a trial, SHA-256 checked end to end), `run`
restarts into it and is ready once boot-update has confirmed it (it refuses if the next start wouldn't load the
installed build, and reports a trial that failed with its kernel log), and `stop` restarts into the installed build.

The apps the catalog keeps on the data disk rather than in the bundle (`[platforms.vaio]`'s `disk` programs) go with
their image: `install` sends the build's `disk-programs.tar` first. On the data disk each program is a file named by
its SHA-256 in `/disk/oscar/store`, so images that share a program share its file and only what changed is sent;
`/disk/oscar/images/ID/programs` is one image's list (`NAME SHA256` lines, ID the first 32 hex digits of the list's
own SHA-256), and `boot-images` beside it the `boot.bin` SHA-256s that use it. The image names its ID on the launcher's
line (`%disk-programs`), and the launcher starts the programs its list names, so a trial that fails takes its apps
back with it. After each install only the lists of the slots' two images (the trial and the previous one) stay, with
the store's files they name; the user's files, and the copies an older data.img has in `/disk/oscar/bin/3`, stay as
they are. The data disk is 256 MiB: an install without room for the programs it sends, its `boot.bin` and 16 MiB to
spare first drops the previous image's programs (the install takes that image out of the slots anyway), then, if the
running image has its own list, the `bin/3` copies of its programs, and if that isn't enough sends nothing and says so. A shared toolkit file goes into the same store and
list as `oscar-toolkit.ID`, beside the programs linked against it. A program `tools/ship.py` put in
`/disk/oscar/bin/VERSION` since the image was built still comes first.

Kits for one-off hardware checks still go through XP: `./vaio/xp.py from-dross` has the running Dross restart into XP
once (boot-update writes `dross/other-once` in the slots, GRUB acts on each request once and remembers it in its own
grubenv; a session `run` started ends with that restart, recorded as gone to XP, with no `stop` first), then `./vaio/xp.py boot KERNEL BUNDLE` puts the kit in `C:\dross\kit.kernel` and `kit.bundle`, never where
the desktop or the slots are, and GRUB's one-run entry loads what grubenv's `dross_kernel` and `dross_bundle` name; XP
comes back after the run whatever the default, and `./vaio/xp.py restart` returns to Dross. `./vaio/xp.py
install|uninstall|status` remain for a machine not set up this way (the `vaio-xp` methods of `tools/platform.py`).

G2LDR and G2LDR_MBR are what `./i586/grub.py g2ldr DIR` writes on the Linux machine: `g2ldr.mbr` as the pinned
GRUB package has it, and `g2ldr`, GRUB with every module the menu needs and a configuration that finds
`/dross/grub.cfg` on any partition (`grub.py` describes both). `cargo xtask build vaio` makes them with the rest of the
image (`i586/build-graph.py`, on voyage), and `boot.bin`.

`vaio/test_xp.py` checks the menus and what `resident`, `boot` and `install` send; `vaio/test-once.py` GRUB's one-run
entry on NTFS in QEMU; `vaio/test-resident.py` the whole of it in QEMU on a disk shaped like the VAIO's (install,
trial, confirmation, each image's own disk programs and their way back with it, a failed trial's way back by
boot-update's restart and by the watchdog's, and that nothing outside the three files changed); `never-ok BOOT_BIN` runs the failing trial on the machine itself, from the installed
build's boot.bin).

## What the kernel requires

A 586 with an FPU, a time stamp counter, 4 MiB pages and CMPXCHG8B (`cpu::Features::require`); two 8259
interrupt controllers; an 8254 timer; a Multiboot 1 loader. It uses, when they are there: a CMOS clock, COM1,
VGA text or a 32-bit framebuffer the loader set (see "The screen"), ACPI tables (for power off and reset, and
handed to the ACPI service).

It never uses an APIC, an HPET, PAE, global pages, SYSENTER or SSE, whether or not the CPU has them.

A Transmeta BIOS can hide feature flags from CPUID. The kernel reads them once with nothing hidden, as Linux
does, and puts the BIOS's mask back (`cpu::unhide_features`); if CMPXCHG8B's flag still isn't shown it runs the
instruction to see. Either is in the log (`cpu: the BIOS hides feature flags ...`).

The first megabyte is never allocated, whatever the BIOS's map says of it: the BIOS's own data is there, and
system management code goes on writing to it (USB keyboard emulation keeps its state there).

Power off is ACPI S5, after asking the firmware for power management if no ACPI service has yet. Restart tries
the ACPI reset register, the keyboard controller's reset line, port 0xCF9, and last a fault the CPU cannot
deliver.

A run nobody attends ends as its command line says: `end=halt` halts with the log on the screen, `end=reset`
restarts the machine and `end=cycle` switches it off and on again (each after `end-hold=` seconds, 20 by default).
`restart=cycle` makes every restart the cycle, a shell's reboot and the launcher's Restart too; the VAIO's GRUB
entries give it (`vaio/xp.py`), and `end=cycle` is `end=reset` with it. The cycle sets the battery clock's alarm 10 s ahead and enables it as a wake event (PM1 RTC_EN), then enters ACPI
S4 where the FADT says the alarm wakes the machine from it (its RTC_S4 flag), else S5; if the machine is still
running 3 s later it restarts instead. Where the FADT names day-of-month and month alarm registers (DAY_ALRM,
MON_ALRM) they are set too: the VAIO's BIOS leaves day 13 in its, and an alarm on the time alone never fires. A
cold start is what a warm restart can't give: on the VAIO, after any system has set up the USB devices (XP, or
Dross's usbd), the next warm restart stops in the BIOS at "0211: Keyboard error" until F1 is pressed
(`vaio/HARDWARE.md`, "Restarts").

## Boot

The image is a Multiboot 1 kernel (`kernel/i586.ld`): GRUB's `multiboot` and `module` commands load it from a
disk, QEMU's `-kernel` and `-initrd` in a VM. The one module is a boot bundle in `rv64/pack.py`'s format
(plain or deflated), holding init, its `init.conf`, and the programs it starts.

### From a disk

`i586/disk.py` lays the disk out as `grub-bios-setup` would: GRUB's `boot.img` and the partition table in the
first sector, its core image in the megabyte before the first partition, and a FAT32 partition with
`/boot/grub/grub.cfg`, `/dross/kernel` and `/dross/bundle`. `--data` adds an ext4 volume (`linux/mkroot.py`) as
partition 2. GRUB's code for a BIOS is a pinned Debian package, and `i586/grub.py` links core images from it for
any other way of starting GRUB as well. The tool's own description has the sectors and fields.

The menu has three entries: Dross, Dross on the text console, and the list of modes the video BIOS offers.

### The screen

The kernel draws its log on the VGA text screen, or on a framebuffer the loader set: 32-bit pixels with a byte
for each colour, which is also all the display service's plain scanout takes. The kernel's Multiboot header asks
for text, because that is the one screen every PC has and the one QEMU's `-kernel` leaves. On a disk, `grub.cfg`
replaces the request after `multiboot` has read it (`set gfxpayload=`) with a list, best first: 1280x600 (the
C1MSX's panel), 1024x600, 800x600 and 640x480, all 32-bit. GRUB sets the first one the video BIOS (VBE) offers,
and text mode when it offers none. A header could name only one mode, and GRUB would add `auto` to it, which can
end in a 16-bit mode nothing here draws on.

The text screen has the log from its first byte. A framebuffer is device memory the kernel can map only once it
has its frame allocator, so the log's start is kept until then and drawn first (`platform/pc/framebuffer.rs`); a
kernel that stops earlier leaves a framebuffer black, and the menu's text entry is for that.

QEMU's video BIOS has neither 1280x600 nor 1024x600 on either card (`-vga std`, `-device ati-vga,model=rv100`),
so there the kernel gets 800x600. The C1MSX's own BIOS gives 800x600 too (its first runs, 2026-12-12): neither
of the panel-sized modes in 32-bit colour. The menu's third entry lists all it offers.

### In the kernel

`_start` (`platform/pc/mod.rs`) maps the first 512 MiB twice with 4 MiB pages, at 0 and at 3 GiB, turns paging
on and jumps to the kernel proper, which is linked at 3 GiB + 1 MiB. `pc_boot` then takes the memory map from
the loader, and `boot_cpu` drops the low mapping, write-protects the kernel's text and read-only data, and
starts init with the same bootstrap message as every platform: one `@kind/name` line per handle, then
`key value` lines (`platform pc`, `cpus 1`, `pci-config ports`, the ACPI tables, the loader's framebuffer).

## Address space

| Range | Use |
| --- | --- |
| 0 to 0xC000_0000 | A process (`dross_abi::layout`) |
| 0xC000_0000 + 512 MiB | All RAM, mapped once (the direct map); RAM past 512 MiB is left unused |
| 0xE000_0000 to 0xF000_0000 | Kernel heap |
| 0xF000_0000 to 0xF800_0000 | Kernel stacks, each between unmapped guard pages |
| 0xF800_0000 to 0xFFC0_0000 | Device memory the kernel maps for itself |

Page tables have two levels of 1024 32-bit entries (`arch/i586/paging.rs`); the shared mapping code takes the
shape from `Entry`, `ENTRIES` and `LEVEL_BITS`. Every kernel page table exists from boot (512 KiB of them), so the
kernel quarter of a process's directory is copied once and never changes. No page is non-executable: these
tables have no such bit.

## System calls

`int 0x80`, for native calls and a Linux program's alike.

- Native (EAX has `dross_abi::NATIVE`): EAX is the number and EDX the address of six 64-bit arguments. The
  status returns in EAX and the value in EDX:ECX. Every other register is preserved (`user/rt/src/sys.rs`).
- Linux i386: EBX, ECX, EDX, ESI, EDI and EBP are the arguments and EAX the result, for the process's
  supervisor.

A new thread's entry function is an ordinary C function of one 64-bit argument: the kernel writes the argument
where a caller would have (`arch::ENTRY_ARGUMENT`), on stacks it makes itself. The argument is also in EDX:EAX.

Registers travel to a supervisor as 18 64-bit words in the trap frame's order (`arch::reg`). A thread's pointer
is the base of the segment at selector 0x33 (GDT entry 6, where Linux has its first TLS segment), loaded in GS.

## Interrupts and time

The 8259s' sixteen lines are the `resource/gsi` range, delivered as `IRQ_BIND` notifications. A line can have
several owners, because a PC of this age routes all its PCI devices to one or two lines: a line that fires is
masked, every owner is told, and it opens again when all of them have answered with `IRQ_ACK`
(`platform/pc/irq.rs`). There are no message-signalled interrupts.

A level-triggered line fires again the moment it opens while any device on it still asks: one whose driver has
gone or never came. Before the kernel opens a line it reads the controller's request register, and a line found
still asking 1024 times running is held shut for a millisecond after each further interrupt, until it is once
found quiet. The other devices on the line are served a little late, and the machine keeps running. The log
names the line (`irq: line 9 still asked after its owners answered ...`).

An owner that never answers keeps its line shut for all the others, whose drivers then run on their own timers. The
vitals line names any line shut a second or more with an answer owed, and who owes it (`line 9 shut 59.99 s,
unanswered by acpid (bound at 0.01 s, never answered)`: the process that last answered for the binding, or the one
that bound it), and for each line an answer opened, the longest it was shut before that answer and whose it was
(`line 9 longest shut 0.28 ms (acpid's answer)`). `vaio/line9-qemu.py` runs the VAIO's line 9 in QEMU: the SCI and
both USB controllers on it.

ACPI's event interrupt (the SCI) is a shared, level-triggered one: the kernel makes its line level-triggered at boot
if the BIOS left it an edge, as Linux does. QEMU's BIOS leaves line 9 an edge; the VAIO's has it level already.

The clock is the time stamp counter, measured against the 8254 at boot. The 8254's channel 0 gives the
scheduler its one-shot timer (`platform/pc/pit.rs`).

With nothing to run the CPU halts (`HLT`) until an interrupt. The kernel has no periodic tick: the 8254 counts
only to the next sleeper's deadline, and a deadline further off than one count covers (about 51 ms) takes
several. The vitals line says what woke the CPU (`platform/pc/wakes.rs`): `idle: N wakes/s from halt;
interrupts/s: timer T (stretches S), line L n`, where stretches are the timer's interrupts before a deadline.

On a Transmeta CPU with LongRun the kernel holds its registers (`platform/pc/longrun.rs`, `cpufreq.rs`): at boot it
lets LongRun choose the speed from the whole range with the firmware's leaning, after checking that the time stamp
counter keeps one rate at the slowest speed and the fastest (if not, the speed stays at the top). powerd, holding
`resource/cpu-performance`, moves the window with `CPU_PERFORMANCE` (`dross_abi::cpu_performance`): held at the
fastest speed for 1.5 s after each input or report of sustained drawing from the window server (`activity`), and
otherwise the whole range leaning to performance on the charger and to economy on battery
(`user/powerd/src/cpu_performance.rs`). The log has `longrun:` lines at boot and for a refused window; the vitals line
has the speed, voltage and window, then where the time went since the line before: `at MHz: 867 2.1% (busy 1.9%), ...,
367 95.0% (busy 4.0%); 12 changes; floor held 2.3%, 8 sets` (the share at each speed and of it running, from a look
at the speed each time the idle loop halts; the share under a window with a floor, which is powerd's hold, and the
windows set). On any other CPU none of this runs and `CPU_PERFORMANCE` says NotSupported. `kernel/tools/longrun-check`
checks the register protocol and the residency against a model of the CPU; `vaio/longrun.conf` measures the machine
(`cpu-speed-check`); a kernel built with `longrun-model` (QEMU only) runs LongRun in software for that kit.

## Devices

Drivers are user programs, as everywhere (ARCHITECTURE.md). The kernel keeps ports 0x20-0x21, 0x40-0x43,
0xA0-0xA1 and 0x4D0-0x4D1 (the interrupt controllers and the timer) from `IOPORT_ENABLE`. There is no IOMMU:
a driver that does DMA holds `resource/dma-physical` (`dma coherent-physical`), which gives it pinned memory and
its physical address, as on the HiFive Unmatched.

### PCI

pcid owns PCI here as everywhere, through the configuration ports 0xCF8 and 0xCFC (`user/pcid/src/pc.rs`), and
drivers use it with the same calls (`dross_rt::pci`). What differs from a machine with ECAM and an IOMMU:

- Everything is where the BIOS put it. pcid moves no BAR and routes no interrupt; a BAR the BIOS left unassigned
  is not offered.
- An I/O BAR is a range of ports: `Device::io_bar(n)` gives a `dross_rt::port::Ports`.
- A function's interrupt is the wired line its Interrupt Line register names, if the BIOS made that line
  level-triggered. `Device::enable_msi` returns it (`IrqEvent::is_wired`), and other functions are usually on the
  same line, so a driver gets interrupts that aren't its device's and must answer each one once its own device is
  quiet: `IrqEvent::wait` does, and `IrqEvent::ack` is for a driver with a wait of its own.
- A BIOS may leave a pin it doesn't boot with unrouted (the VAIO's second USB controller after a cold start). The
  ACPI service routes it as the firmware's tables say (`acpi_runtime::links`): the pin's link in the root bridge's
  `_PRT`, put through its `_SRS` on a line its `_PRS` offers that PCI already shares, and the line written into the
  function's Interrupt Line register, before the platform's graph starts the drivers (user/acpid/src/pc.rs).
- An IDE controller in compatibility mode interrupts on ISA lines 14 and 15, not through its pin: its driver
  has those lines and the task-file ports from its `init.conf` line, and asks pcid only for the bus-master BAR.
- A stopped function has bus mastering off and its pin held off the line (PCI 2.3's bit, where it exists);
  memory and port decoding are left as they were.
- pcid never writes register 0x79 of ALi's M1533 bridge, which hangs a Sony C1.

The check for all of this is `pcid-pccheck`, against QEMU's `edu` devices, RTL8139 and IDE controller:

```sh
./i586/build.sh bundle pccheck user/pcid/tests/pc.conf pcid pcid=pcid-pccheck
./i586/run-remote.sh HOST DIR pccheck target/i586/pccheck.serial.log \
    -nic none -device edu,addr=4 -device edu,addr=8 -device rtl8139,addr=5
```

The two `edu` devices are four slots apart so that QEMU routes them to one line; the check leaves one asking to
see the line held.

On a Crusoe the Code Morphing Software keeps the top of installed RAM for itself and leaves it out of the
BIOS's memory map. The kernel refuses that range as device memory and tells pcid where device memory may start
(`device-memory-floor`).

There is no hardware entropy on these CPUs: the bundle carries the seed (`entropy.seed`), and the kernel mixes
in the boot's clock readings so that two boots of one bundle differ.

## Linux programs

The Linux root for this architecture, BusyBox, Dropbear and the Unix personality's test programs, is
`unix/build.py --arch i586` ([unix/README.md](../unix/README.md#32-bit-x86)). Its programs are for a Pentium too:
C through Zig's `x86-linux-musl` with `-mcpu=pentium`, Rust through `i586-unknown-linux-musl`. Staging checks every
one with `check-instructions.py`. The network tools (`linux/nettools/build.py --arch i586`) and Doom
(`DROSS_LINUX_ARCH=i586 desktop/doom/build-musl.sh`) build the same way and check what they build.
