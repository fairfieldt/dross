#!/usr/bin/env python3
"""Record ANS power/CPU state and read hallow's internal GPT through the installed m1n1 proxy's read-only NVMe calls.

m1n1 boots ANS, reads whole 4 KiB blocks, and shuts ANS down again. Nothing is
written: the proxy has no NVMe write call. Run under a hallow lease with the
host-tools venv Python. Writes gpt.json (and the raw header/entry blocks) to OUT.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import uuid
import zlib

BLOCK = 4096
# Read-only status: PMGR ps_ans and ps_apcie_st, and the ANS ASC CPU_CONTROL (RUN is bit 4).
# CPU_CONTROL is read only while ps_ans reports active (actual state, bits 7:4, is 0xf).
PS_ANS, PS_APCIE_ST, ANS_CPU_CONTROL = 0x23b700428, 0x23b700450, 0x277400044


def ans_state(proxy):
    ans = proxy.read32(PS_ANS)
    state = {'pmgr_ps_ans': ans, 'pmgr_ps_apcie_st': proxy.read32(PS_APCIE_ST)}
    if (ans >> 4) & 0xf == 0xf:
        state['ans_cpu_control'] = proxy.read32(ANS_CPU_CONTROL)
    return state


def parse_gpt(header, entries_blocks):
    if header[:8] != b'EFI PART':
        raise ValueError('no GPT header at LBA 1')
    (revision, size, crc, _, current, backup, first, last, guid, entries_lba, count,
     entry_size, entries_crc) = struct.unpack_from('<4sIII QQQQ 16s QIII', header, 8)
    check = bytearray(header[:size])
    check[16:20] = bytes(4)
    if zlib.crc32(check) != crc:
        raise ValueError('GPT header CRC mismatch')
    table = entries_blocks[:count * entry_size]
    if zlib.crc32(table) != entries_crc:
        raise ValueError('GPT entry CRC mismatch')
    partitions = []
    for index in range(count):
        entry = table[index * entry_size:(index + 1) * entry_size]
        kind, unique, start, end, flags = struct.unpack_from('<16s16sQQQ', entry)
        if kind == bytes(16):
            continue
        name = entry[56:128].decode('utf-16-le').rstrip('\0')
        partitions.append({'index': index + 1, 'type': str(uuid.UUID(bytes_le=kind)).upper(),
                           'guid': str(uuid.UUID(bytes_le=unique)).upper(), 'first_lba': start, 'last_lba': end,
                           'bytes': (end - start + 1) * BLOCK, 'attributes': flags, 'name': name})
    return {'block_bytes': BLOCK, 'disk_guid': str(uuid.UUID(bytes_le=guid)).upper(), 'current_lba': current,
            'backup_lba': backup, 'first_usable_lba': first, 'last_usable_lba': last, 'entries_lba': entries_lba,
            'entry_count': count, 'entry_bytes': entry_size, 'partitions': partitions}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--tools', type=Path, required=True)
    p.add_argument('--port', default='/dev/cu.usbmodemRP40JV9R5W1')
    p.add_argument('--out', type=Path, required=True)
    args = p.parse_args()
    if 'results' not in args.out.parts or args.out.exists():
        p.error('--out must be a new directory under results/')
    sys.path.insert(0, str(args.tools.resolve() / 'vendor/m1n1/proxyclient'))
    os.environ['M1N1DEVICE'] = args.port
    from m1n1.proxy import UartInterface, M1N1Proxy
    iface = UartInterface(args.port)
    proxy = M1N1Proxy(iface, debug=False)
    iface.nop()
    if proxy.get_chipid() != 0x8112:
        raise ValueError('T8112 required')
    args.out.mkdir(parents=True)
    buffer = proxy.memalign(16384, BLOCK)

    def read(lba):
        if not proxy.nvme_read(1, lba, buffer):
            raise RuntimeError(f'NVMe read of LBA {lba} failed')
        return iface.readmem(buffer, BLOCK)

    state = {'before': ans_state(proxy)}
    if not proxy.nvme_init():
        raise RuntimeError('m1n1 nvme_init failed')
    try:
        header = read(1)
        entries_lba, count, entry_size = struct.unpack_from('<QII', header, 72)
        blocks = (count * entry_size + BLOCK - 1) // BLOCK
        if not 0 < blocks <= 8:
            raise ValueError('unexpected GPT entry array size')
        entries = b''.join(read(entries_lba + i) for i in range(blocks))
    finally:
        proxy.nvme_shutdown()
        proxy.free(buffer)
    state['after_shutdown'] = ans_state(proxy)
    (args.out / 'ans-state.json').write_text(json.dumps({k: {n: hex(v) for n, v in s.items()} for k, s in state.items()}, indent=2) + '\n')
    (args.out / 'gpt-header.bin').write_bytes(header)
    (args.out / 'gpt-entries.bin').write_bytes(entries)
    table = parse_gpt(header, entries)
    table['sha256'] = {'header': hashlib.sha256(header).hexdigest(), 'entries': hashlib.sha256(entries).hexdigest()}
    (args.out / 'gpt.json').write_text(json.dumps(table, indent=2) + '\n')
    for part in table['partitions']:
        print(f"{part['index']:2} {part['first_lba']:>11} {part['last_lba']:>11} {part['bytes'] / 1e9:9.3f} GB "
              f"{part['type']} {part['name']}")


if __name__ == '__main__':
    main()
