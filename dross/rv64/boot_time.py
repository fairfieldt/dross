"""Fresh public wall-clock metadata at the final RAM-only boot handoff."""
import re
import struct
import time
from fdt_entropy import _parse

PROPERTY = 'dross,boot-epoch'
MAX_EPOCH = (2**64 - 1) // 1_000_000_000


def validate_epoch(epoch):
    if type(epoch) is not int or not 0 < epoch <= MAX_EPOCH:
        raise ValueError('invalid boot UTC epoch')
    return epoch


def with_boot_time(blob, epoch):
    """Return a validated private DTB with only the UTC property replaced.

    Firmware entropy, if present, remains private in the returned buffer. The
    caller owns temporary-file protection/removal and must not archive the DTB.
    """
    validate_epoch(epoch)
    cpu, reserve_span, tree_span, string_span, insert, _, root_end = _parse(blob)
    reserves = blob[slice(*reserve_span)]
    tree = blob[slice(*tree_span)]
    strings = blob[slice(*string_span)]
    # The shared validator has already checked every node/property boundary and
    # uniqueness. Locate only this property's old span to preserve every other
    # property byte, including private entropy.
    stack, old, at = [], None, 0
    while at < len(tree):
        start = at
        token, = struct.unpack_from('>I', tree, at)
        at += 4
        if token == 1:
            end = tree.index(0, at)
            stack.append(bytes(tree[at:end]).decode('ascii'))
            at = (end + 4) & ~3
        elif token == 2:
            stack.pop()
        elif token == 3:
            size, name = struct.unpack_from('>II', tree, at)
            end = strings.index(0, name)
            at = (at + 8 + size + 3) & ~3
            if stack == ['', 'chosen'] and bytes(strings[name:end]) == PROPERTY.encode():
                old = start, at
        elif token == 9:
            break
    prop = struct.pack('>IIIQ', 3, 8, len(strings), epoch)
    if insert is None:
        chosen = struct.pack('>I', 1) + b'chosen\0\0' + prop + struct.pack('>I', 2)
        updated = tree[:root_end] + chosen + tree[root_end:]
    elif old is None:
        updated = tree[:insert] + prop + tree[insert:]
    else:
        lo, hi = old
        updated = tree[:lo] + prop + tree[hi:]
    names = strings + PROPERTY.encode() + b'\0'
    tree_start = 40 + len(reserves)
    strings_start = tree_start + len(updated)
    result = bytearray(struct.pack('>10I', 0xd00dfeed, strings_start + len(names),
                                  tree_start, strings_start, 40, 17, 16, cpu,
                                  len(names), len(updated)))
    result.extend(reserves)
    result.extend(updated)
    result.extend(names)
    _parse(result)
    return result


def readback_matches(reply, epoch):
    # U-Boot's property printer omits DTS's trailing semicolon. Require an
    # exact assignment line and accept either printed form; do not accept a
    # substring of an error/echo line or ambiguous duplicate assignments.
    pattern = rb'\s*dross,boot-epoch\s*=\s*<\s*(?:0x)?([0-9a-fA-F]{1,8})\s+(?:0x)?([0-9a-fA-F]{1,8})\s*>\s*;?\s*'
    values = [match.groups() for line in reply.splitlines()
              if (match := re.fullmatch(pattern, line)) is not None]
    return len(values) == 1 and (int(values[0][0], 16) << 32 | int(values[0][1], 16)) == epoch


def install_boot_time(console, dtb, *, epoch=None):
    """Set and verify UTC seconds after uploads, immediately before booti.

    The immutable bundle's epoch is its packaging time, so reusing it cannot
    supply wall time across boots. This modifies only the loaded RAM DTB, never
    persistent firmware or media. UTC is public; entropy handling is separate.
    """
    if epoch is None:
        epoch = time.time_ns() // 1_000_000_000
    validate_epoch(epoch)
    if type(dtb) is not int or dtb < 0 or dtb % 8:
        raise ValueError('invalid RAM DTB address')
    commands = [f'fdt addr 0x{dtb:x}', 'fdt resize 0x40',
                f'fdt set /chosen {PROPERTY} <0x{epoch >> 32:08x} 0x{epoch & 0xffffffff:08x}>']
    for command in commands:
        if b'FDT_ERR' in console.command(command):
            raise RuntimeError('boot UTC property failed; not booting')
    if not readback_matches(console.command(f'fdt print /chosen {PROPERTY}'), epoch):
        raise RuntimeError('boot UTC read back wrong; not booting')
    return epoch
