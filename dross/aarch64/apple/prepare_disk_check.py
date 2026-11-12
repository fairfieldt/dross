#!/usr/bin/env python3
"""Make check or repair variants of the independent desktop for the external data disk; no hardware access.

check:  fsd mounts the disk read-only, as the tethered desktops do; nothing is written.
ans:    check, keeping the read-only apple-ans internal-SSD check.
repair: fsd mounts it writable, which replays an outstanding ext4 journal; init then exits, so the kernel unmounts it
        cleanly before resetting through the watchdog.

Both wait for the filesystem without stopping the boot, start dropbear with the RAM test key before that wait,
and leave out apple-boot-state and apple-ans. fsd logs the superblock's state and feature flags first.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import encode, unpack

SSH = ['check /usr/sbin/dropbearconvert 0 openssh dropbear /etc/test-hostkey /tmp/m2-hostkey',
       'start /usr/sbin/dropbear -F -s -p 22 -r /tmp/m2-hostkey']


def variant(conf, mode):
    lines = []
    for line in conf.splitlines():
        words = line.split()
        if not words:
            continue
        if words[0] == 'native-check' and (words[1] == 'apple-boot-state' or words[1] == 'apple-ans' and mode != 'ans'):
            continue
        if words[0] in ('wait', 'start', 'check') and ('netready' in words or 'dropbear' in line or 'busybox' in line):
            continue
        if words[0] == 'require' and words[1] == 'fsready':
            line = 'wait fsready 60000'
        if words[0] == 'broker':
            line = line.replace(' @bootstate=view/bootstate %rules/bootstate=files:files', '')
        if words[0] == 'sleep':
            # init unmounts only when it exits (the kernel's SYSTEM_EXIT); the 7-day sleep left every writable session
            # to end in a watchdog reset with the journal active. Exit, and so unmount, 20 s after startup.
            line = 'sleep 20000'
        if words[:2] == ['native', 'fsd']:
            line = line.replace(' %writable=1', '') + (' %writable=1' if mode == 'repair' else '')
        lines.append(line)
        if words[:2] == ['native', 'unix-netd']:
            lines += ['wait netready 30000', *SSH]
    lines = [line for line in lines if line != 'channel bootstate']
    out = '\n'.join(lines) + '\n'
    if mode != 'repair' and '%writable' in out:
        raise ValueError('check variant must not write')
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--desktop', type=Path, required=True, help='prepare_independent.py output')
    p.add_argument('--mode', choices=('check', 'ans', 'repair'), required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    if not a.out.resolve().is_relative_to(ROOT / 'target') or a.out.exists():
        p.error('--out must be new, under this checkout target/')
    manifest = json.loads((a.desktop / 'manifest.json').read_text())
    modules = unpack((a.desktop / 'desktop.bundle').read_bytes())
    conf = variant(modules['init.conf'].decode(), a.mode)
    modules['init.conf'] = conf.encode()
    a.out.mkdir(parents=True)
    (a.out / 'desktop.bundle').write_bytes(encode(modules.items()))
    shutil.copyfile(a.desktop / 'kernel.Image', a.out / 'kernel.Image')
    (a.out / 'init.conf').write_text(conf)
    manifest['disk_check_mode'] = a.mode
    manifest['files'] = {name: {'bytes': (a.out / name).stat().st_size, 'sha256': hashlib.sha256((a.out / name).read_bytes()).hexdigest()}
                         for name in ('kernel.Image', 'desktop.bundle', 'init.conf')}
    (a.out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(a.out)


if __name__ == '__main__':
    main()
