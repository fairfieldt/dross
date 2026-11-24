#!/usr/bin/env python3
"""Storage shutdown outcomes on disposable ext4 images.

Build with `sh aarch64/build.sh` and `python3 unix/build.py --arch aarch64`.
Guest builds the native fixture programs it uses.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from guest import Guest, NATIVE, ROOT, VIRTIOD

SCRIPTS = {
    'refused': ['mount fault /fault', 'native hung-fs @fault=service %unmount-status=-16'],
    'missing': ['mount fault /fault', 'native hung-fs @fault=service'],
    'direct-unclean': ['mount fault /fault', 'native hung-fs @fault=service %unmount-status=-16'],
}
CASES = ['clean', 'refused', 'missing', 'flush', 'controller', 'bound', 'direct-unclean']
NATIVE_CASES = ['native', 'native-missing', 'native-unanswered', 'missing-unix', 'no-storage']


def ordered(output, markers):
    at = 0
    for marker in markers:
        at = output.index(marker, at) + len(marker)


def run(work, case, accel):
    image = work / 'disk.img'
    root = work / 'root'
    root.mkdir()
    (root / 'write.sh').write_text('echo lane-a > /disk/marker\n')
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(root)], check=True)
    modules = [('initctl-fixture', NATIVE / 'initctl-fixture')]
    conf = ['channel disk', 'channel ready', 'channel controller', 'mount root /disk']
    conf += SCRIPTS.get(case, [])
    if case in SCRIPTS:
        modules.append(('hung-fs', NATIVE / 'hung-fs'))
    conf += [VIRTIOD.format(extra='@disk=disk').strip()]
    provider = 'disk'
    if case == 'flush':
        provider = 'relay'
        modules.append(('block-relay', NATIVE / 'block-relay'))
        conf += ['channel arm', 'channel relay', 'native block-relay @disk=upstream @relay=client @arm=arm']
    exit_code = int(case == 'controller')
    conf += [
        f'native fsd @{provider}=block @root=service @ready=ready %writable=1',
        f'service initctl-fixture %role=controller @controller=ready %end-stop=1 %exit={exit_code}',
        'require ready 10000 7265616479',
        'require controller 10000 7265616479',
        'check /bin/busybox 0 sh /disk/write.sh',
    ]
    if case == 'flush':
        conf += ['native-check initctl-fixture 0 %role=arm-flush-failure @arm=arm']
    elif case == 'bound':
        conf += ['native-check initctl-fixture 0 %role=bound-prepare @resource/system=system']
    conf += ['start /bin/busybox reboot -f', 'sleep 60000'] if case == 'direct-unclean' else ['reboot']
    guest = Guest(work, '\n'.join(conf) + '\n', disk=image, modules=modules, accel=accel)
    started = time.monotonic()
    try:
        guest.child.wait(timeout=40)
    finally:
        guest.close()
    output = guest.output.decode(errors='replace')
    assert not any(marker in output for marker in ['panic on cpu', 'panicked at', 'checks FAILED']), guest.log
    has_clean_result = case in ('clean', 'bound')
    assert ('power: disks finished' in output) == has_clean_result, guest.log
    assert ('storage drain incomplete' in output) != has_clean_result, guest.log
    expected_exit = 'success' if has_clean_result or case == 'direct-unclean' else 'failure'
    assert f'aarch64: shutdown ({expected_exit})' in output, guest.log
    if case == 'refused':
        ordered(output, ['vfs: /fault: unmount incomplete (Filesystem(-16))', 'vfs: /disk unmounted',
                         'power: Unix filesystem drain incomplete (Filesystem(-16))'])
    if case == 'missing':
        ordered(output, ['hung-fs: request 19', 'vfs: /fault: unmount incomplete (Transport(TimedOut))',
                         'vfs: /disk unmounted', 'power: Unix filesystem drain incomplete (Transport(TimedOut))'])
    if case == 'flush':
        ordered(output, ['block-relay: refusing flush', 'fsd: block flush failed (-5)', 'fsd: shutdown incomplete',
                         'power: Unix filesystem drain incomplete (Filesystem(-5))'])
    if case in ('clean', 'controller', 'bound'):
        ordered(output, ['vfs: /disk unmounted', f'shutdown fixture: controller received stop, exiting {exit_code}'])
    else:
        assert 'shutdown fixture: controller received stop' not in output, guest.log
    if case == 'controller':
        assert 'controller stop incomplete (exit Some(1))' in output, guest.log
    if case == 'bound':
        ordered(output, ['shutdown fixture: bound kernel prepare returned Err(Transport(NotSupported))',
                         'power: finishing the disks', 'vfs: /disk unmounted'])
    if case == 'direct-unclean':
        ordered(output, ['power: Unix filesystem drain incomplete (Filesystem(-16))',
                         'power: forcing Unix Restart with incomplete storage drain'])
    if case != 'flush':
        e2fsprogs = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin' if sys.platform == 'darwin' else '/usr/sbin'))
        subprocess.run([e2fsprogs / 'e2fsck', '-fn', image], check=True)
        marker = subprocess.check_output([e2fsprogs / 'debugfs', '-R', 'cat /marker', image])
        assert marker == b'lane-a\n', marker
    print(f'PASS {case} ({time.monotonic() - started:.1f} s)', flush=True)


def run_native(work, case, accel):
    conf = []
    modules = []
    image = None
    marker = None
    if case == 'native':
        image = work / 'native.img'
        root = work / 'root'
        root.mkdir()
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(root)], check=True)
        conf += [
            'channel disk', 'channel files', 'channel ready',
            VIRTIOD.format(extra='@disk=disk').strip(),
            'fs-shutdown drain',
            'native fsd @disk=block @files=files @drain=shutdown @ready=ready %writable=1',
            'require ready 10000 7265616479',
            'native-check files-check 0 @files=files %seconds=0',
        ]
        modules.append(('files-check', NATIVE / 'files-check'))
    elif case == 'native-missing':
        conf += ['fs-shutdown absent']
        marker = 'power: filesystem absent drain incomplete (NotFound)'
    elif case == 'native-unanswered':
        conf += [
            'fs-shutdown absent',
            'native initctl-fixture %role=park @absent=shutdown',
        ]
        modules.append(('initctl-fixture', NATIVE / 'initctl-fixture'))
        marker = 'power: filesystem absent drain incomplete (TimedOut)'
    elif case == 'missing-unix':
        conf += ['mount absent /absent']
        marker = 'power: Unix filesystem drain incomplete (Transport(NotFound))'
    guest = Guest(work, '\n'.join([*conf, 'reboot', '']), disk=image, modules=modules, accel=accel, unixd=False)
    try:
        guest.child.wait(timeout=32)
    finally:
        guest.close()
    output = guest.output.decode(errors='replace')
    assert not any(line in output for line in ['panic on cpu', 'panicked at', 'checks FAILED']), guest.log
    if marker:
        ordered(output, [marker, 'power: storage drain incomplete', 'aarch64: shutdown (failure)'])
        assert 'power: disks finished' not in output, guest.log
    else:
        ordered(output, ['power: disks finished', 'aarch64: shutdown (success)'])
    if image:
        ordered(output, ['files-check: holding a file', 'power: filesystem drain drained', 'power: disks finished'])
        e2fsprogs = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin' if sys.platform == 'darwin' else '/usr/sbin'))
        subprocess.run([e2fsprogs / 'e2fsck', '-fn', image], check=True)
        assert subprocess.check_output([e2fsprogs / 'debugfs', '-R', 'cat /files-check', image]) == b'aftere'
    print(f'PASS {case}', flush=True)


def run_legacy(work, _case, accel):
    conf = '''channel fast
channel slow
native hung-fs @fast=service %unmount-status=0
native hung-fs @slow=service %unmount-status=0 %unmount-delay-ms=2200
native-check initctl-fixture 0 %role=legacy-prepare @module/legacy-unixd=unixd @resource/system=system @fast=fast @slow=slow
reboot
'''
    modules = [('legacy-unixd', NATIVE / 'unixd'),
               ('initctl-fixture', NATIVE / 'initctl-fixture'), ('hung-fs', NATIVE / 'hung-fs')]
    guest = Guest(work, conf, modules=modules, accel=accel, unixd=False)
    try:
        guest.finish(15)
    finally:
        guest.close()
    output = guest.output.decode(errors='replace')
    ordered(output, ['vfs: /slow: unmount incomplete (Transport(TimedOut))', 'vfs: /fast unmounted',
                     'shutdown fixture: legacy prepare returned Err(Transport(TimedOut))',
                     'vfs: /slow unmounted', 'shutdown fixture: legacy retry returned Ok(())'])
    assert output.count('vfs: /fast unmounted') == 1, guest.log
    print('PASS legacy-retry', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel')
    parser.add_argument('--logs', type=Path, help='retain serial logs for each case')
    parser.add_argument('cases', nargs='*')
    args = parser.parse_args()
    cases = {**dict.fromkeys(CASES, run), **dict.fromkeys(NATIVE_CASES, run_native), 'legacy-retry': run_legacy}
    for case in args.cases or cases:
        if case not in cases:
            parser.error(f'unknown case {case}')
        with tempfile.TemporaryDirectory(prefix=f'storage-shutdown-{case}-') as directory:
            work = Path(directory)
            try:
                cases[case](work, case, args.accel)
            finally:
                if args.logs and (work / 'qemu.log').exists():
                    args.logs.mkdir(parents=True, exist_ok=True)
                    (args.logs / f'{case}.log').write_bytes((work / 'qemu.log').read_bytes())


if __name__ == '__main__':
    main()
