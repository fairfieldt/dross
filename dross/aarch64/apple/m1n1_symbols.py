"""Where an m1n1 symbol lands relative to its load base.

m1n1.bin does not start at ELF address 0: in the pinned build it is the image from ELF address 0x10000 on, so a
symbol's ELF value is 0x10000 more than its offset from the base m1n1 reports. The shift is measured, not assumed:
the bytes of two functions are found, each exactly once, in m1n1.bin, and must give the same shift.
"""
from pathlib import Path
import struct
import subprocess

# Functions present in every pinned build, used to measure the shift.
ANCHORS = ('m1n1_main', 'payload_run')


def symbols(elf):
    nm = Path(subprocess.check_output(['brew', '--prefix', 'llvm'], text=True).strip()) / 'bin/llvm-nm'
    rows = subprocess.check_output([nm, '--defined-only', '--print-size', elf], text=True).splitlines()
    found = {}
    for row in rows:
        words = row.split()
        if len(words) == 4:
            found[words[3]] = (int(words[0], 16), int(words[1], 16))
        elif len(words) == 3:
            found.setdefault(words[2], (int(words[0], 16), 0))
    return found


def file_bytes(elf_bytes, address, length):
    phoff, = struct.unpack_from('<Q', elf_bytes, 0x20)
    size, count = struct.unpack_from('<HH', elf_bytes, 0x36)
    for k in range(count):
        kind, _, off, start, _, filesz, _, _ = struct.unpack_from('<IIQQQQQQ', elf_bytes, phoff + k * size)
        if kind == 1 and start <= address < start + filesz:
            return elf_bytes[off + address - start:off + address - start + length]
    raise ValueError(f'{address:#x} is not in a loaded segment')


def shift(elf_bytes, binary, table):
    """ELF address minus offset in m1n1.bin, the same for every symbol."""
    shifts = set()
    for name in ANCHORS:
        address = table[name][0]
        code = file_bytes(elf_bytes, address, 64)
        at = binary.find(code)
        if at < 0 or binary.find(code, at + 1) >= 0:
            raise ValueError(f'{name} not found exactly once in m1n1.bin')
        shifts.add(address - at)
    if len(shifts) != 1:
        raise ValueError(f'inconsistent m1n1.bin layout: {sorted(map(hex, shifts))}')
    return shifts.pop()


def base_offsets(build, names):
    """{name: (offset from m1n1's load base, size)} for symbols of the m1n1 in `build` (its build/ directory)."""
    build = Path(build)
    elf = build / 'm1n1.elf'
    table = symbols(elf)
    delta = shift(elf.read_bytes(), (build / 'm1n1.bin').read_bytes(), table)
    return {name: (table[name][0] - delta, table[name][1]) for name in names}
