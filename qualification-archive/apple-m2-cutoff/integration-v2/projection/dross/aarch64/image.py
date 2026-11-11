#!/usr/bin/env python3
"""Flatten the linked AArch64 ELF into a Linux-format Image for QEMU's -kernel."""
import os
import struct
import sys
import tempfile
from pathlib import Path

source, target = map(Path, sys.argv[1:])
data = source.read_bytes()
assert data[:6] == b'\x7fELF\x02\x01'
assert struct.unpack_from('<H', data, 18)[0] == 183
phoff = struct.unpack_from('<Q', data, 32)[0]
phentsize, phnum = struct.unpack_from('<HH', data, 54)
base = 0xffffffff80200000
segments = []
for i in range(phnum):
    kind, flags, offset, va, pa, filesz, memsz, align = struct.unpack_from('<IIQQQQQQ', data, phoff + i * phentsize)
    if kind == 1 and filesz:
        assert va >= base and offset + filesz <= len(data)
        segments.append((va - base, data[offset:offset + filesz]))
image = bytearray(max(offset + len(content) for offset, content in segments))
for offset, content in segments:
    image[offset:offset + len(content)] = content
assert image[56:60] == b'ARM\x64'
assert struct.unpack_from('<Q', image, 8)[0] == 0x200000
assert struct.unpack_from('<Q', image, 16)[0] >= len(image)
target.parent.mkdir(parents=True, exist_ok=True)
with tempfile.NamedTemporaryFile(dir=target.parent, prefix=target.name + '.', delete=False) as temporary:
    temporary.write(image)
    temporary_path = Path(temporary.name)
os.replace(temporary_path, target)
print(target)
