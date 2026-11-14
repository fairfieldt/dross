#!/usr/bin/env python3
"""Build a boot image for OnePlus's ABL: gzip Image with one DTB appended, in an Android header v1, page size 4096.

Limits follow the 11.1.2.2 ABL as read offline in results/oneplus-6t/firmware/abl-findings.md; enchilada RAM-boot evidence is in results/oneplus-6/boot-20261111/.
A raw Image in v0 or v1 would fail with "DTB offset is NULL", and raw otherwise needs a DTB that matches on IDs.
"""
import argparse
import gzip
import hashlib
from pathlib import Path
import struct
import sys
from abl_sim import ARM64_MAGIC, BUDGET, DTB_PAD, DTB_ROOM, KERNEL_ADDR, PAGE, layout
import fdt

BUNDLE_MAGICS = (b'DROSSRV1', b'DROSSRZ1')  # rv64/pack.py, as it is or --deflate


def boot_image(kernel, ramdisk=b''):
    """A header page, then kernel and ramdisk padded to pages. ABL ignores the addresses, but they say what it will do."""
    header = bytearray(PAGE)
    ramdisk_addr, dtb_addr = layout(len(ramdisk))
    struct.pack_into('<8s10I', header, 0, b'ANDROID!', len(kernel), KERNEL_ADDR, len(ramdisk), ramdisk_addr, 0, 0, dtb_addr,
                     PAGE, 1, 0)
    digest = hashlib.sha1()  # As AOSP's mkbootimg forms the id, over kernel, ramdisk, second and recovery dtbo.
    for part in (kernel, ramdisk, b'', b''):
        digest.update(part + struct.pack('<I', len(part)))
    header[576:576 + digest.digest_size] = digest.digest()
    struct.pack_into('<IQI', header, 1632, 0, 0, 1648)  # recovery_dtbo_size, recovery_dtbo_offset, header_size.
    return bytes(header) + kernel + bytes(-len(kernel) % PAGE) + ramdisk + bytes(-len(ramdisk) % PAGE)


def build(image, dtb, ramdisk=b''):
    """Raises ValueError, with the limit, for anything ABL would refuse or the kernel couldn't use."""
    if image[56:60] != ARM64_MAGIC:
        raise ValueError('kernel has no ARM64 magic at offset 56, so it is not a raw arm64 Image')
    image_size = struct.unpack_from('<Q', image, 16)[0]
    if image_size < len(image):
        raise ValueError(f'kernel header image_size {image_size} is smaller than the file, {len(image)} bytes')
    rounded = (len(ramdisk) + PAGE - 1) & -PAGE
    if image_size + rounded > BUDGET:
        raise ValueError(f'kernel image_size {image_size} and rounded ramdisk {rounded} come to {image_size + rounded} bytes; '
                         f'the limit is {BUDGET} (83.49 MiB)')
    if len(dtb) + DTB_PAD > DTB_ROOM:
        raise ValueError(f'DTB is {len(dtb)} bytes; ABL needs it, with room for its edits, under {DTB_ROOM} bytes (2 MiB)')
    chosen = fdt.parse(dtb).find('/chosen')
    if chosen is not None and 'bootargs' in chosen.props:
        raise ValueError("DTB sets /chosen/bootargs; ABL appends after a NUL, where a C string reader misses ABL's arguments")
    if ramdisk and ramdisk[:8] not in BUNDLE_MAGICS:
        raise ValueError('ramdisk is not a module bundle from rv64/pack.py')
    # Python's gzip writes the plain 10-byte header, which is all ABL's decompress is sure to read.
    kernel = gzip.compress(image, 9, mtime=0) + dtb
    room = layout(len(ramdisk))[1] - KERNEL_ADDR
    if len(kernel) >= room:
        raise ValueError(f'gzip Image and DTB come to {len(kernel)} bytes; with this ramdisk they must be under {room}')
    return boot_image(kernel, ramdisk)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('--kernel', type=Path, required=True, help='Raw arm64 Image.')
    parser.add_argument('--dtb', type=Path, required=True)
    parser.add_argument('--ramdisk', type=Path, help='Module bundle from rv64/pack.py.')
    args = parser.parse_args()
    try:
        image = build(args.kernel.read_bytes(), args.dtb.read_bytes(),
                      args.ramdisk.read_bytes() if args.ramdisk else b'')
    except ValueError as error:
        sys.exit(f'mkboot: {error}')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    temporary = args.output.with_suffix(args.output.suffix + '.tmp')
    temporary.write_bytes(image)
    temporary.replace(args.output)
    print(f'{args.output}: {len(image)} bytes')
