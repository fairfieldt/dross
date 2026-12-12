"""GRUB for BIOS PCs (its `i386-pc` platform) from a pinned package, and core images linked from it. i586/disk.py
puts one on a disk; this part knows nothing of a disk's layout, so that GRUB can be started some other way too (by
the boot loader a machine already has, for one).

A builder has GRUB's code for a BIOS only by chance (Debian: grub-pc-bin, which a machine needs only to boot that
way itself), so it is a pinned input, fetched through the input store (tools/pinned.py). Linking a core image from
it is `grub-mkimage`'s work, and that the builder must have (Debian: grub-common), of the same GRUB release.

`directory` gives the package's usr/lib/grub/i386-pc: boot.img (a disk's first sector), the modules, and what
Debian's GRUB has for being started by Windows' boot loader (g2ldr.mbr, g2hdr.bin). `core_image` links GRUB's kernel
and the modules named into the one image those start."""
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
