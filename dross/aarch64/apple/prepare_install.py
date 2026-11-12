#!/usr/bin/env python3
"""Stage hallow's internal-SSD install: two partitions, dross boot images and the gated stage 1. No device access.

The user approved on 2026-11-12: shrink the macOS APFS container /dev/disk0s2 by 130 GiB, add 'dross-boot'
(FAT32, 2 GiB) and a 128 GiB Linux-type 'dross-data' left unformatted, and replace the stage 1 m1n1 of
'Dross development' by the gated m1n1 that chainloads dross/boot.bin from dross-boot.

OUT gets:
  stage1-m1n1.bin   chainloading m1n1 with the USB gate; install-macos.sh appends the dross-boot UUID
  dross/boot.bin    the installed desktop (gate marker + payload)
  dross/boot-ram.bin  the same desktop for a RAM test through the proxy, with a 60 s session
  install-macos.sh  run once in macOS with sudo: checks, partitions, copies, stages stage 1 (not active yet)
  arm-step2.sh      run later in macOS with sudo: re-arms the Asahi step 2 so recoveryOS installs stage 1
  SHA256SUMS, manifest.json
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m1n1_installed import MARKER, VERSION
from m1n1_chainload import VERSION as ROLLBACK

CONTAINER_BYTES = 991_663_489_024
SHRUNK_BYTES = 852_077_051_904
STUB_BYTES = 2_499_805_184
BOOT_BYTES = 2 * 1024**3
DATA_MIN_BYTES = 127 * 1024**3
LINUX_TYPE = '0FC63DAF-8483-4772-8E79-3D69D8477DE4'
STUB = '/Volumes/Dross development'
RESOURCES = STUB + '/Finish Installation.app/Contents/Resources'

INSTALL = r'''#!/bin/sh
# dross: partitions on hallow's internal SSD, dross boot images, and the new stage 1 staged (not yet active).
# Approved by the owner on 2026-11-12. Stops at the first unexpected state; nothing before that point is undone.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
stop() { echo "STOP: $*"; exit 1; }
[ "$(id -u)" = 0 ] || stop "run with sudo"
cd "$here" && shasum -a 256 -c SHA256SUMS >/dev/null || stop "staged files changed"
key() { diskutil info -plist "$1" > /tmp/dross-info.plist; plutil -extract "$2" raw -o - /tmp/dross-info.plist; }
size() { key "$1" Size; }
# The disk as read natively on 2026-11-12.
[ "$(size disk0s2)" = @CONTAINER@ ] || stop "disk0s2 is not the expected 991,663,489,024-byte container"
[ "$(size disk0s5)" = @STUB@ ] || stop "disk0s5 is not the expected Dross development stub"
diskutil list disk0 | grep -q DROSSBOOT && stop "a DROSSBOOT partition already exists"
[ -f "@RESOURCES@/boot.bin" ] || stop "stage 1 of Dross development not found"
diskutil apfs resizeContainer disk0s2 limits -plist > /tmp/dross-limits.plist
limit=$(plutil -extract MinimumSizePreferred raw -o - /tmp/dross-limits.plist)
[ "$limit" -le @SHRUNK@ ] || stop "macOS container can shrink only to $limit bytes"
echo "1/5 shrinking the macOS container to @SHRUNK@ bytes"
diskutil apfs resizeContainer disk0s2 @SHRUNK@B
echo "2/5 adding dross-boot (FAT32, 2 GiB)"
diskutil addPartition disk0s2 FAT32 DROSSBOOT @BOOT@B
boot=$(key /Volumes/DROSSBOOT DeviceIdentifier)
[ -n "$boot" ] || stop "DROSSBOOT not found after creating it"
echo "3/5 adding dross-data (Linux type, rest of the freed space, unformatted)"
diskutil addPartition "$boot" %@LINUX@% %noformat% 0
uuid=$(key "$boot" DiskUUID)
data=$(diskutil list disk0 | awk '/Linux Filesystem/{print $NF}')
[ "$(echo "$data" | wc -w)" -eq 1 ] || stop "expected exactly one Linux partition, found: $data"
[ "$(key "$data" Content)" = @LINUX@ ] || stop "$data is not the Linux-type partition"
echo "dross-data is $data, $(size "$data") bytes"
[ "$(size "$data")" -ge @DATAMIN@ ] || stop "dross-data is smaller than expected"
echo "4/5 copying dross boot images to /Volumes/DROSSBOOT/dross"
mkdir -p /Volumes/DROSSBOOT/dross
cp dross/boot.bin dross/boot-ram.bin /Volumes/DROSSBOOT/dross/
sync
(cd /Volumes/DROSSBOOT && shasum -a 256 dross/boot.bin dross/boot-ram.bin) > copied.txt
grep -F "$(grep ' dross/boot.bin$' SHA256SUMS)" copied.txt >/dev/null || stop "boot.bin copy differs"
grep -F "$(grep ' dross/boot-ram.bin$' SHA256SUMS)" copied.txt >/dev/null || stop "boot-ram.bin copy differs"
echo "5/5 staging stage 1 (active only after recoveryOS runs step 2)"
{ cat stage1-m1n1.bin; printf '@MARKER@chainload=%s;dross/boot.bin;dross/rollback;dross/previous.bin\n' "$uuid"; head -c 64 /dev/zero; } > stage1.bin
mount -u -w "@STUB@"
[ -f "@RESOURCES@/boot.bin.asahi" ] || cp "@RESOURCES@/boot.bin" "@RESOURCES@/boot.bin.asahi"
cp stage1.bin "@RESOURCES@/boot.bin"
sync
{ echo "dross_boot_partuuid $uuid"; echo "dross_boot_device $boot"; shasum -a 256 stage1.bin "@RESOURCES@/boot.bin" "@RESOURCES@/boot.bin.asahi"; diskutil list disk0; } > result.txt
cat result.txt
echo "Done. macOS is unchanged apart from its container size. Restart normally (Dross development)."
'''

ARM = r'''#!/bin/sh
# dross: re-arm the Asahi step 2 of Dross development, as the Asahi installer's m1n1 upgrade does, so that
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


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--chain-tools', type=Path, required=True, help='host-setup.py --chainloading output')
    p.add_argument('--tools', type=Path, required=True, help='host-setup.py output for stage 2')
    p.add_argument('--desktop', type=Path, required=True, help='prepare_independent.py output')
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    out = a.out.resolve()
    if not out.is_relative_to(ROOT / 'target') or out.exists():
        p.error('--out must be new, under this checkout target/')
    chain = json.loads((a.chain_tools / 'host-tools.json').read_text())
    if not chain.get('chainloading') or chain.get('dross_installed_boot') != VERSION or chain.get('dross_chainload_rollback') != ROLLBACK:
        p.error('--chain-tools must be a chainloading build with the current USB gate and rollback')
    m1n1 = a.chain_tools / 'vendor/m1n1/build/m1n1.bin'
    if sha(m1n1) != chain['m1n1_sha256']:
        p.error('chainloading m1n1 differs from its build receipt')
    (out / 'dross').mkdir(parents=True)
    shutil.copyfile(m1n1, out / 'stage1-m1n1.bin')
    standalone = HERE / 'standalone.py'
    work = ROOT / 'target' / (out.name + '-work')
    shutil.rmtree(work, ignore_errors=True)
    for name, extra in (('boot.bin', ['--installed']), ('boot-ram.bin', ['--session-seconds', '60'])):
        subprocess.run([sys.executable, standalone, '--tools', a.tools, '--desktop', a.desktop,
                        '--out', work / name, *extra], check=True)
        shutil.copyfile(work / name / 'boot.bin', out / 'dross' / name)
    shutil.rmtree(work)
    values = {'@CONTAINER@': str(CONTAINER_BYTES), '@SHRUNK@': str(SHRUNK_BYTES), '@STUB@': STUB,
              '@RESOURCES@': RESOURCES, '@BOOT@': str(BOOT_BYTES), '@LINUX@': LINUX_TYPE,
              '@MARKER@': MARKER.replace('\n', '\\n'), '@DATAMIN@': str(DATA_MIN_BYTES)}
    values['@STUB@'] = STUB
    for name, text in (('install-macos.sh', INSTALL), ('arm-step2.sh', ARM)):
        for key, value in values.items():
            text = text.replace(key, value)
        import re
        if re.search(r'@[A-Z]+@', text):
            raise ValueError('unfilled template value')
        (out / name).write_text(text)
        (out / name).chmod(0o755)
    files = ['stage1-m1n1.bin', 'dross/boot.bin', 'dross/boot-ram.bin', 'install-macos.sh', 'arm-step2.sh']
    (out / 'SHA256SUMS').write_text(''.join(f'{sha(out / f)}  {f}\n' for f in files))
    desktop = json.loads((a.desktop / 'manifest.json').read_text())
    (out / 'manifest.json').write_text(json.dumps({
        'approved': '2026-11-12 ask_user 01a1d1d3: 128 GiB data + 2 GiB boot; stage 1 with the dross-boot partition',
        'container_bytes': CONTAINER_BYTES, 'shrunk_bytes': SHRUNK_BYTES, 'boot_bytes': BOOT_BYTES,
        'data_min_bytes': DATA_MIN_BYTES, 'linux_type': LINUX_TYPE, 'gate': VERSION,
        'desktop_source': desktop['source'],
        'builder_source': subprocess.check_output(['git', '-C', str(ROOT), 'rev-parse', 'HEAD'], text=True).strip(),
        'files': {f: {'bytes': (out / f).stat().st_size, 'sha256': sha(out / f)} for f in files}}, indent=2) + '\n')
    print(out)


if __name__ == '__main__':
    main()
