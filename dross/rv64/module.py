#!/usr/bin/env python3
"""Keep a native ELF's loadable bytes and headers for RAM boot embedding."""
import struct
import sys
from pathlib import Path


def compact(data):
    if (len(data) < 64 or data[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<HH", data, 16) not in ((2, 243), (2, 183))):
        raise ValueError("expected a static RV64 or AArch64 executable")
    ph = struct.unpack_from("<Q", data, 32)[0]
    width, count = struct.unpack_from("<HH", data, 54)
    if width != 56 or count == 0 or ph + width * count > len(data):
        raise ValueError("invalid program headers")
    end = max(64, ph + width * count)
    loads = []
    for i in range(count):
        kind, _, offset, _, _, filesz, memsz, _ = struct.unpack_from(
            "<IIQQQQQQ", data, ph + i * width)
        if kind == 3:
            raise ValueError("native module cannot require an interpreter")
        if kind == 1:
            if filesz > memsz or offset + filesz > len(data):
                raise ValueError("truncated load segment")
            loads.append((offset, filesz))
            end = max(end, offset + filesz)
    if not loads:
        raise ValueError("no load segments")
    out = bytearray(data[:end])
    # Section/debug tables do not participate in native process loading.
    out[40:48] = b"\0" * 8
    out[58:64] = b"\0" * 6
    # Check every loadable byte except the deliberately cleared header fields,
    # including binaries whose first PT_LOAD contains the ELF header itself.
    expected = bytearray(data)
    expected[40:48] = out[40:48]
    expected[58:64] = out[58:64]
    for offset, size in loads:
        if out[offset:offset + size] != expected[offset:offset + size]:
            raise ValueError("load segment changed while compacting")
    return out


if __name__ == "__main__":
    source, target = map(Path, sys.argv[1:])
    original = source.read_bytes()
    result = compact(original)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(result)
    print(f"module: {len(original)} -> {len(result)} bytes")
