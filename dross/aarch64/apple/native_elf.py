"""Strict native AArch64 ELF inventory for immutable package inputs; no execution."""
import hashlib
import struct


def inspect(data, *, native=True, loadable=False):
    """loadable: a driver module (toolchain/driver-module) that programs map but nothing runs, so it has no entry."""
    if (len(data) < 64 or data[:7] != b'\x7fELF\x02\x01\x01'
            or struct.unpack_from('<H', data, 18)[0] != 183
            or struct.unpack_from('<H', data, 16)[0] not in ((2,) if native else (2, 3))
            or struct.unpack_from('<H', data, 52)[0] != 64):
        raise ValueError('expected static AArch64 executable')
    entry, phoff = struct.unpack_from('<QQ', data, 24)
    width, count = struct.unpack_from('<HH', data, 54)
    if width != 56 or not 0 < count <= 128 or phoff < 64 or phoff + width * count > len(data):
        raise ValueError('invalid native ELF headers')
    loads = []
    for n in range(count):
        kind, flags, offset, va, pa, size, memory, align = struct.unpack_from('<IIQQQQQQ', data, phoff + n * width)
        if native and kind in (2, 3):
            raise ValueError('dynamic native executable')
        if kind != 1:
            continue
        if (not memory or size > memory or offset + size > len(data) or (native and va < 4096)
                or va + memory >= 2**64 or flags & ~7 or flags & 3 == 3
                or align not in (0, 1) and (align & (align - 1) or (va - offset) % align)
                or any(va < old['address'] + old['memory_bytes'] and old['address'] < va + memory for old in loads)):
            raise ValueError('invalid native ELF load')
        loads.append({'address': va, 'bytes': size, 'memory_bytes': memory, 'flags': flags,
                      'sha256': hashlib.sha256(data[offset:offset + size]).hexdigest()})
    if loadable:
        if native or entry or not any(load['flags'] & 1 for load in loads):
            raise ValueError('driver module must be a hosted object with code and no entry')
    elif not loads or not any(load['flags'] & 1 and load['address'] <= entry < load['address'] + load['memory_bytes'] for load in loads):
        raise ValueError('native entry outside executable load')
    return {'class': 'driver-module' if loadable else 'native-static' if native else 'hosted', 'sha256': hashlib.sha256(data).hexdigest(), 'bytes': len(data), 'entry': entry, 'loads': loads}
