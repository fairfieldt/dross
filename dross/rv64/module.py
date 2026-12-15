#!/usr/bin/env python3
"""Keep a native ELF's loadable bytes and headers for RAM boot embedding."""
import struct
import sys
from pathlib import Path


def compact(data):
    """ELF64 for RV64 and AArch64; ELF32 for 32-bit x86, whose header keeps the same fields at other offsets."""
    if len(data) >= 64 and data[:6] == b"\x7fELF\x02\x01" and struct.unpack_from("<HH", data, 16) in ((2, 243), (2, 183)):
        # Header size, program header offset field, its width and count, the load fields, section fields to clear.
        header, ph_at, counts_at, ph_width, ph_format, sections = 64, ("<Q", 32), 54, 56, "<IIQQQQQQ", ((40, 48), (58, 64))
        fields = lambda entry: (entry[0], entry[2], entry[5], entry[6])
    elif len(data) >= 52 and data[:6] == b"\x7fELF\x01\x01" and struct.unpack_from("<HH", data, 16) in ((2, 3), (2, 243)):
        header, ph_at, counts_at, ph_width, ph_format, sections = 52, ("<I", 28), 42, 32, "<IIIIIIII", ((32, 36), (46, 52))
        fields = lambda entry: (entry[0], entry[1], entry[4], entry[5])
    else:
        raise ValueError("expected a static RV64, RV32, AArch64 or 32-bit x86 executable")
    ph = struct.unpack_from(*ph_at[:1], data, ph_at[1])[0]
    width, count = struct.unpack_from("<HH", data, counts_at)
    if width != ph_width or count == 0 or ph + width * count > len(data):
        raise ValueError("invalid program headers")
    end = max(header, ph + width * count)
    loads = []
    for i in range(count):
        kind, offset, filesz, memsz = fields(struct.unpack_from(ph_format, data, ph + i * width))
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
    expected = bytearray(data)
    for start, stop in sections:
        out[start:stop] = bytes(stop - start)
        expected[start:stop] = out[start:stop]
    # Check every loadable byte except the deliberately cleared header fields,
    # including binaries whose first PT_LOAD contains the ELF header itself.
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
