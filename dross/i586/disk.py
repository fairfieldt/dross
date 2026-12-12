#!/usr/bin/env python3
"""Makes the disk image a PC's BIOS boots Dross from: GRUB, a boot partition with the 32-bit kernel and its boot
bundle (i586/build.sh), and optionally a data partition. The image is what goes onto the machine's hard disk or a USB
stick (`dd if=IMAGE of=/dev/DISK bs=1M conv=fsync`), and what QEMU boots (`-drive file=IMAGE,if=ide,format=raw`).

  usage: i586/disk.py IMAGE KERNEL BUNDLE [--data EXT4]
         e.g. i586/disk.py target/i586/disk.img target/i586/selftest.kernel target/i586/selftest.bundle

It runs on a Linux builder that has GRUB's `grub-mkimage`; GRUB itself is the pinned package i586/grub.py fetches.

The disk, in 512-byte sectors:

  0      GRUB's boot.img with the partition table in it. The BIOS loads and starts it; it reads the one sector its
         `kernel_sector` field (offset 0x5c) names, from the drive the BIOS said it booted (DL: its `boot_drive`
         field, 0x64, stays 0xff), and jumps there.
  1      GRUB's core.img, in the gap before the first partition: GRUB's kernel and the modules named below, as
         grub-mkimage links and compresses them. Its first sector reads the others. Where they are is the block
         list at that sector's end: 12 bytes at 0x1f4 holding the first sector (8 bytes), how many (2) and the
         real-mode segment to load at (2), with an entry of zeros before it to end the list. grub-mkimage fills in
         the count and the segment; the sector is written here.
  2048   Partition 1, FAT32, marked active: /boot/grub/grub.cfg, /dross/kernel and /dross/bundle. FAT is what the
         system's own boot file updater writes (user/boot-slots), and any other system can replace a kernel on it.
  then   Partition 2 (with --data), type 0x83: the ext4 volume given (linux/mkroot.py makes one), for the
         filesystem service. On a larger disk, `resize2fs` grows it once the partition has been.

This is the layout `grub-bios-setup` makes on a disk with an MBR partition table, with two differences. No
Reed-Solomon code is added to core.img (its `reed_solomon_redundancy` field stays zero, as grub-mkimage leaves it):
that only repairs a core.img some other program has written over. And boot.img's check of the drive number is as
GRUB ships it (`grub-bios-setup --allow-floppy`): a number below 0x80 is used, not replaced by 0x80, because a BIOS
may start a USB stick as a floppy.

GRUB finds the boot partition on whichever drive the BIOS booted: core.img's prefix is `(,msdos1)/boot/grub`, and
GRUB puts the boot drive in front. Every module the configuration uses is inside core.img, so nothing but grub.cfg,
the kernel and the bundle is read from the partition.

Video. The kernel's Multiboot header asks for text mode, and that request stays: text is the one console the kernel
has on every PC, and a loader that follows the header must not leave the kernel in a graphics mode it cannot draw on
(QEMU's `-kernel` sets no mode at all). A header can name only one mode, and GRUB appends `WIDTHxHEIGHT,auto` to a
header's graphics request, which can end in a 16- or 24-bit mode: the kernel's console and the display service draw
32-bit pixels only. So grub.cfg replaces the request instead: `multiboot` sets `gfxpayload` from the header, a `set
gfxpayload=` after it overrides that, and at `boot` GRUB tries the listed modes in order through the video BIOS (VBE)
and falls back to text by itself when the BIOS has none of them. MODES is the list."""
import argparse
import hashlib
from pathlib import Path
import shutil
import struct
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import grub  # noqa: E402

# The BIOS's disks and the partition table, the boot partition's filesystem, the menu and grub.cfg, the loader, the
# video BIOS's modes (the only video driver: a mode set here is one the machine's own BIOS offers), and for the
# third menu entry the mode list, the line that ends it and the wait for a key.
MODULES = ['biosdisk', 'part_msdos', 'fat', 'normal', 'multiboot', 'vbe', 'videoinfo', 'echo', 'read']
# Partition 1 of the drive the BIOS booted.
PREFIX = '(,msdos1)/boot/grub'

# The modes asked for, best first: the Sony VAIO PCG-C1MSX's 1280x600 panel, then smaller ones that fit on it. All
# 32-bit; GRUB adds text mode after the last.
MODES = ['1280x600x32', '1024x600x32', '800x600x32', '640x480x32']
# What the third menu entry says under the BIOS's mode list.
LIST_END = 'Enter returns to the menu.'

GRUB_CFG = f"""\
# Dross on a BIOS PC (i586/disk.py). `set gfxpayload` has to follow `multiboot`, which sets it to what the kernel's
# header asks for (text). GRUB sets the first of these modes the video BIOS has, and text mode if it has none.
set timeout=3
set default=0

menuentry 'Dross' {{
    multiboot /dross/kernel
    module /dross/bundle
    set gfxpayload={','.join(MODES)}
}}

# The text screen has the kernel's log from its first byte; a framebuffer has it once the kernel has mapped it. The
# entry for a kernel that stops before that, and for a mode the panel shows badly.
menuentry 'Dross, text console' {{
    multiboot /dross/kernel
    module /dross/bundle
}}

# The pager stops at each screenful: Space shows the next.
menuentry 'Video modes this BIOS offers' {{
    set pager=1
    videoinfo
    set pager=0
    echo '{LIST_END}'
    read
}}
"""

SECTOR = 512
MIB = 1 << 20
# Where core.img goes, and where the first partition starts: the megabyte before it is GRUB's.
CORE_SECTOR = 1
FIRST_PARTITION = MIB // SECTOR
FAT32_LBA = 0x0c
LINUX = 0x83


def embed(boot, core, table):
    """Sector 0 and the sectors from CORE_SECTOR: boot.img pointing at core.img and holding the partition table,
    and core.img with its first sector pointing at the rest of it."""
    if (len(boot) != SECTOR or boot[510:] != b'\x55\xaa' or struct.unpack_from('<Q', boot, 0x5c)[0] != 1
            or boot[0x64] != 0xff):
        raise SystemExit('boot.img is not laid out as GRUB 2.12 lays it out')
    boot = bytearray(boot)
    struct.pack_into('<Q', boot, 0x5c, CORE_SECTOR)
    boot[0x1be:0x1fe] = table
    core = bytearray(core + bytes(-len(core) % SECTOR))
    sectors = len(core) // SECTOR
    if struct.unpack_from('<QHH', core, 0x1f4) != (2, sectors - 1, 0x820) or any(core[0x1e8:0x1f4]):
        raise SystemExit('core.img does not start with the block list GRUB 2.12 gives it')
    if CORE_SECTOR + sectors > FIRST_PARTITION:
        raise SystemExit(f'core.img is {len(core)} bytes: too large for the gap before the first partition')
    struct.pack_into('<Q', core, 0x1f4, CORE_SECTOR + 1)
    return bytes(boot), bytes(core)


def chs(sector):
    """A sector as a partition table entry's head, sector and cylinder bytes, in the geometry BIOSes give disks past
    504 MB (255 heads, 63 sectors). A sector past cylinder 1023 gets the last address there is; the entry's LBA
    fields say where it really is."""
    cylinder, rest = divmod(sector, 255 * 63)
    head, sector = divmod(rest, 63)
    if cylinder > 1023:
        cylinder, head, sector = 1023, 254, 62
    return bytes([head, (sector + 1) | (cylinder >> 8) << 6, cylinder & 0xff])


def partition_table(partitions):
    """The four entries at 0x1be, from (type, first sector, sectors) each. The first is marked active: some BIOSes
    start only a disk that has an active partition."""
    table = b''.join(
        struct.pack('<B3sB3sII', 0x80 if index == 0 else 0, chs(first), kind, chs(first + count - 1), first, count)
        for index, (kind, first, count) in enumerate(partitions))
    return table + bytes(64 - len(table))


def short_name(name):
    """A name as a FAT directory entry holds it. Only names that need no long-name entries are taken: 8.3, of lower
    case letters, digits, `-` and `_`."""
    base, _, extension = name.partition('.')
    plain = all(c.isascii() and (c.islower() or c.isdigit() or c in '-_') for c in base + extension)
    if not (plain and 1 <= len(base) <= 8 and len(extension) <= 3 and name == name.rstrip('.')):
        raise ValueError(f'{name!r} is not a lower case 8.3 name')
    return f'{base.upper():<8}{extension.upper():<3}'.encode()


class Node:
    """A file (its bytes) or a directory (its nodes by name) of a volume being made, and its run of clusters."""

    def __init__(self, content):
        self.content, self.first, self.clusters = content, 0, 0


def fat32(files, sectors, hidden, label):
    """The used start of a FAT32 volume of `sectors` sectors that begins `hidden` sectors into its disk: everything
    after the returned bytes is zero. `files` maps paths (`a/b.c`, see `short_name`) to their bytes. Clusters are the
    largest, up to 4 KiB, that leave the volume the 65525 clusters that make it FAT32, and each file and directory
    is one run of them. Dates are all 1980-01-01, so that the same files make the same volume."""
    reserved, date = 32, 1 << 5 | 1
    for cluster_sectors in (8, 4, 2, 1):
        # Microsoft's sizing: a FAT sector holds 128 entries, and both FATs come out of the space they describe.
        fat_sectors = -(-(sectors - reserved) // (128 * cluster_sectors + 1))
        clusters = (sectors - reserved - 2 * fat_sectors) // cluster_sectors
        if clusters >= 65525:
            break
    else:
        raise ValueError(f'{sectors} sectors are too few for FAT32')
    assert fat_sectors * 128 >= clusters + 2
    cluster_bytes = cluster_sectors * SECTOR
    root = Node({})
    for path, content in files.items():
        *directories, name = path.split('/')
        directory = root
        for part in directories:
            directory = directory.content.setdefault(part, Node({}))
            if not isinstance(directory.content, dict):
                raise ValueError(f'{path}: {part} is a file')
        if name in directory.content:
            raise ValueError(f'{path}: given twice, or a directory')
        directory.content[name] = Node(bytes(content))
    # Runs in the order the tree is walked, a directory before what it holds, so the root's starts at cluster 2. A
    # directory's size is its entries': `.` and `..` (in the root, the volume's label), then one for each name.
    used = 0

    def place(node):
        nonlocal used
        directory = isinstance(node.content, dict)
        size = (len(node.content) + (1 if node is root else 2)) * 32 if directory else len(node.content)
        node.clusters = -(-size // cluster_bytes)
        node.first = 2 + used if size else 0
        used += node.clusters
        for child in node.content.values() if directory else ():
            place(child)
    place(root)
    if used > clusters:
        raise ValueError(f'the files need {used} clusters of {cluster_bytes} bytes; the volume has {clusters}')

    def entry(name, attributes, first=0, size=0, case=0):
        return struct.pack('<11sBBBHHHHHHHI', name, attributes, case, 0, 0, date, date, first >> 16, 0, date,
                           first & 0xffff, size)
    fat = [0x0ffffff8, 0x0fffffff] + [0] * used
    data = bytearray(used * cluster_bytes)

    def write(node, parent):
        content = node.content
        if isinstance(content, dict):
            if node is root:
                # The root has no entries for itself: the volume's label comes first.
                content = entry(label, 0x08)
            else:
                # As a parent, the root is cluster 0.
                content = (entry(b'.'.ljust(11), 0x10, node.first)
                           + entry(b'..'.ljust(11), 0x10, 0 if parent is root else parent.first))
            for name, child in node.content.items():
                directory = isinstance(child.content, dict)
                # Case bits 3 and 4: both parts of the name are shown in lower case.
                content += entry(short_name(name), 0x10 if directory else 0x20, child.first,
                                 0 if directory else len(child.content), 0x18)
                write(child, node)
        last = node.first + node.clusters - 1
        for cluster in range(node.first, last + 1):
            fat[cluster] = cluster + 1 if cluster < last else 0x0fffffff
        if content:
            at = (node.first - 2) * cluster_bytes
            data[at:at + len(content)] = content
    write(root, None)
    serial = hashlib.sha256()
    for path, content in sorted(files.items()):
        serial.update(f'{path}\0{len(content)}\0'.encode() + content)
    boot = bytearray(SECTOR)
    struct.pack_into('<3s8sHBHBHHBHHHIIIHHIHH12xBBB4s11s8s', boot, 0, b'\xeb\x58\x90', b'DROSS   ', SECTOR,
                     cluster_sectors, reserved, 2, 0, 0, 0xf8, 0, 63, 255, hidden, sectors, fat_sectors, 0, 0, 2, 1,
                     6, 0x80, 0, 0x29, serial.digest()[:4], label, b'FAT32   ')
    boot[510:] = b'\x55\xaa'
    information = bytearray(SECTOR)
    struct.pack_into('<I', information, 0, 0x41615252)
    struct.pack_into('<III', information, 484, 0x61417272, clusters - used, 2 + used)
    information[510:] = b'\x55\xaa'
    # The boot sector and the information sector after it, and their copies at sector 6.
    head = bytearray(reserved * SECTOR)
    for at in (0, 6):
        head[at * SECTOR:(at + 2) * SECTOR] = boot + information
    table = struct.pack(f'<{len(fat)}I', *fat).ljust(fat_sectors * SECTOR, b'\0')
    return bytes(head) + table + table + bytes(data)


def build(image, kernel, bundle, data=None):
    """Writes the disk image and returns its partitions: (type, first sector, sectors) each."""
    image = Path(image)
    if image.exists() and not image.is_file():
        raise SystemExit(f'{image}: not a regular file; this never writes to a device')
    files = {'boot/grub/grub.cfg': GRUB_CFG.encode(), 'dross/kernel': Path(kernel).read_bytes(),
             'dross/bundle': Path(bundle).read_bytes()}
    # 64 MiB, or the files and 32 MiB more: the sizes the UEFI images' boot volume has (xtask's esp.rs).
    boot_bytes = max(64 * MIB, -(-(sum(map(len, files.values())) + 32 * MIB) // MIB) * MIB)
    partitions = [(FAT32_LBA, FIRST_PARTITION, boot_bytes // SECTOR)]
    if data is not None:
        data = Path(data)
        if data.stat().st_size == 0 or data.stat().st_size % SECTOR:
            raise SystemExit(f'{data}: not a whole number of sectors')
        partitions.append((LINUX, FIRST_PARTITION + boot_bytes // SECTOR, data.stat().st_size // SECTOR))
    with tempfile.TemporaryDirectory() as scratch:
        directory = grub.directory(scratch)
        boot, core = embed((directory / 'boot.img').read_bytes(), grub.core_image(directory, MODULES, PREFIX),
                           partition_table(partitions))
    volume = fat32(files, boot_bytes // SECTOR, FIRST_PARTITION, b'DROSS BOOT ')
    image.parent.mkdir(parents=True, exist_ok=True)
    partial = image.with_name(image.name + '.partial')
    try:
        with partial.open('wb') as out:
            out.write(boot)
            out.seek(CORE_SECTOR * SECTOR)
            out.write(core)
            out.seek(FIRST_PARTITION * SECTOR)
            out.write(volume)
            out.truncate(sum(partitions[-1][1:]) * SECTOR)
            if data is not None:
                out.seek(partitions[1][1] * SECTOR)
                with data.open('rb') as source:
                    shutil.copyfileobj(source, out, MIB)
        partial.replace(image)
    finally:
        partial.unlink(missing_ok=True)
    return partitions


def main():
    parser = argparse.ArgumentParser(description='Makes the disk image a PC BIOS boots Dross from.')
    parser.add_argument('image', help='the image to write')
    parser.add_argument('kernel', help='the Multiboot kernel (target/i586/dross)')
    parser.add_argument('bundle', help='its boot bundle (target/i586/NAME.bundle)')
    parser.add_argument('--data', help='an ext4 volume for partition 2 (linux/mkroot.py)')
    arguments = parser.parse_args()
    partitions = build(arguments.image, arguments.kernel, arguments.bundle, arguments.data)
    print(f'{arguments.image}: ' + ', '.join(
        f'partition {index} type {kind:#04x} at sector {first}, {count * SECTOR // MIB} MiB'
        for index, (kind, first, count) in enumerate(partitions, 1)))


if __name__ == '__main__':
    main()
