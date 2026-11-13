#!/usr/bin/env python3
"""Stage the approved stage 1 install on hallow's existing dross partitions. No device access.

Approved by the owner on 2026-11-12: replace the stage 1 m1n1 of 'Dross development' by the gated m1n1 that
chainloads dross/boot.bin from dross-boot. The partitions were made on 2026-11-13 (results/.../partition-20261113):
dross-boot is FAT32, dross-data is Linux-typed (64 GiB, unformatted), and the stub (volume group
9E9EFADF-6F2C-4202-AE43-7D91B8FAE3AD). This package expects them and creates nothing.

OUT gets:
  stage1.bin          chainloading gated m1n1 + 'dross.installed=1' + rollback chainload spec for dross-boot
  stage1-ram.bin      the same m1n1 chainloading dross/boot-ram.bin, for a RAM test through the proxy (no gate)
  dross/boot.bin      the desktop as an object stage 1 chainloads (chained marker: stage 1 alone gates)
  dross/boot-ram.bin  the same desktop for that RAM test, with a 60 s session
  stage-stage1.sh     run once in macOS with sudo: checks the disk and stub, backs up the Asahi stage 1, puts
                      stage1.bin next to step2.sh (inactive until recoveryOS runs step 2)
  arm-step2.sh        run later in macOS with sudo: re-arms the Asahi step 2, as its m1n1 upgrade does
  restore-asahi.sh    the undo, in macOS with sudo: puts the Asahi stage 1 back and re-arms step 2
  SHA256SUMS, manifest.json
The dross/ files are copied to /Volumes/DROSSBOOT/dross without sudo. --reuse-dross takes them from an earlier
package instead, so a new stage 1 needs no new copy on DROSSBOOT.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m1n1_installed import MARKER, VERSION
from m1n1_chainload import VERSION as ROLLBACK
from m1n1_fastread import VERSION as FASTREAD
from m1n1_chainload import ADT_VERSION
from m1n1_trial import VERSION as TRIAL

BOOT_UUID = '8BA673CE-7483-40A4-B417-94081283AA78'
DATA_UUID = '25F00017-230B-4A7B-8726-AF814DDFAA01'
STUB_GROUP = '9E9EFADF-6F2C-4202-AE43-7D91B8FAE3AD'
STUB = '/Volumes/Dross development'
RESOURCES = STUB + '/Finish Installation.app/Contents/Resources'
ASAHI_STAGE1 = '0b5f71c2a69c28c5f127b92e045bd4e785e4edbae28b9911c9425f655bfe225c'

STAGE = r'''#!/bin/sh
# dross: put the gated stage 1 next to the Asahi step 2 of 'Dross development'. Inactive until recoveryOS runs
# step 2. Approved by the owner on 2026-11-12. Stops at the first unexpected state.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
stop() { echo "STOP: $*"; exit 1; }
[ "$(id -u)" = 0 ] || stop "run with sudo"
cd "$here" && shasum -a 256 -c SHA256SUMS >/dev/null || stop "staged files changed"
# Partitions by their GPT UUIDs: macOS renumbers diskNsM names between boots.
diskutil info @BOOT_UUID@ | grep -q "Mount Point: */Volumes/DROSSBOOT$" || stop "partition @BOOT_UUID@ is not DROSSBOOT"
diskutil info @DATA_UUID@ | grep -q "Partition Type: *Linux Filesystem" || stop "partition @DATA_UUID@ is not dross-data"
diskutil info "@STUB@" | grep -q "APFS Volume Group: *@STUB_GROUP@" || stop "the stub is not volume group @STUB_GROUP@"
for f in dross/boot.bin dross/boot-ram.bin; do
  grep -F "$(cd /Volumes/DROSSBOOT && shasum -a 256 "$f")" SHA256SUMS >/dev/null || stop "/Volumes/DROSSBOOT/$f differs"
done
mount -u -w "@STUB@"
current=$(shasum -a 256 < "@RESOURCES@/boot.bin" | cut -d' ' -f1)
if [ ! -f "@RESOURCES@/boot.bin.asahi" ]; then
  [ "$current" = @ASAHI@ ] || stop "the stub's stage 1 is not the Asahi one recorded on 2026-11-13"
  cp "@RESOURCES@/boot.bin" "@RESOURCES@/boot.bin.asahi"
fi
[ "$(shasum -a 256 < "@RESOURCES@/boot.bin.asahi" | cut -d' ' -f1)" = @ASAHI@ ] || stop "the backup is not the Asahi stage 1"
cp stage1.bin "@RESOURCES@/boot.bin"
sync
[ "$(shasum -a 256 < "@RESOURCES@/boot.bin")" = "$(shasum -a 256 < stage1.bin)" ] || stop "stage 1 copy differs"
echo "Staged. The Asahi stage 1 is kept as boot.bin.asahi. Nothing boots differently until recoveryOS runs step 2."
'''

ARM = r'''#!/bin/sh
# dross: re-arm the Asahi step 2 of 'Dross development', as the Asahi installer's m1n1 upgrade does, so that
# choosing it in Startup Options (power button held) installs the staged stage 1 with kmutil.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
stop() { echo "STOP: $*"; exit 1; }
[ "$(id -u)" = 0 ] || stop "run with sudo"
cd "$here"
[ "$(shasum -a 256 < stage1.bin)" = "$(shasum -a 256 < "@RESOURCES@/boot.bin")" ] || stop "staged stage 1 missing"
mount -u -w "@STUB@"
cs="@STUB@/System/Library/CoreServices"
[ -f "$cs/SystemVersion.plist" ] && mv "$cs/SystemVersion.plist" "$cs/SystemVersion-disabled.plist"
[ -f "@STUB@/.IAPhysicalMedia" ] || mv "@STUB@/IAPhysicalMedia-disabled.plist" "@STUB@/.IAPhysicalMedia"
sync
echo "Armed. Shut down, wait 25 s, then hold the power button until Startup Options, choose 'Dross development',"
echo "and follow the installer's prompts (your macOS password twice)."
'''

RESTORE = r'''#!/bin/sh
# dross: undo the dross stage 1. Puts the Asahi stage 1 (boot.bin.asahi) back next to the Asahi step 2 of
# 'Dross development' and re-arms step 2; choosing it in Startup Options then installs the Asahi stage 1 again.
set -eu
stop() { echo "STOP: $*"; exit 1; }
[ "$(id -u)" = 0 ] || stop "run with sudo"
[ "$(shasum -a 256 < "@RESOURCES@/boot.bin.asahi" | cut -d' ' -f1)" = @ASAHI@ ] || stop "boot.bin.asahi is not the Asahi stage 1"
mount -u -w "@STUB@"
cp "@RESOURCES@/boot.bin.asahi" "@RESOURCES@/boot.bin"
sync
[ "$(shasum -a 256 < "@RESOURCES@/boot.bin" | cut -d' ' -f1)" = @ASAHI@ ] || stop "copy differs"
cs="@STUB@/System/Library/CoreServices"
[ -f "$cs/SystemVersion.plist" ] && mv "$cs/SystemVersion.plist" "$cs/SystemVersion-disabled.plist"
[ -f "@STUB@/.IAPhysicalMedia" ] || mv "@STUB@/IAPhysicalMedia-disabled.plist" "@STUB@/.IAPhysicalMedia"
sync
echo "Asahi stage 1 restored and step 2 armed. Shut down, wait 25 s, then hold the power button until Startup Options,"
echo "choose 'Dross development', and follow the installer's prompts (your macOS password twice)."
'''


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--chain-tools', type=Path, required=True, help='host-setup.py --chainloading output')
    p.add_argument('--tools', type=Path, required=True, help='host-setup.py output for stage 2')
    p.add_argument('--desktop', type=Path, required=True, help='a desktop: kernel.Image, desktop.bundle, manifest.json')
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--reuse-dross', type=Path, help='an earlier package whose dross/ files are already on DROSSBOOT')
    p.add_argument('--boot-update', type=Path,
                   help='a prepare_update.py package whose boot.bin update-boot.sh installs on DROSSBOOT first (keeping '
                        'the current one as previous.bin); SHA256SUMS records it as dross/boot.bin so stage-stage1.sh '
                        'checks it. boot-ram.bin comes from --reuse-dross. Copy only top-level files to hallow: there '
                        'dross/ is a link to DROSSBOOT')
    a = p.parse_args()
    out = a.out.resolve()
    if out.exists():
        p.error('--out must be new')
    chain = json.loads((a.chain_tools / 'host-tools.json').read_text())
    if (not chain.get('chainloading') or chain.get('dross_installed_boot') != VERSION
            or chain.get('dross_chainload_rollback') != ROLLBACK or chain.get('dross_chainload_fastread') != FASTREAD
            or chain.get('dross_chainload_adt') != ADT_VERSION or chain.get('dross_chainload_trial') != TRIAL):
        p.error('--chain-tools must be a chainloading build with the current USB gate, rollback, fast reads and ADT move')
    m1n1 = a.chain_tools / 'vendor/m1n1/build/m1n1.bin'
    if sha(m1n1) != chain['m1n1_sha256']:
        p.error('chainloading m1n1 differs from its build receipt')
    (out / 'dross').mkdir(parents=True)
    code = m1n1.read_bytes()
    spec = f'chainload={BOOT_UUID.lower()};dross/boot.bin;dross/rollback;dross/previous.bin;dross/trial\n'
    (out / 'stage1.bin').write_bytes(code + MARKER.encode() + spec.encode() + bytes(64))
    ram = f'chainload={BOOT_UUID.lower()};dross/boot-ram.bin\n'
    (out / 'stage1-ram.bin').write_bytes(code + ram.encode() + bytes(64))
    if a.boot_update and not a.reuse_dross:
        p.error('--boot-update needs --reuse-dross for boot-ram.bin')
    if a.reuse_dross:
        sums = dict(reversed(line.split('  ', 1)) for line in (a.reuse_dross / 'SHA256SUMS').read_text().splitlines())
        for name in ('boot.bin', 'boot-ram.bin'):
            shutil.copyfile(a.reuse_dross / 'dross' / name, out / 'dross' / name)
            if sha(out / 'dross' / name) != sums['dross/' + name]:
                p.error(f'{a.reuse_dross}/dross/{name} differs from its SHA256SUMS')
    if a.boot_update:
        sums = dict(reversed(line.split('  ', 1)) for line in (a.boot_update / 'SHA256SUMS').read_text().splitlines())
        shutil.copyfile(a.boot_update / 'boot.bin', out / 'dross/boot.bin')
        if sha(out / 'dross/boot.bin') != sums['boot.bin']:
            p.error(f'{a.boot_update}/boot.bin differs from its SHA256SUMS')
    else:
        work = ROOT / 'target' / (out.name + '-work')
        shutil.rmtree(work, ignore_errors=True)
        for name, extra in (('boot.bin', ['--chained']), ('boot-ram.bin', ['--session-seconds', '60'])):
            subprocess.run([sys.executable, HERE / 'standalone.py', '--tools', a.tools, '--desktop', a.desktop,
                            '--out', work / name, *extra], check=True)
            shutil.copyfile(work / name / 'boot.bin', out / 'dross' / name)
        shutil.rmtree(work)
    values = {'@BOOT_UUID@': BOOT_UUID, '@DATA_UUID@': DATA_UUID,
              '@STUB_GROUP@': STUB_GROUP, '@RESOURCES@': RESOURCES, '@STUB@': STUB,
              '@ASAHI@': ASAHI_STAGE1}
    for name, text in (('stage-stage1.sh', STAGE), ('arm-step2.sh', ARM), ('restore-asahi.sh', RESTORE)):
        for key in sorted(values, key=len, reverse=True):
            text = text.replace(key, values[key])
        if re.search(r'@[A-Z_]+@', text):
            raise ValueError('unfilled template value in ' + name)
        (out / name).write_text(text)
        (out / name).chmod(0o755)
    files = ['stage1.bin', 'stage1-ram.bin', 'dross/boot.bin', 'dross/boot-ram.bin', 'stage-stage1.sh', 'arm-step2.sh',
             'restore-asahi.sh']
    (out / 'SHA256SUMS').write_text(''.join(f'{sha(out / f)}  {f}\n' for f in files))
    desktop = json.loads((a.desktop / 'manifest.json').read_text())
    (out / 'manifest.json').write_text(json.dumps({
        'approved': '2026-11-12 ask_user 01a1d1d3: stage 1 with the dross-boot partition',
        'boot_partition': {'uuid': BOOT_UUID}, 'data_partition': {'uuid': DATA_UUID},
        'stub': {'group': STUB_GROUP, 'asahi_stage1_sha256': ASAHI_STAGE1},
        'gate': VERSION, 'rollback': ROLLBACK, 'fastread': FASTREAD, 'adt': ADT_VERSION, 'reused_dross': str(a.reuse_dross) if a.reuse_dross else None, 'chainload': spec.strip(), 'desktop_source': desktop['source'],
        'builder_source': subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip(),
        'files': {f: {'bytes': (out / f).stat().st_size, 'sha256': sha(out / f)} for f in files}}, indent=2) + '\n')
    print(out)


if __name__ == '__main__':
    main()
