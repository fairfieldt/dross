"""Validate and add a fresh standard /chosen/rng-seed to a private RAM DTB.

This module never generates a reusable seed file, logs seed bytes, or changes a
kernel Image. Callers must keep input/output private and destroy temporary files.
"""
import struct

MAX_DTB = 2 * 1024 * 1024


class InvalidDTB(ValueError):
    pass


def _word(blob, offset, limit):
    if offset < 0 or offset + 4 > limit:
        raise InvalidDTB('truncated FDT word')
    return struct.unpack_from('>I', blob, offset)[0]


def _cstring(blob, start, limit):
    if not 0 <= start < limit:
        raise InvalidDTB('invalid FDT string offset')
    end = blob.find(b'\0', start, limit)
    if end < 0:
        raise InvalidDTB('unterminated FDT string')
    try:
        return bytes(blob[start:end]).decode('ascii'), end + 1
    except UnicodeDecodeError:
        raise InvalidDTB('invalid FDT string') from None


def _parse(blob):
    if not 40 <= len(blob) <= MAX_DTB:
        raise InvalidDTB('invalid FDT size')
    magic, total, tree, strings, reserves, version, compatible, cpu, nstrings, ntree = struct.unpack_from('>10I', blob)
    if magic != 0xd00dfeed or not 40 <= total <= len(blob) or version != 17 or compatible > 17:
        raise InvalidDTB('invalid FDT header')
    if any(blob[total:]) or tree < 40 or strings < 40 or reserves < 40 or tree % 4 or reserves % 8:
        raise InvalidDTB('invalid FDT ranges')
    if tree + ntree > total or strings + nstrings > total:
        raise InvalidDTB('invalid FDT block size')
    rend = reserves
    while True:
        if rend + 16 > total:
            raise InvalidDTB('truncated FDT reservations')
        address, size = struct.unpack_from('>QQ', blob, rend)
        rend += 16
        if address == size == 0:
            break
    ranges = [(0, 40), (reserves, rend), (tree, tree + ntree), (strings, strings + nstrings)]
    if any(a < d and c < b for i, (a, b) in enumerate(ranges) for c, d in ranges[i + 1:]):
        raise InvalidDTB('overlapping FDT blocks')
    at, finish = tree, tree + ntree
    stack, paths, properties, children = [], set(), set(), set()
    chosen_insert = seed_span = root_end = None
    ended = False
    while at < finish:
        start = at
        token = _word(blob, at, finish)
        at += 4
        if token == 1:
            name, at = _cstring(blob, at, finish)
            at = (at + 3) & ~3
            if '/' in name or (not stack and (name or paths)) or len(stack) >= 64 or at > finish:
                raise InvalidDTB('invalid FDT node')
            if stack:
                children.add(tuple(stack))
            stack.append(name)
            path = tuple(stack)
            if path in paths:
                raise InvalidDTB('duplicate FDT node')
            paths.add(path)
            if path == ('', 'chosen'):
                chosen_insert = at - tree
        elif token == 2:
            if not stack:
                raise InvalidDTB('unbalanced FDT node')
            if len(stack) == 1:
                root_end = start - tree
            stack.pop()
        elif token == 3:
            if not stack or tuple(stack) in children:
                raise InvalidDTB('invalid FDT property order')
            size = _word(blob, at, finish)
            name_offset = _word(blob, at + 4, finish)
            at += 8
            if at + size > finish or name_offset >= nstrings:
                raise InvalidDTB('invalid FDT property range')
            name, _ = _cstring(blob, strings + name_offset, strings + nstrings)
            key = tuple(stack), name
            if key in properties:
                raise InvalidDTB('duplicate FDT property')
            properties.add(key)
            at = (at + size + 3) & ~3
            if at > finish:
                raise InvalidDTB('invalid FDT property padding')
            if key == (('', 'chosen'), 'rng-seed'):
                seed_span = start - tree, at - tree
        elif token == 4:
            pass
        elif token == 9:
            if stack or root_end is None or any(blob[at:finish]):
                raise InvalidDTB('invalid FDT end')
            ended = True
            break
        else:
            raise InvalidDTB('invalid FDT token')
    if not ended:
        raise InvalidDTB('missing FDT end')
    return cpu, (reserves, rend), (tree, finish), (strings, strings + nstrings), chosen_insert, seed_span, root_end


def with_seed(blob, seed):
    """Return a new bytearray; the caller must wipe both it and the input.

    Only a fresh 32-byte seed is accepted. Existing seed properties are replaced,
    preserving all other node/property bytes and reservation entries.
    """
    if len(seed) != 32 or not any(seed):
        raise InvalidDTB('expected nonzero 32-byte fresh entropy')
    cpu, reserve_span, tree_span, string_span, insert, old_seed, root_end = _parse(blob)
    reserves = bytearray(blob[reserve_span[0]:reserve_span[1]])
    tree = bytearray(blob[tree_span[0]:tree_span[1]])
    strings = bytearray(blob[string_span[0]:string_span[1]])
    prop = chosen = updated = result = None
    returned = False
    try:
        name_offset = len(strings)
        strings.extend(b'rng-seed\0')
        prop = bytearray(struct.pack('>III', 3, 32, name_offset))
        prop.extend(seed)
        if insert is None:
            chosen = bytearray(struct.pack('>I', 1) + b'chosen\0\0')
            chosen.extend(prop)
            chosen.extend(struct.pack('>I', 2))
            updated = tree[:root_end] + chosen + tree[root_end:]
        elif old_seed is None:
            updated = tree[:insert] + prop + tree[insert:]
        else:
            lo, hi = old_seed
            updated = tree[:insert] + prop + tree[insert:lo] + tree[hi:]
        off_reserves = 40
        off_tree = off_reserves + len(reserves)
        off_strings = off_tree + len(updated)
        total = max(len(blob), (off_strings + len(strings) + 3) & ~3)
        if total > MAX_DTB:
            raise InvalidDTB('seeded FDT too large')
        result = bytearray(struct.pack('>10I', 0xd00dfeed, total, off_tree, off_strings, off_reserves, 17, 16, cpu, len(strings), len(updated)))
        result.extend(reserves)
        result.extend(updated)
        result.extend(strings)
        result.extend(bytes(total - len(result)))
        _parse(result)
        returned = True
        return result
    finally:
        # Best effort for known mutable work buffers. Python may retain other
        # temporary/immutable copies; callers must not claim guaranteed erasure.
        for buffer in (reserves, tree, strings, prop, chosen, updated, None if returned else result):
            if buffer is not None:
                buffer[:] = bytes(len(buffer))
