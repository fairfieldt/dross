#!/usr/bin/env python3
"""Pack page-aligned native boot modules for the SBI initrd handover.

--deflate writes the bundle deflated (DROSSRZ1, dross/boot-bundle), for a boot partition too small for it as it is: the
phones' 64 MiB boot_a. The kernel unpacks it at boot; without --deflate the bundle is as it always was."""
import argparse
import os
from pathlib import Path
import struct
import time
import zlib

DEFLATED = b'DROSSRZ1'


def deflate(bundle):
    """A DROSSRV1 bundle deflated, as dross/boot-bundle reads it: magic, the bundle's length, the zlib stream's length,
    a zero word, the stream, zeros to a page boundary."""
    if len(bundle) < 4096 or len(bundle) % 4096 or bundle[:8] != b'DROSSRV1':
        raise ValueError('expected DROSSRV1 bundle')
    stream = zlib.compress(bundle, 9)
    packed = DEFLATED + struct.pack('<QQQ', len(bundle), len(stream), 0) + stream
    return packed + bytes(-len(packed) % 4096)


def inflate(data):
    """The DROSSRV1 bundle in either form."""
    if data[:8] != DEFLATED:
        return data
    size, length, reserved = struct.unpack_from('<QQQ', data, 8)
    bundle = zlib.decompress(data[32:32+length])
    if reserved or len(bundle) != size:
        raise ValueError('damaged DROSSRZ1 bundle')
    return bundle


def unpack(data):
    """Validate the unchanged DROSSRV1 wire format before host-side repackaging. A deflated bundle is unpacked first."""
    data = inflate(data)
    if len(data) < 4096 or data[:8] != b'DROSSRV1':
        raise ValueError('expected DROSSRV1 bundle')
    count = struct.unpack_from('<Q', data, 8)[0]
    if not 0 < count <= 48:
        raise ValueError('invalid module count')
    entries, ranges = {}, []
    for i in range(count):
        at = 16 + i * 80
        raw = data[at:at+64]
        name, separator, padding = raw.partition(b'\0')
        if (not separator or any(padding) or not name or
                any(b not in b'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-' for b in name)):
            raise ValueError('invalid module name')
        name = name.decode('ascii')
        offset, size = struct.unpack_from('<QQ', data, at+64)
        end = offset + (size + 4095) // 4096 * 4096
        if (name in entries or offset < 4096 or offset % 4096 or not size or end > len(data)
                or any(offset < hi and end > lo for lo, hi in ranges)):
            raise ValueError('invalid module extent or duplicate name')
        entries[name] = data[offset:offset+size]
        ranges.append((offset, end))
    return entries


def pack(output, modules, *, include_entropy=True, compress=False):
    entries = [(name, Path(path).read_bytes()) for name, path in modules]
    if include_entropy:
        entries.append(('entropy.seed', os.urandom(32)))
    elif any(name == 'entropy.seed' for name, _ in entries):
        raise ValueError('external entropy must come from the boot loader')
    entries.append(('boot-epoch', str(int(time.time())).encode()))
    encoded = encode(entries)
    if compress:
        encoded = deflate(encoded)
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = output.with_suffix(output.suffix + '.tmp')
    temporary.write_bytes(encoded)
    temporary.replace(output)


def check_init_conf(entries):
    """An init.conf packed here must fit init's fixed capacities and line order (user/init/tools/init_conf_check.py)."""
    import importlib.util
    path = Path(__file__).resolve().parents[1] / 'user/init/tools/init_conf_check.py'
    spec = importlib.util.spec_from_file_location('init_conf_check', path)
    checker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(checker)
    for name, data in entries:
        if name == 'init.conf':
            errors = checker.check(data.decode(errors='replace'))
            if errors:
                raise ValueError('init.conf fails user/init/tools/init_conf_check.py:\n  ' + '\n  '.join(errors))


def encode(entries, *, check_capacity=True):
    """check_capacity=False only for test fixtures that are invalid on purpose."""
    entries = list(entries)
    if check_capacity:
        check_init_conf(entries)
    if not 0 < len(entries) <= 48 or len({name for name, _ in entries}) != len(entries):
        raise ValueError('too many modules or duplicate names')
    header = bytearray(4096)
    header[:8] = b'DROSSRV1'
    struct.pack_into('<Q', header, 8, len(entries))
    payload = bytearray()
    for i, (name, data) in enumerate(entries):
        encoded = name.encode('ascii')
        if not 0 < len(encoded) < 64 or any(not (chr(b).isalnum() or chr(b) in '.-_') for b in encoded) or not data:
            raise ValueError(f'invalid module {name!r}')
        at = 16 + i * 80
        header[at:at+len(encoded)] = encoded
        struct.pack_into('<QQ', header, at+64, 4096+len(payload), len(data))
        payload.extend(data)
        payload.extend(bytes(-len(payload) % 4096))
    return bytes(header + payload)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--external-entropy', action='store_true',
                        help='Use a fresh /chosen/rng-seed supplied by the boot loader.')
    parser.add_argument('--deflate', action='store_true',
                        help='Deflate the bundle (DROSSRZ1), for a boot partition too small for it as it is.')
    parser.add_argument('output', type=Path)
    parser.add_argument('modules', nargs='+', metavar='NAME=PATH')
    args = parser.parse_args()
    pack(args.output, [item.split('=', 1) for item in args.modules],
         include_entropy=not args.external_entropy, compress=args.deflate)
