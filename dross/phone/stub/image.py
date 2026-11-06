#!/usr/bin/env python3
"""Flatten the linked stub ELF into a Linux-format Image, as aarch64/image.py does for the kernel."""
import struct
import sys
from pathlib import Path

source, target = map(Path, sys.argv[1:])
data = source.read_bytes()
assert data[:6] == b'\x7fELF\x02\x01'
assert struct.unpack_from('<H', data, 18)[0] == 183
phoff = struct.unpack_from('<Q', data, 32)[0]
phentsize, phnum = struct.unpack_from('<HH', data, 54)
segments = []
for i in range(phnum):
    kind, flags, offset, va, pa, filesz, memsz, align = struct.unpack_from('<IIQQQQQQ', data, phoff + i * phentsize)
    if kind == 1 and filesz:
        segments.append((va, data[offset:offset + filesz]))
image = bytearray(max(offset + len(content) for offset, content in segments))
for offset, content in segments:
    image[offset:offset + len(content)] = content
assert image[56:60] == b'ARM\x64'
assert struct.unpack_from('<Q', image, 16)[0] >= len(image)
target.parent.mkdir(parents=True, exist_ok=True)
target.write_bytes(image)
print(f'{target}: {len(image)} bytes')
