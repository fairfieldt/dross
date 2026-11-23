#!/usr/bin/env python3
"""Check native service update and rollback, or hosted service SIGTERM, on Arm."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from guest import Guest, NATIVE, ROOT, VIRTIOD, build


def updates(work, accel, mixed):
    service, operator = build([NATIVE / 'service-check', NATIVE / 'initctl-fixture'])
    tree = work / 'disk-root'
    old_location = tree / 'dross-m2/oscar'
    programs = old_location / 'bin'
    programs.mkdir(parents=True)
    (tree / 'oscar').symlink_to('dross-m2/oscar')

    image = service.read_bytes()
    (programs / 'good').write_bytes(image + b'\0')
    (programs / 'good.source').write_text('newer 3000\n')
    # These are the same bytes once page-padded. Changing the exact file length
    # must allow init to reconsider a build it blacklisted.
    malformed = image[:20]
    for name, content in {'bad': malformed, 'bad-longer': malformed + b'\0'}.items():
        (programs / name).write_bytes(content)
    for name, content in {'stale': image, 'unrecorded': image,
                          'wrong-isa': image[:18] + b'\x3e\x00' + image[20:]}.items():
        (programs / name).write_bytes(content)
    (programs / 'stale.source').write_text('older 1000\n')
    (programs / 'wrong-isa.source').write_text('newer 3000\n')
    (programs / 'operator').write_bytes(operator.read_bytes())
    (old_location / 'marker.txt').write_text('native file attachment\n')
    (old_location / 'test.conf').write_text(
        'native /oscar/bin/operator %role=attachment @/disk/oscar/marker.txt=input @attached=ready\n')
    if mixed:
        (old_location / 'mixed.sh').write_text(
            'set -e\ntest "$(cat /disk/oscar/marker.txt)" = "native file attachment"\n'
            'mkdir /tmp/services\ncp /disk/oscar/bin/stale /tmp/services/service-check\n'
            'echo mixed shell: read the same disk and staged a legacy update\n')

    disk = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(disk), '64', str(tree)],
                   check=True, stdout=subprocess.DEVNULL)
    storage = 'unix-instance-only\nmount root /disk\n' if mixed else 'fs-shutdown fs-end\n'
    fs_grant = '@root=service' if mixed else '@fs-end=shutdown'
    conf = storage + (
        'channel disk\nchannel fsadmin\nchannel fsready\nchannel init-programs\n'
        'channel boot-service\nchannel attached\nchannel ctl\nchannel writer1\nchannel writer2\nchannel writer3\n'
        'broker @fsadmin=admin/files @init-programs=view/init-programs %rules/init-programs=programs:files '
        '@writer1=view/writer1 %rules/writer1=files:files @writer2=view/writer2 %rules/writer2=files:files '
        '@writer3=view/writer3 %rules/writer3=files:files\n'
        'files-directory init-programs programs /oscar /disk/oscar\n'
        'initctl ctl\n'
        'service service-check %service=live %shipped=/oscar/bin/live %image-time=2000 @boot-service=ready\n'
        'require boot-service 60000 7265616479\n'
        + VIRTIOD.format(extra='@disk=disk')
        + f'service fsd @disk=block @fsadmin=services @fsready=ready {fs_grant} %writable=1 '
          '%files-root=/oscar %programs-root=/oscar %shipped=/oscar/bin/fsd\n'
        'require fsready 60000 7265616479\n'
        'include /oscar/test.conf\n'
        'require attached 60000 66696c65\n'
    )
    if mixed:
        conf += ('check /bin/busybox 0 sh /disk/oscar/mixed.sh\n'
                 'service service-check %service=legacy\n')
    for name in ['stale', 'unrecorded', 'wrong-isa']:
        conf += f'service service-check %service={name} %shipped=/disk/oscar/bin/{name} %image-time=2000\n'
    for writer, image_name in [(1, 'good'), (2, 'bad'), (None, None), (3, 'bad-longer')]:
        conf += 'native-check initctl-fixture 0 %role=restart %target=live @+ctl=initctl'
        if image_name:
            conf += f' @writer{writer}=files-view %replace=bin/{image_name}'
            if image_name == 'good':
                conf += ' %source=bin/good.source'
        conf += '\n'
    guest = Guest(work, conf + 'reboot\n', disk=disk, accel=accel, rootfs=mixed, unixd=mixed,
                  modules=[('serviced', NATIVE / 'serviced'), ('service-check', service), ('initctl-fixture', operator)])
    try:
        guest.finish(120)
    finally:
        guest.close()
    output = bytes(guest.output).decode(errors='replace').replace('\r\n', '\n')
    for message in [
        'live: service-check: start 1, no handoff',
        'require fsready 60000 7265616479: Ok("ready")',
        'layout: /oscar is served from /dross-m2/oscar',
        'require attached 60000 66696c65: Ok("file")',
        'service live: start 2, shipped',
        'service-check: start 2, handoff "from start 1" with 1 handles, page intact',
        'service live: start 3\n',
        'service live: start 4\n',
        'service live: start 5\n',
        '(from older, shipped before this image was built) is retired',
        '(no record of what it was built from) is retired',
        'service wrong-isa: the shipped file is not a program for this machine',
        'power: disks finished',
    ]:
        if message not in output:
            raise RuntimeError(f'no {message!r}; see {guest.log}')
    if (('module/unixd' in output) != mixed or 'service live: start 1, shipped' in output
            or 'service fsd: start 1, shipped' in output
            or output.count('service live: the shipped build did not start') != 2):
        raise RuntimeError(f'Unix personality or incorrect rollback count; see {guest.log}')
    if mixed and ('mixed shell: read the same disk and staged a legacy update' not in output
                  or 'service legacy: start 1, shipped' not in output or 'vfs: /disk unmounted' not in output):
        raise RuntimeError(f'mixed shell, legacy update or unmount missing; see {guest.log}')
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    if not sbin.exists():
        sbin = Path('/usr/sbin')
    subprocess.run([str(sbin / 'e2fsck'), '-fn', str(disk)], check=True)
    mode = 'mixed' if mixed else 'native-only'
    print(f'ok {mode} service images: bundled boot, live update and handoff, rollback, exact length, old layout and file lookup')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel')
    parser.add_argument('--work', type=Path, help='new directory for the test disk and serial log')
    parser.add_argument('mode', nargs='?', default='native', choices=['native', 'mixed', 'hosted'])
    args = parser.parse_args()
    run = hosted if args.mode == 'hosted' else lambda work, accel: updates(work, accel, args.mode == 'mixed')
    if args.work:
        args.work.mkdir(parents=True)
        run(args.work.resolve(), args.accel)
    else:
        with tempfile.TemporaryDirectory(prefix='dross-service-images-') as directory:
            run(Path(directory), args.accel)


def hosted(work, accel):
    program = work / 'term-probe'
    subprocess.run(['zig', 'cc', '-target', 'aarch64-linux-musl', '-static', '-O2',
                    str(ROOT / 'unix/probe/service-term.c'), '-o', str(program)], check=True)
    conf = ('channel ctl\ninitctl ctl\n'
            'service term-probe %unix=1 %stop-ms=1500\n'
            'sleep 1000\n'
            'native-check initctl-fixture 0 %role=restart %target=term-probe @ctl=initctl\n'
            'sleep 1000\nreboot\n')
    guest = Guest(work, conf, accel=accel, rootfs=False,
                  modules=[('term-probe', program), ('initctl-fixture', NATIVE / 'initctl-fixture')])
    try:
        guest.finish(45)
    finally:
        guest.close()
    output = bytes(guest.output)
    expected = [b'hosted service: ready', b'hosted service: received SIGTERM', b'service term-probe: exited with 0']
    at = 0
    for message in expected:
        position = output.find(message, at)
        if position < 0:
            raise RuntimeError(f'no {message!r} after byte {at}; see {guest.log}')
        at = position + len(message)
    if (b'SIGTERM could not be sent' in output or b'module/rootfs.tar' in output
            or b'service term-probe: start 2' not in output or output.count(b'hosted service: ready') != 2):
        raise RuntimeError(f'hosted stop did not use the bare Unix instance; see {guest.log}')
    print('ok hosted service SIGTERM: handler ran and init restarted it without a root archive')


if __name__ == '__main__':
    main()
