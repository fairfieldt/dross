#!/usr/bin/env python3
"""Copy a probe's read-only USB disk into protected local evidence storage."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import time

FILES = ('PROBE.TXT', 'FDT.DTB', 'IOMEM.TXT', 'CPUINFO.TXT', 'CMDLINE.TXT',
         'VERSION.TXT', 'MEMINFO.TXT', 'DMESG.TXT', 'PERSIST.IMG', 'MODEMST1.IMG',
         'MODEMST2.IMG', 'ABL_A.IMG', 'ABL_B.IMG', 'XBL_A.IMG', 'XBL_B.IMG',
         'DTBO_A.IMG', 'DTBO_B.IMG', 'MISC.IMG')


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--mount', type=Path, default=Path('/Volumes/DROSSPROBE'))
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    os.umask(0o077)
    deadline = time.monotonic() + 90
    marker = a.mount / 'PROBE.TXT'
    while time.monotonic() < deadline:
        try:
            text = marker.read_text()
            if text.startswith('Dross OnePlus 6 RAM-only probe\nPID=1\n'):
                break
        except OSError:
            pass
        time.sleep(.5)
    else:
        raise SystemExit('Probe USB disk did not appear within 90 seconds')
    a.out.mkdir(parents=True, exist_ok=True, mode=0o700)
    manifest = {}
    for name in FILES:
        src = a.mount / name
        if not src.exists():
            continue
        if src.is_symlink() or not src.is_file() or src.stat().st_size > 64 << 20:
            raise SystemExit(f'Refusing unexpected probe file: {name}')
        dst = a.out / name
        if dst.exists():
            raise SystemExit(f'Refusing to overwrite evidence: {dst}')
        temporary = a.out / (name + '.partial')
        with src.open('rb') as source, temporary.open('xb') as target:
            for chunk in iter(lambda: source.read(1 << 20), b''):
                target.write(chunk)
        got = digest(temporary)
        if got != digest(src):
            raise SystemExit(f'Copy verification failed: {name}')
        temporary.rename(dst)
        manifest[name] = {'bytes': dst.stat().st_size, 'sha256': got}
        print(name, manifest[name]['bytes'], got, flush=True)
    (a.out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    if 'FDT.DTB' not in manifest:
        raise SystemExit('Copied available evidence, but no live FDT was exported')


if __name__ == '__main__':
    main()
