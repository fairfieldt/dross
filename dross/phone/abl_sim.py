#!/usr/bin/env python3
"""Check a boot image as OnePlus's ABL does, then load it the way ABL would.

Rules with a hex address come from an offline read of the 11.1.2.2 ABL, results/oneplus-6t/firmware/abl-findings.md. Those
without one come from the source that read found still fits, Qualcomm's LA.UM.7.3.c25-02600-sdm845.0, in
QcomModulePkg/Library/BootLib/ unless another file is named. None of it has been checked against a phone.

It assumes a `fastboot boot` of this build on an unlocked phone with dtbo erased on the active slot. Left out: AVB, which
continues when unlocked unless vbmeta itself is unusable (VerifiedBoot.c); MDTP; overlays from a valid dtbo; and what depends
on fuses or firmware, namely DeviceTreeCompatible's ID match, the DTB edits for /mem-offline, demura and partial goods. With
no ID match to go on, this takes the single appended DTB path, the only one that fits gzip in header v0 or v1. So the wrapper
and headers v2 and v3, which need an ID match to land on their DTB, are refused as not simulated.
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
KERNEL_ADDR = BASE + 0x80000  # 0x255c8-0x25614, whatever text_offset says: that field is never read.
KERNEL_END = BASE + 0x5600000  # 0x54510
DTB_ROOM = 0x200000  # 0x2569c, plus a page.
PAGE = 4096
BUDGET = KERNEL_END - KERNEL_ADDR - DTB_ROOM - 2 * PAGE  # 0x537e000, 83.49 MiB, for image_size and the rounded ramdisk.
MAX_DOWNLOAD = 512 * 1024 * 1024  # MAX_DOWNLOAD_SIZE, FastbootCmds2.h
SIGACTUAL = 4096  # FastbootCmds2.h
HEADER_SIZE = 1632  # sizeof (boot_img_hdr), BootImage.h
MAX_PAGE = 4096  # BOOT_IMG_MAX_PAGE_SIZE, BootImage.h
ARM64_MAGIC = b'ARM\x64'  # KERNEL64_HDR_MAGIC, BootImage.h
DTB_PAD = 2048  # DTB_PAD_SIZE, UpdateDeviceTree.c
# What UEFI's DisplaySplashBufferInfo should hold, from Linux's tree. Unconfirmed on a phone.
SPLASH = 0x9d400000, 0x02400000

Loaded = namedtuple('Loaded', 'image dtb appended_dtb ramdisk ram dtb_addr ramdisk_addr')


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


def layout(ramdisk_size, page=PAGE):
    """Ramdisk and DTB addresses, down from the kernel region's end, so both move with the ramdisk (0x25670-0x256a8)."""
    ramdisk = KERNEL_END - (((ramdisk_size + page - 1) & -page) + page)
    return ramdisk, ramdisk - (DTB_ROOM + page)


def check_header(img):
    """The checks fastboot makes and can still report. Returns (kernel size, ramdisk size, page size, version, cmdline)."""
    # CmdDownload, FastbootCmds.c.
    if len(img) > MAX_DOWNLOAD:
        raise _early('CmdDownload', 'Requested download size is more than max allowed')
    # CmdBoot, FastbootCmds.c.
    if len(img) < HEADER_SIZE:
        raise _early('CmdBoot', 'Invalid Boot image Header')
    # CheckImageHeader, BootLinux.c, called by CmdBoot and again by LoadImageAndAuthVB2. BootIntoRecovery is false for both,
    # so nothing looks at the v1 recovery_dtbo and header_size fields. Load addresses go unread too.
    magic, kernel_size, _, ramdisk_size, _, _, _, _, page_size, version = struct.unpack_from('<8s9I', img)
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
    return kernel_size, ramdisk_size, page_size, version, bytes(img[64:64 + 511]).split(b'\0', 1)[0]


def _decompress(blob, limit):
    """decompress, Decompress.c: raw inflate after a 10-byte header and optional name. Returns (image, end of gzip)."""
    if len(blob) <= 10:
        raise _late('decompress', 'the input data is not a gzip package')
    if limit <= len(blob):
        raise _late('decompress', f'the available length: {limit} of out_buf is not enough, need {len(blob)}')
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
        image = stream.decompress(blob[at:], limit)
    except zlib.error:
        raise _late('decompress', 'Something went wrong while decompression') from None
    if not stream.eof:
        reason = 'Output buffer full' if len(image) >= limit else 'Something went wrong while decompression'
        raise _late('decompress', reason)
    # next_in - in_buf + 8. The footer's CRC and size go unread.
    return image, len(blob) - len(stream.unused_data) + 8


def gzip_pkg_check(blob, limit):
    """GZipPkgCheck, BootLinux.c. limit is dtb - kernel (0x258fc, 0x259cc). Returns (Image, DTB offset in the kernel blob)."""
    # is_gzip_package, Decompress.c.
    if len(blob) >= 10 and blob[:3] == b'\x1f\x8b\x08':
        image, dtb_offset = _decompress(blob, limit)
        if len(image) <= 8:  # sizeof (struct kernel64_hdr *), a pointer.
            raise _late('GZipPkgCheck', 'Decompress kernel size is smaller than image header size')
    elif blob[:16] == b'UNCOMPRESSED_IMG':
        raise _late('GZipPkgCheck', 'UNCOMPRESSED_IMG wrapper not simulated: it needs a DTB that matches on IDs')
    else:
        # A raw arm64 Image is copied, unlike in the reference (0x2599c-0x259b4), but its DTB offset stays 0.
        image, dtb_offset = blob, 0
    if image[56:60] != ARM64_MAGIC:
        raise _late('GZipPkgCheck', 'no ARM64 magic: ABL would take its 32-bit path and enter this as AArch32')
    image_size = struct.unpack_from('<Q', image, 16)[0]
    if image_size > limit:
        raise _late('GZipPkgCheck', f'DTB header can get corrupted due to runtime kernel size: image_size {image_size}')
    return image, dtb_offset


def _is_fdt(img, at):
    """fdt_check_header: magic and versions, as upstream libfdt has it. ABL's own copy of libfdt wasn't read."""
    if at + 40 > len(img):
        return False
    magic, _, _, _, _, version, compatible = struct.unpack_from('>7I', img, at)
    return magic == fdt.MAGIC and version >= 2 and compatible <= 0x11


def appended_dtb(img, page_size, kernel_size, dtb_offset):
    """DTBImgCheckAndAppendDT, BootLinux.c, 0x25fc4-0x26568, with no valid dtbo and DeviceTreeAppended finding no ID match."""
    function = 'DTBImgCheckAndAppendDT'
    if dtb_offset >= kernel_size:
        raise _late(function, 'Dtb offset goes beyond the image size')
    at = page_size + dtb_offset
    if not _is_fdt(img, at):
        # Offset 0 is a raw Image in v0 or v1: DeviceTreeAppended logs this, then the kernel itself is tested as a tree.
        reason = 'DTB offset is NULL. ' if not dtb_offset else ''
        raise _late(function, reason + 'Error: Device Tree blob not found')
    total = struct.unpack_from('>I', img, at + 4)[0]
    if kernel_size - dtb_offset < total:
        raise _late(function, 'Dtb offset goes beyond the image size')
    if _is_fdt(img, at + total):
        raise _late(function, 'Not the single appended DTB')
    # DeviceTreeAppended, LocateDeviceTree.c, refuses this on an ID match. The single-DTB path then copies it regardless,
    # and LoadAddrAndDTUpdate's ramdisk copy lands on the end of it.
    if total > DTB_ROOM + page_size:
        raise _late('DeviceTreeAppended', f'Tag size is over the limit: {total}')
    return bytes(img[at:at + total])


def final_cmdline(cmdline):
    """UpdateCmdLineParams, UpdateCmdLine.c, and AppendVBCommonCmdLine, VerifiedBoot.c. Values stand in for firmware's, and
    AppendOemCmdLine's many additions (strings from 0x5af00) are left out, since nothing in dross reads them."""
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


def _append(node, name, value):
    """fdt_appendprop: a new property goes first in the node, an existing one grows."""
    node.set(name, node.props.get(name, b'') + value)


def update_device_tree(dtb, cmdline, ramdisk_size, ram, ramdisk_addr, room):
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
    # 0x2b920-0x2c0a4. The binary allows at most 2 channels of 2 ranks. These values are invented; firmware has the real ones.
    _append(memory, 'ddr_device_type', struct.pack('>I', 7))
    for channel in range(2):
        _append(memory, f'ddr_device_rank_ch{channel}', struct.pack('>I', 2))
        for rank in range(2):
            _append(memory, f'ddr_device_hbb_ch{channel}_rank{rank}', struct.pack('>I', 15))
    # UpdateSplashMemInfo: only with a reg of exactly four cells. Failure here is ignored, as UpdateDeviceTree does.
    splash = tree.find('/reserved-memory/splash_region')
    if splash is not None and len(splash.props.get('reg', b'')) == 16:
        splash.set('reg', struct.pack('>4I', 0, SPLASH[0], 0, SPLASH[1]))
    chosen = tree.find('/chosen')
    if chosen is None:
        raise _late(function, 'ERROR: Could not find chosen node ...')
    # fdt_appendprop_string, 0x2c1a0: a bootargs already in the tree stays, ahead of a NUL, where a C string reader misses ABL's.
    _append(chosen, 'bootargs', cmdline + b'\0')
    # 64 appends of 8 bytes, 0x2c318-0x2c3b8. Fresh here, but no substitute for a phone's: it only stands in for firmware's RNG.
    _append(chosen, 'rng-seed', os.urandom(512))
    # GetKaslrSeed, 0x2c42c-0x2c55c.
    _append(chosen, 'kaslr-seed', os.urandom(8))
    if ramdisk_size:
        chosen.set('linux,initrd-start', struct.pack('>Q', ramdisk_addr))
        chosen.set('linux,initrd-end', struct.pack('>Q', ramdisk_addr + ramdisk_size))
    # UpdateFstabNode needs /firmware/android/fstab, which dross's trees don't have. pack() stands for fdt_pack.
    edited = tree.pack()
    # LoadAddrAndDTUpdate copies the ramdisk after this, over the tail of a tree that grew past the ramdisk's address. ABL
    # doesn't notice; the kernel would see a corrupt tree.
    if ramdisk_size and len(edited) > room:
        raise _late('LoadAddrAndDTUpdate', f'edited DTB of {len(edited)} bytes runs into the ramdisk')
    return edited


def load(img, ram_gib):
    """BootLinux, BootLinux.c, in its order. Raises Rejected, or returns what ABL leaves in memory."""
    kernel_size, ramdisk_size, page_size, version, cmdline = check_header(img)
    if version >= 2:
        raise _late('BootLinux', f'header v{version} not simulated: it needs a DTB that matches on IDs (0x25bf8, 0x25d08)')
    ramdisk_addr, dtb_addr = layout(ramdisk_size, page_size)
    if dtb_addr <= KERNEL_ADDR:  # 0x256a4
        raise _late('BootLinux', f'Not Enough space left to load kernel image: ramdisk of {ramdisk_size} bytes')
    blob = bytes(img[page_size:page_size + kernel_size])
    image, dtb_offset = gzip_pkg_check(blob, dtb_addr - KERNEL_ADDR)
    dtb = appended_dtb(img, page_size, kernel_size, dtb_offset)
    ram = ram_layout(ram_gib)
    edited = update_device_tree(dtb, final_cmdline(cmdline), ramdisk_size, ram, ramdisk_addr, ramdisk_addr - dtb_addr)
    ramdisk_at = page_size + _round_to_page(kernel_size, page_size)
    ramdisk = bytes(img[ramdisk_at:ramdisk_at + ramdisk_size])
    return Loaded(image, edited, dtb, ramdisk, ram, dtb_addr, ramdisk_addr)


def write(loaded, directory):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / 'Image').write_bytes(loaded.image)
    (directory / 'dtb').write_bytes(loaded.dtb)
    (directory / 'ramdisk').unlink(missing_ok=True)
    manifest = {'kernel': 'Image', 'kernel_entry': KERNEL_ADDR, 'dtb': 'dtb', 'dtb_addr': loaded.dtb_addr,
                'ram': [{'base': base, 'size': size} for base, size in loaded.ram]}
    if loaded.ramdisk:
        (directory / 'ramdisk').write_bytes(loaded.ramdisk)
        manifest.update(initrd='ramdisk', initrd_addr=loaded.ramdisk_addr)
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
        loaded = load(args.image.read_bytes(), args.ram_gib)
    except Rejected as error:
        seen = 'after OKAY; USB is stopped, so the phone disconnects' if error.after_usb else 'fastboot reports FAILED'
        sys.exit(f'abl_sim: rejected by {error} ({seen})')
    write(loaded, args.output)
    print(f'{args.image}: accepted. Entry {KERNEL_ADDR:#x}, x0 {loaded.dtb_addr:#x}; wrote {args.output}')
