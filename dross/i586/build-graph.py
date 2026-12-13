#!/usr/bin/env python3
"""The Sony VAIO PCG-C1MSX's desktop from the one desktop graph (desktop/tools/desktop_graph.py): the 32-bit kernel and
one boot bundle (rv64/pack.py's format) holding user/init with the platform's driver and service lines from
desktop/oscar/platforms/PLATFORM.toml, the desktop, and the catalog's apps for `vaio`. --platform vaio is the machine's
(vaio/xp.py puts it on C: beside Windows XP); --platform vaio-vm is the same graph in QEMU's pc machine (i586/run-vm.py
boots it), and also gets the disk a BIOS boots.

Every program is built for i586/i586-unknown-none.json (i586/README.md) and the image is refused if one holds an
instruction a Pentium lacks (i586/check-instructions.py), the kernel included. The machine has 112 MB for everything,
the bundle included, which stays in memory for the whole session: the builder refuses a bundle over its share of the
budget in desktop/oscar/platforms/vaio.toml.

The Linux layer is unix/build.py --arch i586's: unixd's i386 personality, netstack3's unix-netd and the root (BusyBox,
Dropbear, musl's loader), to which desktop_graph.linux_root adds the desktop's own Linux programs and the catalog's
tools, every one checked for a Pentium's instructions here as unix/stage.py checks its own.

Writes OUT: kernel (Multiboot), desktop.bundle, init.conf, apps.conf, data.img (the data volume's first contents: the
apps' data and the programs the catalog keeps on the disk) and manifest.json; for vaio-vm also disk.img (i586/disk.py:
GRUB, the kernel and the bundle on a FAT32 boot partition, data.img as partition 2), for vaio boot.bin, g2ldr and
g2ldr.mbr: the image for the VAIO's boot slots (a tar of the kernel and the bundle, which GRUB opens with `loopback`:
BOOT_IMAGE), and GRUB as Windows XP's loader starts it, from C: (i586/grub.py). Both need GRUB's grub-mkimage, so these targets build
on a Linux builder.

--camera-fake, for vaio-vm and for tests only, adds vaio-vm.toml's [features.camera-fake]: camera-fake's test pattern as
the camera (desktop/photobooth/test-vm.py). No target passes it."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'i586'), str(ROOT / 'rv64'), str(ROOT / 'desktop/tools'), str(ROOT / 'unix')]
from pack import pack  # noqa: E402
import app_catalog  # noqa: E402
import desktop_graph  # noqa: E402
import ship  # noqa: E402
from architecture import ARCHITECTURES  # noqa: E402

ARCH = 'i586'
CATALOG = 'vaio'
# The kernel never touches the x87; programs do (i586/build.sh).
KERNEL_TARGET = 'i586-unknown-none-softfloat'
NATIVE = ROOT / 'target' / app_catalog.NATIVE_TARGET[ARCH] / 'release'
DESKTOP = ROOT / 'desktop/target' / app_catalog.NATIVE_TARGET[ARCH] / 'release'
# unix/build.py --arch i586's staged image: unixd, unix-netd and the base of the Linux root.
UNIX_STAGE = ROOT / 'unix/target' / ARCH / 'esp/modules'
# The drivers and services each platform's lines start, built here: (cargo package, features, binary). pcid is the PCI
# root init starts by itself when the image carries it.
SYSTEM = [('init', '', 'init'), ('dross-serviced', '', 'serviced'), ('pcid', '', 'pcid'), ('powerd', '', 'powerd'),
          ('fsd', '', 'fsd')]
# The drivers the port's lanes are writing, one place each: a lane's merge adds its program here and its line to
# desktop/oscar/platforms/vaio.toml and vaio-vm.toml.
DRIVERS = {
    'vaio-vm': [
        # usbd's OHCI engine on the two controllers' keyboard and mouse, one run each.
        ('usbd', '', 'usbd'),
        # The PS/2 keyboard and mouse.
        ('i8042d', '', 'i8042d'),
        # The primary master on QEMU's PIIX.
        ('atad', '', 'atad'),
        # The paged files of the boot slots' image, on the primary slave.
        ('boot-slots', 'native', 'boot-image'),
        # ACPI on QEMU's pc: the SCI and the power button.
        ('acpid', '', 'acpid'),
        # QEMU's RV100 at the panel's 1280x600, in place of the firmware framebuffer, as on the machine.
        ('radeond', '', 'radeond'),
        # The VAIO's audio service, which finds no ALi M5451 here and says so.
        ('audiod', 'native', 'audiod'),
        # Bluetooth: btd over usbd's HCI link, and acpid's BTQ1/BTS1 where QEMU has no SPIC.
        ('btd', '', 'btd'),
        ('btd', '', 'bluetooth-switch-fake'),
    ],
    'vaio': [
        # usbd's OHCI engine on the ALi M5237s: keyboard, mouse and the AX88179's Ethernet.
        ('usbd', '', 'usbd'),
        # The keyboard and stick.
        ('i8042d', '', 'i8042d'),
        # The ALi M5229's primary master, programmed I/O, for filedisk alone.
        ('atad', '', 'atad'),
        # D:'s two files over atad's blocks: the data disk, D:\dross\data.img, and the boot slots, D:\dross\boot.img.
        ('filedisk', 'native', 'filedisk'),
        # The boot slots (user/boot-slots): installs a staged image as a trial, confirms it once it has booted OK, and
        # puts the slots back after a trial that failed.
        ('boot-slots', 'native', 'boot-update'),
        # The booted image's paged files (the fonts the bundle doesn't hold), through filedisk's view of the slots.
        ('boot-slots', 'native', 'boot-image'),
        # The ALi M7101's watchdog, which GRUB arms for a trial: stopped once boot-update confirms the trial.
        ('ali-watchdog', 'native', 'ali-watchdog'),
        # ACPI: the EC, battery, lid, power button, backlight and Sony's SPIC.
        ('acpid', '', 'acpid'),
        # The real Motion Eye on this machine; its pinned firmware is read at run time, not redistributed.
        ('mb86393', '', 'mb86393d'),
        # The Mobility Radeon M6 and the panel, in place of the firmware framebuffer.
        ('radeond', '', 'radeond'),
        # The ALi M5451 and its AC'97 codec: `audio`, `microphone` and the volume.
        ('audiod', 'native', 'audiod'),
        # Bluetooth: the shared host and control service over usbd's HCI link, powered through acpid's SPIC.
        ('btd', '', 'btd'),
    ],
}
DESKTOP_PROGRAMS = [('oscar-desktop-native', 'native', 'oscar-session'), ('oscar-desktop-native', 'native', 'oscar-windowd'),
                    ('oscar-launcher', 'native', 'oscar-launcher'),
                    # The test injector (vaio/perf), root's through /dev/seat-inject.
                    ('oscar-desktop-native', 'native', 'oscar-seat-inject')]
# Feature groups of the platform's file that only tests enable, and the programs their lines start.
TEST_FEATURES = {'camera-fake': [('oscar-camera', 'native', 'camera-fake')]}
# The fonts the image carries: every font in the tree, but not the two CJK faces desktop/fonts/fetch.sh downloads
# (16 MB each), which alone would be more than a quarter of the machine's memory.
FONTS = [path for path in ship.FONTS if path.parent.name != 'cjk']
# Platforms whose graph runs boot-image (dross_rt::protocol::boot_image): their boot.bin carries every font but these
# as `paged/fonts/NAME` members past the two GRUB loads, read from the disk as they are touched, and the bundle only
# these, which the desktop draws from its start and which stay if boot-image can't serve.
PAGED_PLATFORMS = {'vaio', 'vaio-vm'}
RESIDENT_FONTS = {'NotoSans-Regular.ttf', 'NotoSans-Bold.ttf', 'NotoSansMono-Regular.ttf', 'NotoSansMono-Bold.ttf'}
FONTS_MODULE, RESOURCES_MODULE = 'fonts.pack', 'resources.pack'
# The bundle's share of the 112 MB (desktop/oscar/platforms/vaio.toml, "Memory"), its programs' text and read-only data
# and the fonts included, which run from it rather than from copies.
BUNDLE_BUDGET = 40 << 20
PAGE = 4096
# Where the image's data volume and the VM's disk get their sizes: the boot partition is disk.py's own.
DATA_MIB = 256
# The VAIO's boot image, what a boot slot holds (D:\dross\boot.img's dross/boot.bin; vaio/xp.py's grub.cfg): a POSIX
# tar of these two, which GRUB's `tar` module reads through `loopback`. Its bytes depend on theirs alone.
BOOT_IMAGE = ('kernel', 'bundle')


def boot_image(path, kernel, bundle, paged=()):
    """The VAIO's boot.bin: KERNEL and BUNDLE as BOOT_IMAGE's two members of a ustar archive, then each of `paged`
    (paths) as `paged/fonts/NAME`, which GRUB never reads and boot-image serves; owned by nobody, dated 1970, so the
    same build makes the same bytes."""
    members = [*zip(BOOT_IMAGE, (kernel, bundle)), *((f'paged/fonts/{Path(p).name}', p) for p in paged)]
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as archive:
        for name, source in members:
            data = Path(source).read_bytes()
            member = tarfile.TarInfo(name)
            member.size, member.mode, member.mtime = len(data), 0o644, 0
            archive.addfile(member, io.BytesIO(data))


def slots_volume(path, boot_bin):
    """vaio-vm's boot slots: a FAT32 volume holding dross/boot.bin, as the VAIO's D:\\dross\\boot.img does, which
    run-vm.py gives the VM as its second disk."""
    import disk
    data = Path(boot_bin).read_bytes()
    sectors = max(64 * disk.MIB, -(-(len(data) + 16 * disk.MIB) // disk.MIB) * disk.MIB) // disk.SECTOR
    volume = disk.fat32({'dross/boot.bin': data}, sectors, 0, b'DROSS SLOTS')
    with open(path, 'wb') as out:
        out.write(volume)
        out.truncate(sectors * disk.SECTOR)


# The programs the platform keeps on its data disk, per image (the launcher's `disk-programs`): each in a store by its
# SHA-256, so images that share a program share its file, and a list per image naming them. A shared toolkit goes in the
# same store and list, beside the programs linked against it.
DISK_PROGRAMS = 'disk-programs.tar'
STORE, IMAGES = 'oscar/store', 'oscar/images'


def disk_programs(programs):
    """{NAME: bytes} as the data disk keeps them: the image's id (the list's SHA-256, 32 hex digits: the same programs,
    the same id, whichever build made them) and {path on the data disk: bytes}, the store's files and the list
    IMAGES/ID/programs (`NAME SHA256` lines, sorted)."""
    digests = {name: hashlib.sha256(data).hexdigest() for name, data in programs.items()}
    listing = ''.join(f'{name} {digests[name]}\n' for name in sorted(programs)).encode()
    image = hashlib.sha256(listing).hexdigest()[:32]
    files = {f'{STORE}/{digests[name]}': data for name, data in programs.items()}
    files[f'{IMAGES}/{image}/programs'] = listing
    return image, files


def first_disk_programs(image, files, boot_sha256):
    """The disk programs (disk_programs' IMAGE and FILES) as a new data.img holds them: with the list naming BOOT_SHA256
    as the image that uses it (boot-images, as an install writes it), so that the first install keeps them for going
    back to that image."""
    return {**files, f'{IMAGES}/{image}/boot-images': f'{boot_sha256}\n'.encode()}


def write_tar(path, files):
    """FILES ({path: bytes}) as a ustar archive, owned by nobody and dated 1970, in path order: the same files, the same
    bytes."""
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as archive:
        for name in sorted(files):
            member = tarfile.TarInfo(name)
            member.size, member.mode, member.mtime = len(files[name]), 0o644, 0
            archive.addfile(member, io.BytesIO(files[name]))


def run(command, **kwargs):
    subprocess.run([str(word) for word in command], cwd=ROOT, check=True, **kwargs)


def cargo(package, features, binary, desktop=False):
    command = ['cargo', 'build', '--locked', '--release', *app_catalog.native_target(ARCH), '-p', package, '--bin', binary]
    if desktop:
        command[2:2] = ['--manifest-path', 'desktop/Cargo.toml']
    if features:
        command += ['--features', features]
    run(command, env=dict(os.environ, **app_catalog.native_environment(ARCH)))
    return (DESKTOP if desktop else NATIVE) / binary


def kernel(out):
    """The kernel as i586/build.sh builds it for a plain bundle: no features (the self-tests' audits are its own)."""
    target = app_catalog.native_target(ARCH)
    target[target.index('--target') + 1] = str(ROOT / f'i586/{KERNEL_TARGET}.json')
    run(['cargo', 'build', '--locked', '--release', *target, '-p', 'dross'], env=dict(os.environ, RUSTC_BOOTSTRAP='1'))
    path = out / 'kernel'
    shutil.copyfile(ROOT / 'target' / KERNEL_TARGET / 'release/dross', path)
    return path


def check_kernel(image):
    """The kernel holds only a Pentium's instructions but one: RDRAND, which kernel/src/random.rs runs only where CPUID
    reports it (a virtual machine on a newer CPU)."""
    result = subprocess.run([sys.executable, 'i586/check-instructions.py', str(image)], cwd=ROOT, capture_output=True,
                            text=True)
    found = [line for line in result.stdout.splitlines() if ' in ' in line and '(opcode' in line]
    other = [line for line in found if not ('6random8hardware' in line and ': rdrand' in line)]
    if other or (result.returncode and not found):
        raise SystemExit(f'{image}: instructions a Pentium lacks:\n' + '\n'.join(other or [result.stdout + result.stderr]))


def artifact(path):
    with Path(path).open('rb') as source:
        return {'bytes': Path(path).stat().st_size, 'sha256': hashlib.file_digest(source, 'sha256').hexdigest()}


def module(path):
    """A program as the bundle carries it (stripped and cut to what it loads, as i586/build.sh's modules are); any other
    file as it is."""
    return desktop_graph.packed_program(Path(path).read_bytes())


class Root:
    """The root as this machine keeps it: what desktop_graph.linux_root writes, less two things. The unix build's private
    test keys stay out: the machine makes its own host key on its disk (`ssh-hostkey`), and root/.ssh/authorized_keys,
    a public key, stays. And so does the apps' data for a data disk no builder filled (desktop_graph.USER_DATA): this
    build fills the data volume itself, and unixd keeps the whole root in memory, where Doom's IWAD alone would take
    28 MB of the machine's 112.

    Its programs are as the machine loads them: without symbols or debug sections (ship.stripped; 3 MB of the root's
    9 were the desktop's Rust tools' debug information, in memory for the whole session), and each on pages of its
    own in the archive (`align`), so unixd maps their read-only segments from the root's own pages rather than copying
    them into each process that runs them (unixd's Node::image)."""
    def __init__(self, archive):
        self.archive = archive

    def addfile(self, member, data=None):
        name = member.name.removeprefix('./')
        if (name.startswith('etc/test-') and not name.endswith('.pub')) or name.startswith(desktop_graph.USER_DATA + '/'):
            return
        content = data.read() if member.isfile() and data is not None else None
        if content is None or content[:4] != b'\x7fELF':
            self.archive.addfile(member, None if content is None else io.BytesIO(content))
            return
        content = min(content, ship.stripped(content), key=len)
        member.size = len(content)
        # The program's first byte on a page, and the next entry's header on the page after its last: the rest of
        # its last page is zeroes and a padding header, nothing of another file (unixd shares only such pages).
        self.align(self.archive.offset + tarfile.BLOCKSIZE)
        self.archive.addfile(member, io.BytesIO(content))
        self.align(self.archive.offset)

    def align(self, at):
        """Pads the archive so that what would be at `at` is on a page boundary: with an extended header (pax, type
        'x') that says only a `comment`, which every tar reader skips, unixd's included."""
        length = -at % PAGE
        if not length:
            return
        if length < 2 * tarfile.BLOCKSIZE:
            length += PAGE
        records = length - tarfile.BLOCKSIZE
        size = len(str(records))
        record = f'{records} comment='.encode()
        record += b'x' * (records - len(record) - 1) + b'\n'
        assert len(record) == records and len(str(records)) == size
        entry = tarfile.TarInfo('pax-padding')
        entry.type, entry.size = tarfile.XHDTYPE, records
        self.archive.addfile(entry, io.BytesIO(record))


def add(archive, name, data, mode=0o644):
    entry = tarfile.TarInfo(name)
    entry.size, entry.mode = len(data), mode
    archive.addfile(entry, io.BytesIO(data))


def root(out, platform, features=()):
    """The Linux root: the desktop's own (desktop_graph.linux_root), where the host key is kept, and what this machine
    is. The fonts and the resource pack stay boot modules rather than root files: a root file a line is given
    (`@/PATH=`) is copied into memory of its own for each line that names it (unixd's Node::image), and a module is
    shared."""
    path = out / 'rootfs.tar'
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as archive:
        desktop_graph.linux_root(Root(archive), CATALOG, ARCH, out)
        kind, folder = desktop_graph.ssh_hostkey(platform)
        if kind == 'device':
            entry = tarfile.TarInfo('etc/dropbear')
            entry.type, entry.linkname, entry.mode = tarfile.SYMTYPE, folder, 0o777
            archive.addfile(entry)
        add(archive, 'etc/dross-platform', desktop_graph.record(platform, features=features))
    # Every program in it holds only a Pentium's instructions (the base root's were checked when staged; these are
    # the desktop's and the catalog's tools).
    with tarfile.open(path) as archive:
        programs = {m.name: archive.extractfile(m).read() for m in archive if m.isfile()}
    ARCHITECTURES[ARCH].check_instructions({name: data for name, data in programs.items() if data[:4] == b'\x7fELF'})
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--platform', choices=sorted(DRIVERS), required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--source-sha', required=True)
    parser.add_argument('--camera-fake', action='store_true',
                        help="tests only: camera-fake's test pattern as vaio-vm's camera (vaio-vm.toml [features.camera-fake])")
    args = parser.parse_args()
    if not re.fullmatch(r'[0-9a-f]{40}', args.source_sha):
        parser.error('--source-sha must be a full lowercase Git SHA')
    if args.camera_fake and args.platform != 'vaio-vm':
        parser.error('--camera-fake is for vaio-vm: the machine has a camera of its own')
    features = {'camera-fake'} if args.camera_fake else set()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    print(f'SOURCE_SHA={args.source_sha}', flush=True)
    shipped = app_catalog.platform(CATALOG)
    tests = [program for feature in sorted(features) for program in TEST_FEATURES[feature]]
    built = {binary: cargo(package, wanted, binary) for package, wanted, binary in SYSTEM + DRIVERS[args.platform] + tests}
    # Every program the platform ships, those it keeps on its data disk included, so that each build proves they all
    # still build for i586 and hold only a Pentium's instructions. The desktop's own programs and the catalog's native
    # ones are linked against one shared toolkit (desktop/tools/toolkit.py), a module of its own that every one of them
    # maps rather than carrying a copy.
    desktop = {binary: ['-p', package, '--features', wanted, '--bin', binary] for package, wanted, binary in DESKTOP_PROGRAMS}
    built.update(app_catalog.build(CATALOG, toolkit=out / 'toolkit', desktop=desktop))
    identity = json.loads((out / 'toolkit/toolkit.json').read_text())['id']
    # The Linux layer (unix/build.py checks what it stages for a Pentium's instructions): unixd and netd run from the
    # bundle, and the root's base is its rootfs.tar.
    run([sys.executable, 'unix/build.py', '--arch', ARCH])
    linux = {name: UNIX_STAGE / name for name in ('unixd', 'unix-netd')}
    image = kernel(out)
    run([sys.executable, 'i586/check-instructions.py', *sorted(set(built.values()) | set(linux.values()))],
        stdout=subprocess.DEVNULL)
    check_kernel(image)
    rootfs = root(out, args.platform, features)
    fonts = out / FONTS_MODULE
    # The packs with their files page-aligned: the resource service hands out a font, and the launcher a program, as
    # the module's own pages rather than a copy (desktop_graph.pack's `align`).
    paged = args.platform in PAGED_PLATFORMS
    paged_fonts = [path for path in FONTS if path.name not in RESIDENT_FONTS] if paged else []
    fonts.write_bytes(desktop_graph.pack({path.name: path.read_bytes() for path in FONTS if path not in paged_fonts},
                                         PAGE))
    resources = out / RESOURCES_MODULE
    resources.write_bytes(desktop_graph.resources_pack(CATALOG, PAGE))
    # The terminal starts first where the platform ships it.
    start = 'terminal' if any(entry.id == 'terminal' for entry in shipped.entries) else ''
    # The programs kept on the data disk, which the launcher finds by the image's id for them, and beside them the
    # toolkit they were linked against, by its identity (oscar-toolkit.ID): the launcher lends a program the image's
    # own, or, for one built against another, the one named so.
    on_disk = {**{name: built[name] for name in shipped.disk_programs},
               f'{app_catalog.TOOLKIT}.{identity}': built[app_catalog.TOOLKIT]}
    disk_id, disk_files = disk_programs({name: module(path) for name, path in sorted(on_disk.items())})
    # No Tailscale: there is no tailscaled for 32-bit x86.
    conf = desktop_graph.init_conf(args.platform, source_sha=args.source_sha, catalog=CATALOG, packs=True, start=start,
                                   fonts=f'@module/{FONTS_MODULE}=fonts-pack',
                                   # The resource service alone asks boot-image for the paged fonts.
                                   resources=f'@module/{RESOURCES_MODULE}=pack' + (' @bootimage=boot-image' if paged else ''),
                                   tailscale=False, toolkit=True, features=features,
                                   launcher_extra=f'%disk-programs={disk_id}')
    (out / 'init.conf').write_text(conf)
    (out / 'apps.conf').write_bytes(app_catalog.apps_conf(CATALOG))
    carried = {name: path for name, path in built.items() if name not in shipped.disk_programs}
    modules = {name: module(path) for name, path in {**carried, **linux}.items()}
    modules['rootfs.tar'] = rootfs.read_bytes()
    modules.update({name: Path(path).read_bytes() for name, path in shipped.grant_files.items()})
    modules.update({'init.conf': conf.encode(), 'apps.conf': app_catalog.apps_conf(CATALOG),
                    FONTS_MODULE: fonts.read_bytes(), RESOURCES_MODULE: resources.read_bytes()})
    packed = desktop_graph.launcher_packs(args.platform, modules, catalog=CATALOG, align=PAGE)
    staged = out / 'modules'
    shutil.rmtree(staged, ignore_errors=True)
    staged.mkdir()
    for name, data in packed.items():
        (staged / name).write_bytes(data)
    bundle = out / 'desktop.bundle'
    # No hardware entropy on these CPUs: the bundle carries the seed, and the kernel mixes in the boot's clock
    # readings (i586/README.md).
    pack(bundle, [(name, staged / name) for name in sorted(packed)], include_entropy=True)
    size = bundle.stat().st_size
    print(f'desktop.bundle: {size / (1 << 20):.1f} MiB of its {BUNDLE_BUDGET >> 20} MiB share of the 112 MB', flush=True)
    if size > BUNDLE_BUDGET:
        biggest = sorted(((len(data), name) for name, data in packed.items()), reverse=True)[:5]
        raise SystemExit(f'desktop.bundle is {size} bytes, more than its {BUNDLE_BUDGET >> 20} MiB share of the 112 MB '
                         f'(desktop/oscar/platforms/vaio.toml); the largest modules: '
                         + ', '.join(f'{name} {length >> 10} KiB' for length, name in biggest))
    files = ['kernel', 'desktop.bundle', 'init.conf', 'apps.conf', 'data.img', DISK_PROGRAMS]
    # The image's disk programs as `cargo xtask install vaio` hands them to the running Dross, beside its boot.bin.
    write_tar(out / DISK_PROGRAMS, disk_files)
    first = disk_files
    if args.platform != 'vaio-vm':
        # What `cargo xtask install vaio` hands the running Dross for its boot slots (desktop/tools/ship_boot.py), and
        # what vaio/xp.py resident puts in them the first time, with this data.img.
        boot_image(out / 'boot.bin', image, bundle, paged_fonts)
        first = first_disk_programs(disk_id, disk_files, hashlib.sha256((out / 'boot.bin').read_bytes()).hexdigest())
    # The data volume's first contents: the user's files with the apps' data from this tree, and the image's disk
    # programs where its launcher looks for them (disk_programs), with tools/ship.py's folder for others. Made anew each
    # build: a session boots a copy.
    data = out / 'data.img'
    tree = out / 'initial-data'
    shutil.rmtree(tree, ignore_errors=True)
    (tree / 'home').mkdir(parents=True)
    app_catalog.install_data(CATALOG, tree / 'home', {})
    (tree / 'oscar/bin' / app_catalog.protocol_version()).mkdir(parents=True)
    for name, content in first.items():
        (tree / name).parent.mkdir(parents=True, exist_ok=True)
        (tree / name).write_bytes(content)
    data.unlink(missing_ok=True)
    run([sys.executable, 'linux/mkroot.py', data, DATA_MIB, tree])
    if args.platform == 'vaio-vm':
        # The disk the VM's BIOS boots: GRUB, the kernel and the bundle on partition 1, the data volume as partition 2,
        # which fsd takes from atad's whole disk with %partition=2 (vaio-vm.toml).
        import disk
        disk.build(out / 'disk.img', image, bundle, data)
        files.append('disk.img')
        # The boot slots' image, as the VAIO's, as the primary slave: boot-image's paged fonts (vaio-vm.toml).
        boot_image(out / 'boot.bin', image, bundle, paged_fonts)
        slots_volume(out / 'boot.img', out / 'boot.bin')
        files += ['boot.bin', 'boot.img']
    else:
        # GRUB as Windows XP's loader starts it from the root of C: (C:\g2ldr.mbr, then C:\g2ldr), which
        # `cargo xtask install vaio` puts there with the kernel and the bundle (vaio/xp.py install): i586/grub.py, from
        # the pinned grub-pc-bin with the builder's grub-mkimage. data.img goes to C:\dross\data.img, the file
        # filedisk serves to fsd (vaio.toml).
        run([sys.executable, 'i586/grub.py', 'g2ldr', out])
        files += ['boot.bin', 'g2ldr', 'g2ldr.mbr']
    manifest = {'source_sha': args.source_sha, 'platform': args.platform, 'catalog': CATALOG, 'architecture': ARCH,
                'features': sorted(features),
                'modules': {name: artifact(staged / name) for name in sorted(packed)},
                'disk_programs': {name: artifact(path) for name, path in sorted(on_disk.items())},
                'disk_programs_id': disk_id,
                'toolkit': json.loads((out / 'toolkit/toolkit.json').read_text()),
                'files': {name: artifact(out / name) for name in files},
                'bundle_budget': BUNDLE_BUDGET}
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
