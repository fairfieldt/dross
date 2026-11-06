#!/usr/bin/env python3
"""Check a boot image as Qualcomm's reference ABL does, then load it the way ABL would.

Every rule comes from the reference source, tag LA.UM.7.3.c25-02600-sdm845.0, in QcomModulePkg/Library/BootLib/ unless
another file is named. That is not OnePlus's binary, and no rule here has been checked against a phone. Passing means only
that the image satisfies our reading of that source.

It assumes a `fastboot boot` on an unlocked phone with dtbo erased on the active slot. Left out: AVB, which continues when
unlocked unless vbmeta itself is unusable (VerifiedBoot.c); MDTP; overlays from a valid dtbo; the UNCOMPRESSED_IMG path;
and what depends on fuses or firmware, namely DeviceTreeCompatible's ID match, UpdateGranuleInfo and UpdatePartialGoodsNode.
With no ID match to go on, this always takes the stricter single appended DTB path.
"""
import argparse
from collections import namedtuple
import json
import os
from pathlib import Path
import struct
import sys
import zlib
import fdt

U32 = 0xffffffff
BASE = 0x80000000  # BaseMem reads the RAM partition table. Not read directly; the device tree and Renegade agree.
KERNEL_ADDR = BASE | 0x00080000  # PcdGet32 (KernelLoadAddress), QcomModulePkg.dec, whatever text_offset says.
TAGS_ADDR = BASE | 0x03200000  # TagsAddress
RAMDISK_ADDR = BASE | 0x03400000  # RamdiskLoadAddress
RAMDISK_END = BASE | 0x05700000  # RamdiskEndAddress
KERNEL_LIMIT = TAGS_ADDR - KERNEL_ADDR
DTB_LIMIT = RAMDISK_ADDR - TAGS_ADDR
RAMDISK_LIMIT = RAMDISK_END - RAMDISK_ADDR
MAX_DOWNLOAD = 512 * 1024 * 1024  # MAX_DOWNLOAD_SIZE, FastbootCmds2.h
SIGACTUAL = 4096  # FastbootCmds2.h
HEADER_SIZE = 1632  # sizeof (boot_img_hdr), BootImage.h
MAX_PAGE = 4096  # BOOT_IMG_MAX_PAGE_SIZE, BootImage.h
ARM64_MAGIC = b'ARM\x64'  # KERNEL64_HDR_MAGIC, BootImage.h
DTB_PAD = 2048  # DTB_PAD_SIZE, UpdateDeviceTree.c
# What UEFI's DisplaySplashBufferInfo should hold, from Linux's tree. Unconfirmed on a phone.
SPLASH = 0x9d400000, 0x02400000

Loaded = namedtuple('Loaded', 'image dtb appended_dtb ramdisk ram')


class Rejected(Exception):
    """Why ABL refuses. after_usb: fastboot has already said OKAY and stopped USB, so the phone just disconnects."""

    def __init__(self, function, reason, after_usb):
        super().__init__(f'{function}: {reason}')
        self.after_usb = after_usb


def _early(function, reason):
    return Rejected(function, reason, False)


def _late(function, reason):
    return Rejected(function, reason, True)


def _add_of(a, b):
    """ADD_OF, LinuxLoaderLib.h: zero on 32-bit overflow."""
    return a + b if U32 - b > a else 0


def _round_to_page(x, page):
    """ROUND_TO_PAGE, BootLinux.h, called with PageSize - 1."""
    return _add_of(x, page - 1) & ~(page - 1) & U32


def check_header(img):
    """The checks fastboot makes and can still report. Returns (kernel size, ramdisk size, page size, cmdline)."""
    # CmdDownload, FastbootCmds.c.
    if len(img) > MAX_DOWNLOAD:
        raise _early('CmdDownload', 'Requested download size is more than max allowed')
    # CmdBoot, FastbootCmds.c.
    if len(img) < HEADER_SIZE:
        raise _early('CmdBoot', 'Invalid Boot image Header')
    # CheckImageHeader, BootLinux.c, called by CmdBoot and again by LoadImageAndAuthVB2. BootIntoRecovery is false for both,
    # so nothing looks at the header version or the v1 recovery_dtbo and header_size fields. Load addresses go unread too.
    magic, kernel_size, _, ramdisk_size, _, _, _, _, page_size = struct.unpack_from('<8s8I', img)
    if magic != b'ANDROID!':
        raise _early('CheckImageHeader', 'Invalid boot image header')
    if not kernel_size or not page_size:
        raise _early('CheckImageHeader', f'Invalid image Sizes: KernelSize {kernel_size}, PageSize {page_size}')
    if page_size > MAX_PAGE:
        raise _early('CheckImageHeader', f'Invalid image pagesize: {page_size}')
    kernel_actual = _round_to_page(kernel_size, page_size)
    if not kernel_actual:
        raise _early('CheckImageHeader', f'Integer Overflow: Kernel Size = {kernel_size}')
    ramdisk_actual = _round_to_page(ramdisk_size, page_size)
    if ramdisk_size and not ramdisk_actual:
        raise _early('CheckImageHeader', f'Integer Overflow: Ramdisk Size = {ramdisk_size}')
    actual = _add_of(page_size, kernel_actual)
    if not actual:
        raise _early('CheckImageHeader', f'Integer Overflow: Actual Kernel size = {kernel_actual}')
    actual = _add_of(actual, ramdisk_actual)
    if not actual:
        raise _early('CheckImageHeader', f'Integer Overflow: RamdiskActual={ramdisk_actual}')
    # CmdBoot, FastbootCmds.c.
    if actual > len(img):
        raise _early('CmdBoot', f'BootImage is Incomplete: header needs {actual} bytes, got {len(img)}')
    if ((MAX_DOWNLOAD - ((actual - SIGACTUAL) & U32)) & U32) < page_size:
        raise _early('CmdBoot', 'BootImage: Size os greater than boot image buffer can hold')
    # CmdBoot forces the terminator; extra_cmdline goes unread.
    return kernel_size, ramdisk_size, page_size, bytes(img[64:64 + 511]).split(b'\0', 1)[0]


def _decompress(blob):
    """decompress, Decompress.c: raw inflate after a 10-byte header and optional name. Returns (image, end of gzip)."""
    if len(blob) <= 10:
        raise _late('decompress', 'the input data is not a gzip package')
    if KERNEL_LIMIT <= len(blob):
        raise _late('decompress', f'the available length {KERNEL_LIMIT} of out_buf is not enough, need {len(blob)}')
    at = 10
    if blob[3] & 8:  # Other flags aren't skipped, so inflate fails on what they add.
        for _ in range(256):
            at += 1
            if at > len(blob):
                raise _late('decompress', 'header error')
            if not blob[at - 1]:
                break
    stream = zlib.decompressobj(-zlib.MAX_WBITS)
    try:
        image = stream.decompress(blob[at:], KERNEL_LIMIT)
    except zlib.error:
        raise _late('decompress', 'Something went wrong while decompression') from None
    if not stream.eof:
        reason = 'Output buffer full' if len(image) >= KERNEL_LIMIT else 'Something went wrong while decompression'
        raise _late('decompress', reason)
    # next_in - in_buf + 8. The footer's CRC and size go unread.
    return image, len(blob) - len(stream.unused_data) + 8


def gzip_pkg_check(blob):
    """GZipPkgCheck, BootLinux.c. Returns (Image, DTB offset in the kernel blob)."""
    # is_gzip_package, Decompress.c.
    if len(blob) >= 10 and blob[:3] == b'\x1f\x8b\x08':
        image, dtb_offset = _decompress(blob)
        if len(image) <= 8:  # sizeof (struct kernel64_hdr *), a pointer.
            raise _late('GZipPkgCheck', 'Decompress kernel size is smaller than image header size')
    elif blob[:16] == b'UNCOMPRESSED_IMG':
        raise _late('GZipPkgCheck', 'UNCOMPRESSED_IMG path not simulated; the notes could not confirm OnePlus has it')
    else:
        # A raw arm64 Image stops at the DTB check, with offset 0, and would never have been copied to the load address.
        image, dtb_offset = blob, 0
    if image[56:60] != ARM64_MAGIC:
        raise _late('GZipPkgCheck', 'no ARM64 magic: ABL would take its 32-bit path and enter this as AArch32')
    image_size = struct.unpack_from('<Q', image, 16)[0]
    if KERNEL_ADDR + image_size >= TAGS_ADDR:
        raise _late('GZipPkgCheck', f'Dtb header can get corrupted due to runtime kernel size: image_size {image_size}')
    return image, dtb_offset


def _is_fdt(img, at):
    """fdt_check_header: magic and versions, as upstream libfdt has it. ABL's own copy of libfdt wasn't read."""
    if at + 40 > len(img):
        return False
    magic, _, _, _, _, version, compatible = struct.unpack_from('>7I', img, at)
    return magic == fdt.MAGIC and version >= 2 and compatible <= 0x11


def appended_dtb(img, page_size, kernel_size, dtb_offset):
    """DTBImgCheckAndAppendDT, BootLinux.c, with no valid dtbo and DeviceTreeAppended finding no ID match."""
    function = 'DTBImgCheckAndAppendDT'
    if dtb_offset >= kernel_size:
        raise _late(function, 'Dtb offset goes beyond the kernel size')
    at = page_size + dtb_offset
    if not _is_fdt(img, at):
        raise _late(function, 'Error: Appended Device Tree blob not found')
    total = struct.unpack_from('>I', img, at + 4)[0]
    if kernel_size - dtb_offset < total:
        raise _late(function, 'Dtb offset goes beyond the kernel size')
    if _is_fdt(img, at + total):
        raise _late(function, 'Not the single appended DTB')
    # DeviceTreeAppended, LocateDeviceTree.c, refuses this on an ID match. The single-DTB path then copies it regardless,
    # and LoadAddrAndDTUpdate's ramdisk copy lands on the end of it.
    if total > DTB_LIMIT:
        raise _late('DeviceTreeAppended', f'Tag size is over the limit: {total}')
    return bytes(img[at:at + total])


def final_cmdline(cmdline):
    """UpdateCmdLineParams, UpdateCmdLine.c, and AppendVBCommonCmdLine, VerifiedBoot.c. Values stand in for firmware's."""
    final = cmdline + (b' androidboot.verifiedbootstate=orange androidboot.keymaster=1 '
                       b' androidboot.bootdevice=1d84000.ufshc androidboot.serialno=00000000 androidboot.baseband=msm')
    # CmdBoot resets BootDevImage before BootLinux, which sets it again only for a root= in the header's command line.
    if b'root=' not in cmdline:
        final += b' androidboot.slot_suffix=_b skip_initramfs rootwait ro init=/init'
    return final


def ram_layout(gib):
    """Partitions for GetRamPartitions. ABL has them from firmware; the split at 4 GiB is a guess, like fajita-abl-a's."""
    size = gib << 30
    low = min(size, 0x80000000)
    return [(BASE, low)] + ([(0x100000000, size - low)] if size > low else [])


def _check_header_ext(dtb):
    """fdt_check_header_ext, UpdateDeviceTree.c. Offsets and sizes, which fdt_check_header doesn't look at."""
    total, off_struct, off_strings, off_reserves = struct.unpack_from('>4I', dtb, 4)
    size_strings, size_struct = struct.unpack_from('>2I', dtb, 32)
    return (0 < _add_of(off_struct, size_struct) <= total and 0 < _add_of(off_strings, size_strings) <= total and
            off_reserves <= total)


def update_device_tree(dtb, cmdline, ramdisk_size, ram):
    """UpdateDeviceTree, UpdateDeviceTree.c. Returns the edited, packed tree."""
    function = 'UpdateDeviceTree'
    if not _is_fdt(dtb, 0) or not _check_header_ext(dtb):
        raise _late(function, 'ERROR: Invalid device tree header ...')
    try:
        tree = fdt.parse(dtb)  # Stricter than libfdt, which would fail later or differently on a malformed tree.
    except fdt.InvalidDTB as error:
        raise _late(function, f'malformed tree: {error}') from None
    memory = tree.find('/memory')
    if memory is None:
        raise _late(function, 'ERROR: Could not find memory node ...')
    # QueryMemoryCellSize.
    for name in ('#address-cells', '#size-cells'):
        if not tree.root.props.get(name):
            raise _late('QueryMemoryCellSize', f'Error finding {name} property')
    address_cells = struct.unpack_from('>I', tree.root.props['#address-cells'])[0]
    size_cells = struct.unpack_from('>I', tree.root.props['#size-cells'])[0]
    if not 1 <= address_cells <= 2 or not 1 <= size_cells <= 2:
        raise _late('QueryMemoryCellSize', f'Error unsupported cell size value: {address_cells} {size_cells}')
    if address_cells != size_cells:
        raise _late('QueryMemoryCellSize', 'Mismatch memory address cell and size cell size')
    # dev_tree_add_mem_info and dev_tree_add_mem_infoV64: the first partition replaces reg, later ones append.
    form, mask = ('>I', U32) if address_cells == 1 else ('>Q', 2 ** 64 - 1)
    memory.set('reg', b''.join(struct.pack(form, value & mask) for entry in ram for value in entry))
    # UpdateSplashMemInfo: only with a reg of exactly four cells. Failure here is ignored, as UpdateDeviceTree does.
    splash = tree.find('/reserved-memory/splash_region')
    if splash is not None and len(splash.props.get('reg', b'')) == 16:
        splash.set('reg', struct.pack('>4I', 0, SPLASH[0], 0, SPLASH[1]))
    chosen = tree.find('/chosen')
    if chosen is None:
        raise _late(function, 'ERROR: Could not find chosen node ...')
    # fdt_appendprop_string: a bootargs already in the tree stays, ahead of a NUL, where a C string reader misses ABL's.
    chosen.set('bootargs', chosen.props.get('bootargs', b'') + cmdline + b'\0')
    # GetKaslrSeed, then fdt_appendprop_u64. Nothing adds an rng-seed.
    chosen.set('kaslr-seed', chosen.props.get('kaslr-seed', b'') + os.urandom(8))
    if ramdisk_size:
        chosen.set('linux,initrd-start', struct.pack('>Q', RAMDISK_ADDR))
        chosen.set('linux,initrd-end', struct.pack('>Q', RAMDISK_ADDR + ramdisk_size))
    # UpdateFstabNode needs /firmware/android/fstab, which dross's trees don't have. pack() stands for fdt_pack.
    edited = tree.pack()
    # LoadAddrAndDTUpdate copies the ramdisk after this, over the tail of a tree that grew past RamdiskLoadAddress. ABL
    # doesn't notice; the kernel would see a corrupt tree.
    if ramdisk_size and len(edited) > DTB_LIMIT:
        raise _late('LoadAddrAndDTUpdate', f'edited DTB of {len(edited)} bytes runs into the ramdisk')
    return edited


def load(img, ram_gib):
    """BootLinux, BootLinux.c, in its order. Raises Rejected, or returns what ABL leaves in memory."""
    kernel_size, ramdisk_size, page_size, cmdline = check_header(img)
    blob = bytes(img[page_size:page_size + kernel_size])
    image, dtb_offset = gzip_pkg_check(blob)
    dtb = appended_dtb(img, page_size, kernel_size, dtb_offset)
    # LoadAddrAndDTUpdate.
    if RAMDISK_LIMIT < ramdisk_size:
        raise _late('LoadAddrAndDTUpdate', f'Error: Ramdisk size is over the limit: {ramdisk_size}')
    ram = ram_layout(ram_gib)
    edited = update_device_tree(dtb, final_cmdline(cmdline), ramdisk_size, ram)
    ramdisk_at = page_size + _round_to_page(kernel_size, page_size)
    return Loaded(image, edited, dtb, bytes(img[ramdisk_at:ramdisk_at + ramdisk_size]), ram)


def write(loaded, directory):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / 'Image').write_bytes(loaded.image)
    (directory / 'dtb').write_bytes(loaded.dtb)
    (directory / 'ramdisk').unlink(missing_ok=True)
    if loaded.ramdisk:
        (directory / 'ramdisk').write_bytes(loaded.ramdisk)
    manifest = {'entry': KERNEL_ADDR, 'dtb_addr': TAGS_ADDR,
                'initrd_addr': RAMDISK_ADDR if loaded.ramdisk else None, 'initrd_size': len(loaded.ramdisk),
                'ram': [{'base': base, 'size': size} for base, size in loaded.ram]}
    (directory / 'load.json').write_text(json.dumps(manifest, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__.split('\n', 1)[0])
    parser.add_argument('image', type=Path)
    parser.add_argument('output', type=Path, help='Directory for Image, dtb, ramdisk and load.json.')
    parser.add_argument('--ram-gib', type=int, default=8, help='RAM to put in /memory (default: %(default)s).')
    args = parser.parse_args()
    if args.ram_gib < 1:
        parser.error('--ram-gib must be at least 1')
    try:
        write(load(args.image.read_bytes(), args.ram_gib), args.output)
    except Rejected as error:
        seen = 'after OKAY; USB is stopped, so the phone disconnects' if error.after_usb else 'fastboot reports FAILED'
        sys.exit(f'abl_sim: rejected by {error} ({seen})')
    print(f'{args.image}: accepted. Entry {KERNEL_ADDR:#x}, x0 {TAGS_ADDR:#x}; wrote {args.output}')
