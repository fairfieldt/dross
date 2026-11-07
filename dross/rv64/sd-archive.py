#!/usr/bin/env python3
"""Rebuild card images from rv-sd-dump transcripts and check them.

  sd-archive.py OUTDIR LOG...     write OUTDIR/lba-START-COUNT.img per data item
  sd-archive.py --compare A B     compare the CRC lines of two transcripts
Every data line carries a CRC-32, and an item without its `done` line fails.
The images are checked against any CRC lines in the logs.
"""
import base64
from pathlib import Path
import re
import sys
import zlib

ITEM = re.compile(r'sd item (\w+)(?::(\d+):(\d+))?')
DONE = re.compile(r'sd done (\S+)')
DATA = re.compile(r'sd D (\d+) ([0-9a-f]{8}) ([A-Za-z0-9+/=]+)\s*$')
CRC = re.compile(r'sd C (\d+) (\d+) ([0-9a-f]{8})')


def lines(path):
    return Path(path).read_bytes().decode(errors='replace').splitlines()


def crcs(path):
    return {(int(m[1]), int(m[2])): m[3] for m in map(CRC.search, lines(path)) if m}


def main(argv):
    if argv[0] == '--compare':
        a, b = crcs(argv[1]), crcs(argv[2])
        if not a or a != b:
            print('differ:', sorted(k for k in a.keys() | b.keys() if a.get(k) != b.get(k))[:8], f'of {len(a)}, {len(b)}')
            return 1
        print(f'{len(a)} CRC ranges identical')
        return 0
    out = Path(argv[0])
    blocks, finished, ranges, checks = {}, set(), [], {}
    for log in argv[1:]:
        checks.update(crcs(log))
        for line in lines(log):
            if m := ITEM.search(line):
                if m[1] == 'data':
                    ranges.append((int(m[2]), int(m[3])))
            elif m := DONE.search(line):
                finished.add(m[1])
            elif m := DATA.search(line):
                data = base64.b64decode(m[3], validate=True)
                if len(data) != 512 or f'{zlib.crc32(data):08x}' != m[2]:
                    raise SystemExit(f'bad line for LBA {m[1]} in {log}')
                if blocks.setdefault(int(m[1]), data) != data:
                    raise SystemExit(f'LBA {m[1]} differs between lines')
    for start, count in ranges:
        if f'data:{start}:{count}' not in finished:
            raise SystemExit(f'data:{start}:{count} did not finish')
        image = b''.join(blocks.get(lba, bytes(512)) for lba in range(start, start + count))
        for (first, n), want in checks.items():
            if start <= first and first + n <= start + count:
                got = f'{zlib.crc32(image[(first - start) * 512:(first - start + n) * 512]):08x}'
                if got != want:
                    raise SystemExit(f'image differs from CRC line at {first}')
        (out / f'lba-{start}-{count}.img').write_bytes(image)
        present = sum(start <= lba < start + count for lba in blocks)
        print(f'lba-{start}-{count}.img: {present} nonzero blocks, CRC-32 {zlib.crc32(image):08x}')
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
