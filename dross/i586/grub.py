#!/usr/bin/env python3
"""GRUB for BIOS PCs (its `i386-pc` platform) from a pinned package, and core images linked from it. i586/disk.py
puts one on a disk; this part knows nothing of a disk's layout, so that GRUB can be started some other way too: by
Windows' boot loader, as `g2ldr`.

A builder has GRUB's code for a BIOS only by chance (Debian: grub-pc-bin, which a machine needs only to boot that
way itself), so it is a pinned input, fetched through the input store (tools/pinned.py). Linking a core image from
it is `grub-mkimage`'s work, and that the builder must have (Debian: grub-common), of the same GRUB release.

`directory` gives the package's usr/lib/grub/i386-pc: boot.img (a disk's first sector), the modules, and what
Debian's GRUB has for being started by Windows' boot loader. `core_image` links GRUB's kernel and the modules named
into the one image those start.

From Windows XP's loader (NTLDR), with no change to the disk: a line `C:\\g2ldr.mbr="Dross"` in C:\\boot.ini, and
`g2ldr.mbr` and `g2ldr` in the root of C: (vaio/xp.py puts them there).

  usage: i586/grub.py g2ldr DIR     writes DIR/g2ldr and DIR/g2ldr.mbr

  g2ldr.mbr  8 KiB of GRUB for DOS's boot code, as the package has it (Debian builds it from grub-extras'
             ntldr-img/grldrstart.S with GRLDR_MBR and BOOTGRUB2). NTLDR loads a boot.ini line's file whole at
             0000:7C00 and jumps to it. It reads BIOS disk 0x80's partition table, looks in the root directory of
             each FAT or NTFS partition for a file named g2ldr, loads that whole at 2000:0000 and jumps to its
             first byte with DL the drive and DH the partition. (Its ext2 code loads the file at 1000:0000, where
             g2hdr.bin does not work: g2ldr goes on FAT or NTFS.)
  g2ldr      g2hdr.bin, then a core image. g2hdr.bin (ntldr-img/g2hdr.S, built beside g2ldr.mbr for this) is one
             sector of code written for 2000:0000: it copies the core image, less its first sector (diskboot.img,
             which reads a core image from a disk's sectors and has nothing to do here), to 0000:8200, where
             diskboot.img would have put it, writes DH into the image's boot device, and jumps there. The core image
             has the modules disk.py's menu needs, the filesystems a Dross directory can be on (NTFS, FAT, ext2), and
             `search`, `configfile`, `loopback` and `ntldr` (for a menu entry back to Windows). Its prefix holds no
             modules, so every module is inside it. Its embedded configuration (G2LDR_CONFIG) finds the partition
             with /dross/grub.cfg and runs that file.

GRUB also has lnxboot.img for a front, which makes a core image look enough like a Linux kernel for a loader of
Linux kernels; g2ldr.mbr is not one, and g2hdr.bin is what it is built to start."""
import argparse
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
import pinned  # noqa: E402

VERSION = '2.12-9+deb13u4'
URL = ('https://snapshot.debian.org/archive/debian/20261113T203523Z/pool/main/g/grub2/'
       'grub-pc-bin_2.12-9%2Bdeb13u4_amd64.deb')
SHA256 = 'f8f78f08e57bb90cb030d70303286bc71a759bad1ec89eac2e3e20916d5c42cd'
BYTES = 1021132
DIRECTORY = 'usr/lib/grub/i386-pc'
# Where the package is kept between runs.
PACKAGE = Path(__file__).resolve().parents[1] / 'target/i586/grub-pc-bin.deb'

SECTOR = 512
# What g2ldr has besides the menu's modules: the filesystems Dross's directory may be on, the configuration's
# commands, `loopback` for a filesystem in a file, `ntldr` for going back to Windows from the menu, and for runs nobody
# attends (vaio/xp.py `boot`) the environment block, `if`'s tests and `setpci` for the chipset's watchdog. The boot
# slots on the VAIO's D: are a FAT image holding tar archives of the kernel and the bundle (i586/build-graph.py's
# boot.bin), which `loopback` opens and `tar` reads.
G2LDR_MODULES = ['ntfs', 'ext2', 'fat', 'part_msdos', 'search', 'configfile', 'loopback', 'ntldr', 'loadenv', 'test', 'setpci',
                 'tar']
# The first partition, on any of the BIOS's hard disks, that has /dross/grub.cfg; floppies are left alone, because
# a BIOS takes seconds to find a drive empty. If configfile returns (Escape at the menu), GRUB's normal mode reads
# grub.cfg from the prefix, which is the same file.
G2LDR_CONFIG = """\
search --no-floppy --file --set=root /dross/grub.cfg
set prefix=($root)/dross
configfile /dross/grub.cfg
"""


def directory(scratch):
    """The pinned package's i386-pc files, in a directory under `scratch`. A .deb is an `ar` archive: an 8-byte
    magic, then members of a 60-byte header (the name first, the size in decimal at 48) and their data, padded to an
    even length."""
    package = pinned.fetch(URL, SHA256, PACKAGE, BYTES).read_bytes()
    if package[:8] != b'!<arch>\n':
        raise SystemExit('grub-pc-bin: not a Debian package')
    at = 8
    while at + 60 <= len(package):
        name, size = package[at:at + 16].rstrip().decode(), int(package[at + 48:at + 58])
        if name.startswith('data.tar'):
            break
        at += 60 + size + size % 2
    else:
        raise SystemExit('grub-pc-bin: no data archive in the package')
    with tarfile.open(fileobj=io.BytesIO(package[at + 60:at + 60 + size])) as archive:
        members = [m for m in archive if m.isfile() and os.path.dirname(os.path.normpath(m.name)) == DIRECTORY]
        archive.extractall(scratch, members, filter='data')
    return Path(scratch) / DIRECTORY


def core_image(directory, modules, prefix, configuration=None):
    """A core image of GRUB's kernel and `modules`, from the files in `directory`. `prefix` is where GRUB then looks
    for grub.cfg and for modules not in the image: a prefix that names a partition and no drive, as
    `(,msdos1)/boot/grub` does, is on the drive GRUB was started from, and one with no device at all is on that
    drive taken whole. `configuration`, if given, is embedded and run first: plain commands, a line each, such as a
    `search` that sets the prefix."""
    mkimage = shutil.which('grub-mkimage')
    if mkimage is None:
        raise SystemExit('grub-mkimage is not installed (Debian: grub-common)')
    # A tool of another GRUB release lays the pinned package's images out its own way.
    version = subprocess.run([mkimage, '--version'], check=True, capture_output=True, text=True).stdout.split()[-1]
    if version.split('-')[0] != VERSION.split('-')[0]:
        raise SystemExit(f'grub-mkimage is GRUB {version}; the pinned grub-pc-bin is {VERSION}')
    with tempfile.TemporaryDirectory() as scratch:
        core = Path(scratch) / 'core.img'
        command = [mkimage, '-O', 'i386-pc', '-d', str(directory), '-p', prefix, '-o', str(core)]
        if configuration is not None:
            embedded = Path(scratch) / 'embedded.cfg'
            embedded.write_text(configuration)
            command += ['-c', str(embedded)]
        subprocess.run(command + modules, check=True)
        return core.read_bytes()


def g2ldr(directory, modules):
    """g2ldr and g2ldr.mbr, from the files in `directory`: see the description above. `modules` are the menu's."""
    header, mbr = (directory / 'g2hdr.bin').read_bytes(), (directory / 'g2ldr.mbr').read_bytes()
    if len(header) != SECTOR or header[510:] != b'\x55\xaa' or len(mbr) != 16 * SECTOR:
        raise SystemExit('g2hdr.bin or g2ldr.mbr is not laid out as Debian\'s GRUB 2.12 has them')
    core = core_image(directory, modules + [m for m in G2LDR_MODULES if m not in modules], '/dross', G2LDR_CONFIG)
    # The sector g2hdr.bin skips must be diskboot.img's, which grub-mkimage changes only in its block list's end.
    if core[:0x1e8] != (directory / 'diskboot.img').read_bytes()[:0x1e8]:
        raise SystemExit('the core image does not start with diskboot.img')
    return header + core, mbr


def main():
    parser = argparse.ArgumentParser(description='GRUB for a BIOS PC from the pinned package.')
    commands = parser.add_subparsers(dest='command', required=True)
    command = commands.add_parser('g2ldr', help='g2ldr and g2ldr.mbr, for starting Dross from Windows XP\'s loader')
    command.add_argument('dir', help='where to write them')
    arguments = parser.parse_args()
    # The menu g2ldr runs is disk.py's (vaio/xp.py installs it), so its modules are disk.py's too.
    import disk
    out = Path(arguments.dir)
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as scratch:
        loader, mbr = g2ldr(directory(scratch), disk.MODULES)
    (out / 'g2ldr').write_bytes(loader)
    (out / 'g2ldr.mbr').write_bytes(mbr)
    print(f'{out / "g2ldr"}: {len(loader)} bytes; {out / "g2ldr.mbr"}: {len(mbr)} bytes')


if __name__ == '__main__':
    main()
