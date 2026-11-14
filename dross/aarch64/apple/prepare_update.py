#!/usr/bin/env python3
"""Package a new dross boot image for hallow's DROSSBOOT, run from macOS. No device access.

OUT gets:
  boot.bin          the desktop as an object stage 1 chainloads (chained marker + payload: no gate of its own)
  update-boot.sh    run in macOS without sudo: the stage2_slots.py install steps in shell (macOS may have no Python):
                    copy to dross/next.bin and check it, make the current boot.bin previous.bin, make next.bin boot.bin,
                    clear the rollback marker. Each step is a rename in one directory; stage 1 falls back to previous.bin
                    when boot.bin can't be opened, and loads it when dross/rollback exists.
  rollback-boot.sh  run in macOS without sudo: creates dross/rollback, so stage 1 loads previous.bin
  SHA256SUMS, manifest.json
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]

UPDATE = r'''#!/bin/sh
# dross: install boot.bin from this folder as DROSSBOOT's dross/boot.bin, keeping the current one as previous.bin.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
stop() { echo "STOP: $*"; exit 1; }
v=${DROSSBOOT:-/Volumes/DROSSBOOT}; d=$v/dross
[ -d "$d" ] || stop "$v/dross not found: is DROSSBOOT mounted?"
cd "$here" && shasum -a 256 -c SHA256SUMS >/dev/null || stop "files in $here changed"
want=$(grep ' boot.bin$' SHA256SUMS | cut -d' ' -f1)
need=$(( $(stat -f %z boot.bin) / 1048576 + 64 ))
free=$(df -m "$v" | awk 'NR==2 {print $4}')
[ "$free" -ge "$need" ] || stop "DROSSBOOT has $free MiB free; $need MiB needed"
cp boot.bin "$d/next.bin"
sync
[ "$(shasum -a 256 < "$d/next.bin" | cut -d' ' -f1)" = "$want" ] || { rm -f "$d/next.bin"; stop "copy differs; nothing changed"; }
if [ -f "$d/boot.bin" ]; then mv -f "$d/boot.bin" "$d/previous.bin"; sync; fi
mv -f "$d/next.bin" "$d/boot.bin"
rm -f "$d/rollback"
sync
echo "Installed. boot.bin $(shasum -a 256 < "$d/boot.bin" | cut -c1-12), previous.bin $(shasum -a 256 < "$d/previous.bin" | cut -c1-12)."
'''

ROLLBACK = r'''#!/bin/sh
# dross: make stage 1 load DROSSBOOT's dross/previous.bin. Remove /Volumes/DROSSBOOT/dross/rollback to undo.
set -eu
v=${DROSSBOOT:-/Volumes/DROSSBOOT}; d=$v/dross
[ -f "$d/previous.bin" ] || { echo "STOP: no previous.bin to roll back to"; exit 1; }
echo "Load previous.bin. Remove this file, or install an image, to load boot.bin." > "$d/rollback"
sync
echo "Rollback set: the next start loads previous.bin."
'''


def sha(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as file:
        for chunk in iter(lambda: file.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def same_graph(tools, desktop, boot_bin):
    """The packaged bundle is the builder's, module for module, except the packaging-time boot-epoch it drops: the
    installed boot adds the gate marker and nothing to the graph."""
    sys.path.insert(0, str(HERE))
    import standalone
    from m1n1_installed import CHAINED as MARKER
    m1n1 = (tools / 'vendor/m1n1/build/m1n1.bin').read_bytes()
    dtb = (tools / 't8112-j413.dtb').read_bytes()
    data = boot_bin.read_bytes()
    at = len(m1n1) + len(MARKER) + len(dtb)
    if data[:len(m1n1)] != m1n1 or data[at:at + len(standalone.INITRAMFS)] != standalone.INITRAMFS:
        raise SystemExit('unexpected boot.bin layout')
    at += len(standalone.INITRAMFS)
    size = int.from_bytes(data[at:at + 4], 'little')
    packaged = dict(standalone.unpack(data[at + 4:at + 4 + size]))
    built = dict(standalone.unpack((desktop / 'desktop.bundle').read_bytes()))
    built.pop('boot-epoch', None)
    if packaged != built:
        changed = sorted(name for name in packaged.keys() | built.keys() if packaged.get(name) != built.get(name))
        raise SystemExit('packaged bundle differs from the builder\'s: ' + ', '.join(changed))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--tools', type=Path, required=True, help='host-setup.py output for stage 2')
    p.add_argument('--desktop', type=Path, required=True, help='a desktop: kernel.Image, desktop.bundle, manifest.json')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--dtb-sha256', required=True,
                   help="the DTB the image's builder boots it with: a kernel needs its own era's device tree (an older "
                        "one left a chained boot.bin without a desktop on 2026-11-14)")
    a = p.parse_args()
    tools_dtb = json.loads((a.tools / 'host-tools.json').read_text())['dtb_sha256']
    if tools_dtb != a.dtb_sha256:
        p.error(f'{a.tools} carries DTB {tools_dtb[:16]}, not the image builder\'s {a.dtb_sha256[:16]}')
    out = a.out.resolve()
    if out.exists():
        p.error('--out must be new')
    out.mkdir(parents=True)
    work = ROOT / 'target' / (out.name + '-work')
    shutil.rmtree(work, ignore_errors=True)
    subprocess.run([sys.executable, HERE / 'standalone.py', '--tools', a.tools, '--desktop', a.desktop,
                    '--out', work, '--chained'], check=True)
    same_graph(a.tools, a.desktop, work / 'boot.bin')
    shutil.copyfile(work / 'boot.bin', out / 'boot.bin')
    shutil.rmtree(work)
    for name, text in (('update-boot.sh', UPDATE), ('rollback-boot.sh', ROLLBACK)):
        (out / name).write_text(text)
        (out / name).chmod(0o755)
    files = ['boot.bin', 'update-boot.sh', 'rollback-boot.sh']
    (out / 'SHA256SUMS').write_text(''.join(f'{sha(out / f)}  {f}\n' for f in files))
    desktop = json.loads((a.desktop / 'manifest.json').read_text())
    (out / 'manifest.json').write_text(json.dumps({
        'desktop_source': desktop.get('source'), 'dtb_sha256': tools_dtb,
        'builder_source': subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip(),
        'files': {f: {'bytes': (out / f).stat().st_size, 'sha256': sha(out / f)} for f in files}}, indent=2) + '\n')
    print(out)


if __name__ == '__main__':
    main()
