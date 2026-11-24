"""Bound an uncompressed AArch64 Image by its declared in-memory size."""

VERSION = 'aarch64-image-reservation-v1'
PATH = 'proxyclient/tools/linux.py'
ORIGINAL = 'kernel_size = 512 * 1024 * 1024\n'
REPLACEMENT = '''kernel_size = 512 * 1024 * 1024
# An uncompressed AArch64 Image declares its full footprint, including BSS.
# Keep the upstream decompression/legacy reserve for every other payload.
if args.compression == 'none' and payload[56:60] == b'ARM\\x64':
    declared_size = int.from_bytes(payload[16:24], 'little')
    if declared_size:
        kernel_size = max(len(payload), declared_size)
'''


def patch_sources(originals):
    result = dict(originals)
    source = originals[PATH]
    if source.count(ORIGINAL) != 1:
        raise ValueError('Pinned m1n1 kernel reservation changed')
    result[PATH] = source.replace(ORIGINAL, REPLACEMENT)
    return result
