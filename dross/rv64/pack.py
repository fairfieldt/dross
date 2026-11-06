#!/usr/bin/env python3
"""Pack page-aligned native boot modules for the SBI initrd handover."""
import argparse
import os
from pathlib import Path
import struct
import time


def pack(output, modules, *, include_entropy=True):
    entries = [(name, Path(path).read_bytes()) for name, path in modules]
    if include_entropy:
        entries.append(('entropy.seed', os.urandom(32)))
    elif any(name == 'entropy.seed' for name, _ in entries):
        raise ValueError('external entropy must come from the boot loader')
    entries.append(('boot-epoch', str(int(time.time())).encode()))
    if len(entries) > 48 or len({name for name, _ in entries}) != len(entries):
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
    output.parent.mkdir(parents=True, exist_ok=True)
    temporary = output.with_suffix(output.suffix + '.tmp')
    temporary.write_bytes(header + payload)
    temporary.replace(output)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--external-entropy', action='store_true',
                        help='Use a fresh /chosen/rng-seed supplied by the boot loader.')
    parser.add_argument('output', type=Path)
    parser.add_argument('modules', nargs='+', metavar='NAME=PATH')
    args = parser.parse_args()
    pack(args.output, [item.split('=', 1) for item in args.modules],
         include_entropy=not args.external_entropy)
