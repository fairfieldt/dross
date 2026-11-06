#!/usr/bin/env python3
"""Build a boot image for reference ABL: gzip Image with one DTB appended, in an Android header v1, page size 4096."""
import argparse
import gzip
import hashlib
from pathlib import Path
import struct
import sys
from abl_sim import (ARM64_MAGIC, DTB_LIMIT, DTB_PAD, KERNEL_ADDR, KERNEL_LIMIT, RAMDISK_ADDR, RAMDISK_LIMIT, TAGS_ADDR)
import fdt

PAGE = 4096
BUNDLE_MAGIC = b'DROSSRV1'  # rv64/pack.py


def boot_image(kernel, ramdisk=b''):
    """A header page, then kernel and ramdisk padded to pages. ABL ignores the addresses, but they say what it will do."""
    header = bytearray(PAGE)
    struct.pack_into('<8s10I', header, 0, b'ANDROID!', len(kernel), KERNEL_ADDR, len(ramdisk), RAMDISK_ADDR, 0, 0, TAGS_ADDR,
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
    if image_size >= KERNEL_LIMIT:
        raise ValueError(f'kernel image_size {image_size} must be under {KERNEL_LIMIT} bytes (49.5 MiB), where ABL puts the DTB')
    if len(dtb) + DTB_PAD > DTB_LIMIT:
        raise ValueError(f'DTB is {len(dtb)} bytes; ABL needs it, with room for its edits, under {DTB_LIMIT} bytes (2 MiB)')
    fdt.parse(dtb)
    if len(ramdisk) > RAMDISK_LIMIT:
        raise ValueError(f'ramdisk is {len(ramdisk)} bytes; the limit is {RAMDISK_LIMIT} (35 MiB)')
    if ramdisk and ramdisk[:8] != BUNDLE_MAGIC:
        raise ValueError('ramdisk is not a module bundle from rv64/pack.py')
    # Python's gzip writes the plain 10-byte header, which is all ABL's decompress is sure to read.
    kernel = gzip.compress(image, 9, mtime=0) + dtb
    if len(kernel) >= KERNEL_LIMIT:
        raise ValueError(f'gzip Image and DTB come to {len(kernel)} bytes; they must be under {KERNEL_LIMIT} (49.5 MiB)')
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
