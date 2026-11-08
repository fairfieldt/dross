"""Check the native loader contract before booting an SDK application."""
import struct

MACHINE = {'x86_64': 62, 'aarch64': 183, 'riscv64': 243}


def check(path, arch):
    data = path.read_bytes()
    if len(data) < 64 or data[:6] != b'\x7fELF\x02\x01':
        raise ValueError(f'{path}: expected a little-endian ELF64 image')
    kind, machine = struct.unpack_from('<HH', data, 16)
    if kind != 2 or machine != MACHINE[arch]:
        raise ValueError(f'{path}: expected ET_EXEC for {arch}')
    entry, phoff = struct.unpack_from('<QQ', data, 24)
    width, count = struct.unpack_from('<HH', data, 54)
    if width != 56 or count == 0 or count > 64 or phoff + width * count > len(data):
        raise ValueError(f'{path}: invalid program header table')
    executable_entry = False
    loads = 0
    for index in range(count):
        tag, flags, offset, address, _, filesz, memsz, _ = struct.unpack_from('<IIQQQQQQ', data, phoff + index * width)
        if tag in (2, 3):
            raise ValueError(f'{path}: native images cannot require a dynamic loader')
        if tag == 1:
            if filesz > memsz or offset + filesz > len(data):
                raise ValueError(f'{path}: invalid load segment')
            loads += 1
            executable_entry |= flags & 1 != 0 and address <= entry < address + memsz
    if not executable_entry:
        raise ValueError(f'{path}: entry point is outside executable load segments')
    return {'machine': machine, 'entry': entry, 'load_segments': loads}
