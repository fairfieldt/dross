#!/usr/bin/env python3
"""Checks virtiod's devices end to end on QEMU virt, under HVF: an ext4 disk through fsd, across a reboot; fsd making a
new filesystem on a disk that held other bytes; Ethernet through
Netstack3, by SSH from this host into the guest; and the desktop's terminal on the GPU, typed into from the keyboard and
pointed at with the tablet; and a disk killed mid-write mounting again, read-only and writable (unclean). Needs
aarch64/build.sh virtio (the kernel) and unix/build.py --arch aarch64; each guest builds the native programs it packs
(aarch64/guest_programs.py)."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

from guest import DESKTOP, Guest, NATIVE, ROOT, UNIX, VIRTIOD, build
FONTS = ['NotoSans-Regular.ttf', 'NotoSansMono-Regular.ttf']


def resource_service(work):
    """The resource service apps take their fonts from, as every desktop graph has it (desktop_graph.py, `service
    oscar-resourced`): (its init lines, what the `broker` line adds for it, the rule the desktop view adds, modules).
    The FONTS must be among the guest's modules too."""
    sys.path.insert(0, str(ROOT / 'desktop/tools'))
    import desktop_graph
    pack = work / 'resources.pack'
    pack.write_bytes(desktop_graph.resources_pack())
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    return ('channel resourcesadmin\n',
            f'service oscar-resourced @resourcesadmin=admin @module/resources.pack=pack {fonts}\n',
            '@resourcesadmin=admin/resources ', ',desktop/resources:resources',
            [('oscar-resourced', DESKTOP / 'oscar-resourced'), ('resources.pack', pack)])


def tree(work):
    """The disk's starting contents: scripts for each boot, and a file to read back."""
    root = work / 'disk-root'
    (root / 'test').mkdir(parents=True)
    marker = bytes(range(256)) * 16384
    (root / 'test/marker').write_bytes(marker)
    (root / 'test/write.sh').write_text('''set -e
test "$(sha256sum /disk/test/marker | cut -d' ' -f1)" = "%s"
dd if=/dev/urandom of=/disk/test/random bs=65536 count=256 2>/dev/null
sha256sum /disk/test/random > /disk/test/random.sum
mkdir /disk/test/directory
echo first > /disk/test/directory/file
sync
echo disk: written
''' % hashlib.sha256(marker).hexdigest())
    (root / 'test/verify.sh').write_text('''set -e
test "$(sha256sum /disk/test/random)" = "$(cat /disk/test/random.sum)"
test "$(cat /disk/test/directory/file)" = first
rm -r /disk/test/directory
sync
echo disk: verified
''')
    (root / 'test/sshd.sh').write_text('''mkdir -p /etc/dropbear
/usr/sbin/dropbearconvert openssh dropbear /etc/test-hostkey /etc/dropbear/hostkey
echo sshd: starting
exec /usr/sbin/dropbear -F -r /etc/dropbear/hostkey -p 22
''')
    return root


def disk(work):
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(tree(work))], check=True,
                   stdout=subprocess.DEVNULL)
    return image


# A disk's fsd with its ready channel and init's wait for it: since unixd refuses a look into a mount nobody serves yet
# (EAGAIN, 7fae890f2), a script on /disk may start only once fsd serves it.
DISK_READY = 'channel fsready\n'
def served(fsd_line):
    return fsd_line.rstrip('\n') + ' @fsready=ready\nrequire fsready 60000 7265616479\n'


def disk_state(image):
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    header = subprocess.run([str(sbin / 'dumpe2fs'), '-h', str(image)], capture_output=True, text=True, check=True).stdout
    fields = dict(line.split(':', 1) for line in header.splitlines() if ':' in line)
    return fields['Filesystem state'].strip(), 'needs_recovery' in fields['Filesystem features'].split()


def clean(image, phase):
    """A boot ended by init.conf's `reboot` must leave its disk finished: marked clean, nothing in the journal to replay.
    (A disk the session end skipped needs replay at the next mount: #272 on hallow.)"""
    state, replay = disk_state(image)
    if state != 'clean' or replay:
        raise RuntimeError(f'{phase}: the reboot left the disk {state!r}'
                           f'{" with a journal to replay" if replay else ""}')


def block(work, accel):
    image = disk(work)
    start = 'channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk') \
        + served('native fsd @disk=block @root=service %writable=1')
    for phase in ['write', 'verify']:
        guest = Guest(work, start + f'check /bin/busybox 0 sh /disk/test/{phase}.sh\nreboot\n', disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        clean(image, f'disk {phase}')
        print(f'ok disk {phase}', flush=True)
    # The filesystem as Linux's tools see it, after the guest's journal commits.
    e2fsck = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin')) / 'e2fsck'
    result = subprocess.run([str(e2fsck), '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError('e2fsck: ' + result.stdout + result.stderr)
    print('ok e2fsck on the host', flush=True)


def formatted(work, accel):
    """fsd's %format=1 on a disk that held other bytes, as a new partition does: a new filesystem, written; then the
    same disk read-only by UUID; then %format=1 again, which must keep what is there."""
    image = work / 'blank.img'
    image.write_bytes(os.urandom(256 << 20))
    uuid = '5427c868-97ce-40d8-8ada-0cab94b35737'
    start = 'channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
    fsd = f'native fsd @disk=block @root=service @fsready=ready %uuid={uuid}'
    boots = [
        ('format', ' %writable=1 %format=1', ['mkdir /disk/formatted', 'cp /etc/os-release /disk/formatted/os-release']),
        # With the read-only walk: a disk fsd formatted and wrote must check clean.
        ('read-only', ' %check=1', ['test -f /disk/formatted/os-release', 'cmp /etc/os-release /disk/formatted/os-release']),
        ('format-again', ' %writable=1 %format=1', ['cmp /etc/os-release /disk/formatted/os-release']),
    ]
    for phase, options, commands in boots:
        checks = ''.join(f'check /bin/busybox 0 {command}\n' for command in commands)
        guest = Guest(work, start + fsd + options + '\nrequire fsready 60000 7265616479\n' + checks + 'reboot\n',
                      disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        clean(image, f'format {phase}')
        if phase == 'read-only' and b'check: clean' not in guest.output:
            raise RuntimeError(f'read-only: fsd\'s check of the disk it formatted is not clean; see {work / (phase + ".log")}')
        made = b'format: new ext4 filesystem' in guest.output
        if made != (phase == 'format'):
            raise RuntimeError(f'{phase}: format ran {made}; see {work / (phase + ".log")}')
        print(f'ok format {phase}', flush=True)
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    subprocess.run([sys.executable, str(ROOT / 'user/fsd/tests/check-recovery.py'), str(image)], check=True,
                   env=dict(os.environ, E2FSCK=str(sbin / 'e2fsck')), stdout=subprocess.DEVNULL)
    header = subprocess.run([str(sbin / 'dumpe2fs'), '-h', str(image)], capture_output=True, text=True).stdout
    if f'Filesystem UUID:          {uuid}' not in header or 'Filesystem volume name:   DROSSDATA' not in header:
        raise RuntimeError('format: label or UUID\n' + header)
    print('ok format: e2fsck, label and UUID on the host', flush=True)


def relabelled(work, accel):
    """A data disk found by its label, and one given up and made again. %label=DROSSDATA takes the disk fsd formatted
    and refuses another name; %replace with the wrong UUID writes nothing; with the right one, a new filesystem replaces
    the old (empty, its own UUID, DROSSDATA, e2fsck clean); the same line on the next boot formats nothing."""
    image = work / 'blank.img'
    image.write_bytes(os.urandom(256 << 20))
    old, new = '5427c868-97ce-40d8-8ada-0cab94b35737', '1fe568c6-a67c-41f2-b572-c20e9a12f582'
    start = 'channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
    fsd = 'native fsd @disk=block @root=service @fsready=ready'
    boots = [
        ('format', f' %writable=1 %format=1 %uuid={old}', ['mkdir /disk/old', 'cp /etc/os-release /disk/old/file'],
         b"format: new ext4 filesystem 'DROSSDATA'"),
        ('label', ' %label=DROSSDATA', ['cmp /etc/os-release /disk/old/file'], b'taken by %label'),
        ('label-other', ' %label=OTHER', [], b'not %label=OTHER'),
        ('replace-wrong', f' %writable=1 %format=1 %uuid={new} %replace=00000000-0000-0000-0000-000000000001', [],
         b'not the filesystem %replace names; not formatting'),
        ('replace', f' %writable=1 %format=1 %uuid={new} %replace={old}', ['test ! -e /disk/old'],
         b'replacing the one %replace named'),
        ('replace-again', f' %writable=1 %format=1 %uuid={new} %replace={old}', ['test ! -e /disk/old'],
         b'nothing to format'),
        # A repair: the same UUID made again on purpose, %replace naming it. The files written before are gone.
        ('remake-write', f' %writable=1 %uuid={new}', ['mkdir /disk/before'], b'ext4 ready'),
        ('remake', f' %writable=1 %format=1 %uuid={new} %replace={new}', ['test ! -e /disk/before'],
         b'replacing the one %replace named'),
    ]
    for phase, options, commands, expected in boots:
        before = hashlib.sha256(image.read_bytes()).hexdigest()
        checks = ''.join(f'check /bin/busybox 0 {command}\n' for command in commands)
        # A refused disk never reports ready (and init counts a wait that fails): only boots with checks wait for it.
        ready = 'require fsready 60000 7265616479\n' if commands else ''
        guest = Guest(work, start + fsd + options + '\n' + ready + checks + 'reboot\n', disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        clean(image, f'relabel {phase}')
        if expected not in guest.output:
            raise RuntimeError(f'{phase}: no {expected.decode()!r}; see {work / (phase + ".log")}')
        if phase in ('label-other', 'replace-wrong') and hashlib.sha256(image.read_bytes()).hexdigest() != before:
            raise RuntimeError(f'{phase}: the disk changed')
        print(f'ok relabel {phase}', flush=True)
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    result = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(image)], capture_output=True, text=True)
    header = subprocess.run([str(sbin / 'dumpe2fs'), '-h', str(image)], capture_output=True, text=True).stdout
    if result.returncode != 0 or f'Filesystem UUID:          {new}' not in header or 'Filesystem volume name:   DROSSDATA' not in header:
        raise RuntimeError('relabel: e2fsck, label or UUID\n' + result.stdout + header)
    print('ok relabel: the new filesystem is clean, DROSSDATA, with its own UUID', flush=True)


def disk_check(work, accel):
    """fsd's %check=1 on the disks the other tests make: a clean one passes (the disk fsd formats and writes, and one
    mkroot.py made, with its files), and one with a block freed under a file and a link count changed is caught, in
    the guest, before the mount."""
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    start = 'channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
    image = disk(work)
    def boot(name, expect):
        guest = Guest(work, start + served('native fsd @disk=block @root=service %check=1') + 'reboot\n',
                      disk=image, accel=accel)
        try:
            guest.finish(180)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{name}.log')
        lines = [l for l in guest.output.decode(errors='replace').splitlines() if 'check:' in l]
        if not any(expect in l for l in lines):
            raise RuntimeError(f'{name}: no {expect!r} in ' + repr(lines[:6]))
        print(f'ok disk-check {name}: ' + lines[0].split('check: ', 1)[1], flush=True)
        return lines
    boot('clean', 'check: clean')
    big = next(f for f in (work / 'disk-root/test').iterdir() if f.is_file() and f.stat().st_size > 65536).name
    out = subprocess.run([str(sbin / 'debugfs'), '-R', f'bmap /test/{big} 0', str(image)], capture_output=True, text=True)
    subprocess.run([str(sbin / 'debugfs'), '-w', '-R', f'freeb {out.stdout.strip()}', str(image)], check=True, capture_output=True)
    subprocess.run([str(sbin / 'debugfs'), '-w', '-R', 'sif /test links_count 7', str(image)], check=True, capture_output=True)
    lines = boot('damaged', 'check: PROBLEMS')
    for wanted in ('in use but marked free', '7 links'):
        if not any(wanted in l for l in lines):
            raise RuntimeError(f'damaged: no {wanted!r} in ' + repr(lines))
    print('ok disk-check: the damage was caught in the guest', flush=True)


def lwext4_check(work, accel):
    """fsd's %check=1 on folders lwext4 wrote: a script makes, deletes, renames and links many files and nested folders
    through fsd (as Tailscale's state and the Wi-Fi store are written on /system), then the next boot checks the disk
    before mounting, and the host's e2fsck checks it too. They must agree."""
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    root = work / 'disk-root'
    (root / 'test').mkdir(parents=True)
    (root / 'test/churn.sh').write_text('''set -e
mkdir -p /disk/t
cd /disk/t
i=0
while [ $i -lt 80 ]; do
  mkdir -p d$i/x/y
  echo $i > d$i/x/y/f
  echo $i > f$i
  i=$((i+1))
done
i=0
while [ $i -lt 80 ]; do
  if [ $((i % 3)) = 0 ]; then rm -r d$i; fi
  if [ $((i % 4)) = 0 ]; then mv f$i g$i; fi
  if [ $((i % 5)) = 0 ] && [ -e g$i ]; then ln g$i h$i; fi
  if [ $((i % 7)) = 0 ] && [ -e d$i ]; then mv d$i e$i; fi
  i=$((i+1))
done
dd if=/dev/urandom of=big bs=65536 count=64 2>/dev/null
rm f1 f2
sync
echo churn: done
''')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(root)], check=True,
                   stdout=subprocess.DEVNULL)
    start = 'channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
    for name, options, tail in [('write', ' %writable=1', 'check /bin/busybox 0 sh /disk/test/churn.sh\n'),
                                ('check', ' %check=1', '')]:
        guest = Guest(work, start + served('native fsd @disk=block @root=service' + options) + tail + 'reboot\n',
                      disk=image, accel=accel)
        try:
            guest.finish(240)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{name}.log')
    lines = [l for l in guest.output.decode(errors='replace').splitlines() if 'check:' in l]
    fsck = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(image)], capture_output=True, text=True)
    print('lwext4-check: e2fsck ' + ('clean' if fsck.returncode == 0 else 'NOT clean') + '; ' + '; '.join(lines[:6]), flush=True)
    if fsck.returncode != 0:
        raise RuntimeError('e2fsck: ' + fsck.stdout[-2000:])
    if not any('check: clean' in l for l in lines):
        raise RuntimeError('fsd\'s check disagrees with e2fsck: ' + repr(lines[:12]))
    print('ok lwext4-check: folders lwext4 wrote check clean, as e2fsck finds them', flush=True)


def network(work, accel):
    image = disk(work)
    address = '127.0.0.1'
    if shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10,
                                         env={**os.environ, 'TAILSCALE_BE_CLI': '1'}).strip().splitlines()[0]
    with socket.socket() as probe:
        probe.bind((address, 0))
        port = probe.getsockname()[1]
    conf = ('channel disk\nchannel ethernet\nchannel netready\nmount root /disk\n'
            'netservice netservice\n'
            + VIRTIOD.format(extra='@disk=disk @ethernet=ethernet')
            + 'native fsd @disk=block @root=service %writable=1\n'
            'native unix-netd @ethernet=ethernet @netservice=service @netready=ready\n'
            'wait netready 60000\n'
            'start /bin/busybox sh /disk/test/sshd.sh\n'
            'sleep 3000000\nreboot\n')
    guest = Guest(work, conf, disk=image, accel=accel,
                  modules=[('unix-netd', UNIX / 'esp/modules/unix-netd')],
                  arguments=['-netdev', f'user,id=net,hostfwd=tcp:{address}:{port}-:22',
                             '-device', 'virtio-net-device,netdev=net'])
    try:
        guest.wait_for(b'sshd: starting', 90)
        known = work / 'known_hosts'
        known.write_text(f'[{address}]:{port} ' + (UNIX / 'test-hostkey.pub').read_text())
        ssh = ['ssh', '-F', '/dev/null', '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
               '-o', 'StrictHostKeyChecking=yes', '-o', f'UserKnownHostsFile={known}', '-o', 'ConnectTimeout=30',
               '-i', str(UNIX / 'test-client'), '-p', str(port), f'root@{address}']
        def run(command, data=None):
            result = subprocess.run(ssh + [command], input=data, capture_output=True, timeout=120)
            if result.returncode != 0:
                raise RuntimeError(f'ssh {command}: {result.returncode} {result.stderr.decode(errors="replace")}')
            return result.stdout
        deadline = time.monotonic() + 60
        while True:
            try:
                machine = run('uname -m')
                break
            except (RuntimeError, subprocess.TimeoutExpired):
                guest.check()
                if time.monotonic() > deadline:
                    raise
                time.sleep(1)
        if machine.strip() != b'aarch64':
            raise RuntimeError(machine)
        print('ok SSH through virtio-net: authenticated, uname -m is aarch64', flush=True)
        payload = os.urandom(32 << 20)
        started = time.monotonic()
        result = run('cat > /disk/test/upload; sha256sum /disk/test/upload', payload)
        up = time.monotonic() - started
        if not result.startswith(hashlib.sha256(payload).hexdigest().encode()):
            raise RuntimeError(result)
        started = time.monotonic()
        if run('cat /disk/test/upload') != payload:
            raise RuntimeError('download differs')
        down = time.monotonic() - started
        print(f'ok 32 MiB to the disk and back over SSH: {32 / up:.1f} MiB/s up, {32 / down:.1f} MiB/s down', flush=True)
    finally:
        guest.close()


def network_restart(work, accel):
    """netd across a restart of its link's driver (DRIVER-RESTART.md, "Clients reconnect"). eth-relay sits between
    virtiod's NIC and netd as an init service and is restarted under a live SSH session: its next run takes the
    driver's Info over and sends it to netd first, as a restarted NIC driver does. netd must take that as the same
    link again rather than end, the open TCP connection must carry on, and a new one must work after."""
    image = disk(work)
    address = '127.0.0.1'
    if shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10,
                                         env={**os.environ, 'TAILSCALE_BE_CLI': '1'}).strip().splitlines()[0]
    with socket.socket() as probe:
        probe.bind((address, 0))
        port = probe.getsockname()[1]
    conf = ('channel disk\nchannel ethernet\nchannel relayed\nchannel netready\nmount root /disk\n'
            'netservice netservice\n'
            + VIRTIOD.format(extra='@disk=disk @ethernet=ethernet')
            + 'native fsd @disk=block @root=service %writable=1\n'
            'service eth-relay @ethernet=upstream @relayed=client\n'
            'native unix-netd @relayed=ethernet @netservice=service @netready=ready\n'
            'wait netready 60000\n'
            'start /bin/busybox sh /disk/test/sshd.sh\n'
            'sleep 3000000\nreboot\n')
    guest = Guest(work, conf, disk=image, accel=accel,
                  modules=[('unix-netd', UNIX / 'esp/modules/unix-netd'), ('eth-relay', NATIVE / 'eth-relay')],
                  arguments=['-netdev', f'user,id=net,hostfwd=tcp:{address}:{port}-:22',
                             '-device', 'virtio-net-device,netdev=net'])
    try:
        guest.wait_for(b'sshd: starting', 90)
        known = work / 'known_hosts'
        known.write_text(f'[{address}]:{port} ' + (UNIX / 'test-hostkey.pub').read_text())
        ssh = ['ssh', '-F', '/dev/null', '-o', 'BatchMode=yes', '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none',
               '-o', 'StrictHostKeyChecking=yes', '-o', f'UserKnownHostsFile={known}', '-o', 'ConnectTimeout=30',
               '-i', str(UNIX / 'test-client'), '-p', str(port), f'root@{address}']
        def run(command, data=None):
            result = subprocess.run(ssh + [command], input=data, capture_output=True, timeout=120)
            if result.returncode != 0:
                raise RuntimeError(f'ssh {command}: {result.returncode} {result.stderr.decode(errors="replace")}')
            return result.stdout
        deadline = time.monotonic() + 60
        while True:
            try:
                run('true')
                break
            except (RuntimeError, subprocess.TimeoutExpired):
                guest.check()
                if time.monotonic() > deadline:
                    raise
                time.sleep(1)
        # One connection open across the restart: it sends 16 MiB, the restart lands in the middle, and every byte
        # must arrive.
        payload = os.urandom(16 << 20)
        upload = subprocess.Popen(ssh + ['cat > /disk/test/upload; sha256sum /disk/test/upload'],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        sent = threading.Thread(target=lambda: (upload.stdin.write(payload), upload.stdin.close()))
        sent.start()
        time.sleep(0.5)
        restart = run('/usr/bin/initctl restart eth-relay && echo restarted')
        if b'restarted' not in restart:
            raise RuntimeError(f'initctl: {restart!r}')
        sent.join(120)
        out, err = upload.communicate(timeout=120)
        if upload.returncode != 0 or not out.startswith(hashlib.sha256(payload).hexdigest().encode()):
            raise RuntimeError(f'upload across the restart: {upload.returncode} {out!r} {err!r}')
        print('ok network-restart: 16 MiB sent over one connection across the link restart', flush=True)
        payload = os.urandom(8 << 20)
        result = run('cat > /disk/test/after; sha256sum /disk/test/after', payload)
        if not result.startswith(hashlib.sha256(payload).hexdigest().encode()):
            raise RuntimeError(result)
        output = guest.output
        for needed in (b'eth-relay: run 1: the driver', b'eth-relay: run 2: the last run', b'Info handed over'):
            if needed not in output:
                raise RuntimeError(f'no {needed.decode()!r}; see {work}/serial.log')
        if b'netd: stopped' in output:
            raise RuntimeError(f'netd ended; see {work}/serial.log')
        print('ok network-restart: a new connection after it; netd kept running', flush=True)
    finally:
        guest.close()


def location_restart(work, accel):
    """A broker client across a restart of its service (DRIVER-RESTART.md, "Clients reconnect"). location-check asks
    location/control's status every 100 ms through its view, with the reconnecting client oscar-gps uses; modemd
    (the fake backend, an init service here) is restarted under it. The client's channel dies with the old run: it
    must connect again through its view to the new run, which registers again on init's admin view, and not miss an
    answer."""
    root = tree(work)
    (root / 'test/restart.sh').write_text('''sleep 3
/usr/bin/initctl restart modemd && echo location-test: restarted
''')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(root)], check=True,
                   stdout=subprocess.DEVNULL)
    conf = ('channel disk\nchannel locadmin\nchannel locview\nchannel done\nmount root /disk\n'
            + VIRTIOD.format(extra='@disk=disk')
            + DISK_READY + served('native fsd @disk=block @root=service %writable=1')
            + 'broker @locadmin=admin/location @locview=view/check %rules/check=location/control:location\n'
            'service modemd @locadmin=services %backend=fake\n'
            'native location-check @locview=view %seconds=12\n'
            'check /bin/busybox 0 sh /disk/test/restart.sh\n'
            'check /bin/busybox 0 sleep 12\nreboot\n')
    guest = Guest(work, conf, disk=image, accel=accel,
                  modules=[('serviced', NATIVE / 'serviced'), ('modemd', NATIVE / 'modemd'),
                           ('location-check', NATIVE / 'location-check')])
    try:
        guest.finish(120)
    finally:
        guest.close()
    output = guest.output
    for needed in (b'location-check: first status, receiver started true', b'location-test: restarted',
                   b'modemd: fake backend stopped', b'fake location backend, run 2',
                   b'connected again, to a new run of location/control'):
        if needed not in output:
            raise RuntimeError(f'no {needed.decode()!r}; see {work}')
    summary = re.search(rb'location-check: (\d+) answered, (\d+) failed', output)
    if not summary:
        raise RuntimeError(f'location-check never finished; see {work}')
    answered, failed = int(summary[1]), int(summary[2])
    if failed or answered < 60:
        raise RuntimeError(f'location-check: {answered} answered, {failed} failed; see {work}')
    print(f'ok location-restart: the client connected again to the new run; {answered} answers, none failed', flush=True)


NETSTACK = ROOT / 'netstack3/target/aarch64-unknown-none/release'


def echo_server(address=None):
    """A TCP echo server reachable through QEMU's NAT. Defaults to the host's tailnet address when available."""
    import socketserver
    if address is None and shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10,
                                         env={**os.environ, 'TAILSCALE_BE_CLI': '1'}).strip().splitlines()[0]

    class Echo(socketserver.BaseRequestHandler):
        def handle(self):
            while data := self.request.recv(65536):
                self.request.sendall(data)

    socketserver.ThreadingTCPServer.daemon_threads = True
    server = socketserver.ThreadingTCPServer((address or '127.0.0.1', 0), Echo)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def provider_boundaries(work, accel, mixed):
    """The same native file and TCP client across an fsd restart, alone or alongside a Unix shell."""
    root = work / 'disk-root'
    (root / 'home').mkdir(parents=True)
    image = work / 'disk.img'
    server = echo_server('127.0.0.1')
    port = server.server_address[1]
    try:
        if mixed:
            (root / 'restart.sh').write_text('set -e\n'
                f'nc 10.0.2.2 {port} < /disk/home/marker > /tmp/echo\n'
                'cmp /disk/home/marker /tmp/echo\n/usr/bin/initctl restart fsd\n')
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(root)], check=True)
        routes = 'unix-instance-only\nmount root /disk\nnetservice netservice\n' if mixed else 'fs-shutdown fs-end\nchannel ctl\ninitctl ctl\n'
        fs_grant = '@root=service' if mixed else '@fs-end=shutdown'
        net_grant = '@netservice=service' if mixed else ''
        restart = ('check /bin/busybox 0 sh /disk/restart.sh\n' if mixed else
                   'native-check initctl-fixture 0 %role=restart %target=fsd @ctl=initctl\n')
        providers = ('channel disk\nchannel ethernet\nchannel fsready\nchannel netready\nchannel network\n'
                'channel fsadmin\nchannel fsview\nchannel before\nchannel resume\nchannel after\n' + routes
                + 'broker @fsadmin=admin/files @fsview=view/app %rules/app=files:files\n'
                + VIRTIOD.format(extra='@disk=disk @ethernet=ethernet')
                + f'service fsd @disk=block @fsadmin=services @fsready=ready {fs_grant} %stop-ms=20000 '
                  '%files-root=/home %writable=1\n'
                  'require fsready 30000 7265616479\n'
                + f'native unix-netd @ethernet=ethernet @netready=ready @network=native/connect {net_grant} '
                  '%ip=10.0.2.15 %prefix=24 %gateway=10.0.2.2\n'
                  'require netready 30000 7265616479\n')
        conf = (f'native native-provider-check @fsview=files-view @network=network @before=before @resume=resume '
                  f'@after=after %port={port}\nrequire before 20000 7265616479\n' + restart
                + 'send resume resume\nrequire after 20000 7265616479\n')
        modules = [('serviced', NATIVE / 'serviced'), ('unix-netd', UNIX / 'native/aarch64-unknown-none/release/unix-netd'),
                   ('native-provider-check', NATIVE / 'native-provider-check')]
        if not mixed:
            modules.append(('initctl-fixture', NATIVE / 'initctl-fixture'))
        def boot(actions):
            return Guest(work, providers + actions, disk=image, unixd=mixed, modules=modules, accel=accel,
                         arguments=['-netdev', 'user,id=net', '-device', 'virtio-net-device,netdev=net'])

        guest = boot('native-check native-provider-check 0 @fsview=files-view %prepare=1\nsleep 120000\n')
        try:
            guest.wait_for(b'native-provider-check exited with Ok(0)', 60)
        finally:
            guest.close()
        shutil.copyfile(guest.log, work / 'power-cut.log')
        if disk_state(image) == ('clean', False):
            raise RuntimeError('the power cut did not leave an unfinished mount')
        guest = boot(conf + 'reboot\n')
        try:
            guest.finish(120)
        finally:
            guest.close()
        if b'service fsd: start 2' not in guest.output:
            raise RuntimeError(f'fsd did not restart; see {guest.log}')
        grants = next(line for line in guest.output.splitlines() if b'init: started with' in line)
        if (b'module/unixd ' in grants) != mixed or (b'module/rootfs.tar ' in grants) != mixed:
            raise RuntimeError(f'unexpected init grants: {grants!r}')
        clean(image, 'provider restart')
    finally:
        server.shutdown()
        server.server_close()


def stepper(guest):
    """Waits for one of two-link-check's markers, failing at once if it does."""
    def step(marker):
        deadline = time.monotonic() + 120
        while marker not in guest.output:
            if b'two-link-check: FAILED' in guest.output:
                raise RuntimeError(f'two-link-check failed; see {guest.log}')
            if time.monotonic() > deadline:
                raise RuntimeError(f'no {marker!r} in 120 s; see {guest.log}')
            guest.wait_for(b'', 1)
            time.sleep(.1)
    return step


def two_links(work, accel):
    """One netd with two virtio-net links, wired (10.0.2.0/24) and a second as Wi-Fi (10.0.3.0/24), both by DHCP.
    The harness takes links down and up between the guest's steps (two-link-check): wired down moves new connections
    and DNS to the second link and stops wired connections; wired back is preferred again while a second-link
    connection goes on; second link down stops only its own. Needs netstack3's unix-netd and two-link-check for
    aarch64-unknown-none."""
    server = echo_server()
    address, port = server.server_address
    monitor = work / 'monitor.sock'
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            + VIRTIOD.format(extra='@ethernet=ethernet @ethernet2=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
              '@resolver=native/resolver %dhcp=1 %dhcp2=1\n'
              'wait netready 60000\n'
              f'native two-link-check @network=network @resolver=resolver %target={address}:{port} '
              '%wired=10.0.2.15 %wifi=10.0.3.15\n'
              'sleep 3000000\nreboot\n')
    # virtiod gives @ethernet the first network device it finds, at the lowest transport: the last on this line.
    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=['-netdev', 'user,id=wifi,net=10.0.3.0/24',
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02',
                             '-netdev', 'user,id=wired',
                             '-device', 'virtio-net-device,netdev=wired,mac=52:54:00:00:00:01'])
    step = stepper(guest)
    try:
        step(b'two-link-check: STEP wired')
        if b'link 2 NIC [52, 54, 00, 00, 00, 02]' not in guest.output:
            raise RuntimeError(f'the second link is not the second device; see {guest.log}')
        monitor_command(monitor, 'set_link wired off')
        step(b'two-link-check: STEP wifi')
        if b'netd: DNS server 10.0.3.3' not in guest.output:
            raise RuntimeError(f'DNS did not move to the second link\'s lease; see {guest.log}')
        print('ok wired down: new connections and DNS by the second link, wired connection stopped', flush=True)
        monitor_command(monitor, 'set_link wired on')
        step(b'two-link-check: STEP wired-again')
        if b'netd: DNS server 10.0.2.3' not in guest.output.split(b'STEP wifi')[1]:
            raise RuntimeError(f'DNS did not return to wired; see {guest.log}')
        print('ok wired back: preferred again, second-link connection kept', flush=True)
        monitor_command(monitor, 'set_link wifi off')
        step(b'two-link-check: PASS')
        print('ok second link down: its connection stopped, wired went on', flush=True)
    finally:
        guest.close()
        server.shutdown()


def late_wired(work, accel):
    server = echo_server()
    address, port = server.server_address
    conf = ('channel ethernet\nchannel ethernet2\nchannel relayed\nchannel netready\nchannel network\nchannel resolver\n'
            + VIRTIOD.format(extra='@ethernet=ethernet @ethernet2=ethernet2')
            + 'native unix-netd @relayed=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
              '@resolver=native/resolver %dhcp=1 %dhcp2=1\nwait netready 1000\n'
              f'native two-link-check @network=network @resolver=resolver %target={address}:{port} '
              '%wired=10.0.2.15 %wifi=10.0.3.15 %late-wired=1\n'
              'sleep 16000\nservice eth-relay @ethernet=upstream @relayed=client\nsleep 3000000\nreboot\n')
    guest = Guest(work, conf, accel=accel, rootfs=False,
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check'),
                           ('eth-relay', NATIVE / 'eth-relay')],
                  arguments=['-netdev', 'user,id=wifi,net=10.0.3.0/24',
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02',
                             '-netdev', 'user,id=wired',
                             '-device', 'virtio-net-device,netdev=wired,mac=52:54:00:00:00:01'])
    try:
        step = stepper(guest)
        step(b'two-link-check: STEP wifi-before-wired')
        step(b'two-link-check: PASS')
        print('ok late first adapter: wired connects, existing Wi-Fi TCP and DNS continue', flush=True)
    finally:
        guest.close()
        server.shutdown()


def offline_adapters(work, accel):
    conf = ('native-check loopback-net-test 0 @module/unix-netd=netd-image\nreboot\n')
    guest = Guest(work, conf, accel=accel, rootfs=False,
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('loopback-net-test', NETSTACK / 'loopback-net-test')])
    try:
        guest.finish(60)
        if b'loopback-net-test: ALL PASSED' not in guest.output:
            raise RuntimeError(f'offline adapter checks failed; see {guest.log}')
        print('ok absent, down, malformed and silent adapters; loopback survives late adapter discovery', flush=True)
    finally:
        guest.close()


def wifi_only(work, accel, silent_first=False):
    """No wired NIC: virtiod closes the wired channel, as usbd does with no USB Ethernet, and the second link alone
    carries connections and DNS from its lease, through its link going down and coming back."""
    server = echo_server()
    address, port = server.server_address
    monitor = work / 'monitor.sock'
    # virtiod's own @ethernet is netd's second link; its @ethernet2, netd's wired one, has no device and closes.
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            + VIRTIOD.format(extra='@ethernet2=ethernet @ethernet=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
              '@resolver=native/resolver %dhcp2=1\n'
              'wait netready 60000\n'
              f'native two-link-check @network=network @resolver=resolver %target={address}:{port} %wifi=10.0.3.15\n'
              'sleep 3000000\nreboot\n')
    if silent_first:
        # The missing USB adapter keeps its channel open for hotplug. It never sends Info or closes the endpoint.
        conf = conf.replace('@ethernet2=ethernet @ethernet=ethernet2', '@ethernet2=ethernet')

    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=['-netdev', 'user,id=wifi,net=10.0.3.0/24',
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02'])
    step = stepper(guest)
    try:
        step(b'two-link-check: STEP wifi-only')
        if (not silent_first and b'first adapter stopped: PeerClosed' not in guest.output) or b'netd: DNS server 10.0.3.3' not in guest.output:
            raise RuntimeError(f'netd did not start without wired and take DNS from the lease; see {guest.log}')
        print('ok no wired link: the second link carries connections and DNS', flush=True)
        if silent_first:
            time.sleep(16)  # Past the primary adapter's former 15-second startup timeout.
        monitor_command(monitor, 'set_link wifi off')
        step(b'two-link-check: STEP wifi-down')
        monitor_command(monitor, 'set_link wifi on')
        step(b'two-link-check: PASS')
        print('ok second link down and back', flush=True)
    finally:
        guest.close()
        server.shutdown()


def wired_no_router(work, accel):
    """Wired by DHCP with %router=0, as hallow's Wi-Fi soak: wired keeps its address and subnet, and connections to
    elsewhere leave by the second link from the start, through it going down and coming back."""
    server = echo_server()
    address, port = server.server_address
    monitor = work / 'monitor.sock'
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\nchannel resolver\n'
            + VIRTIOD.format(extra='@ethernet=ethernet @ethernet2=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/connect '
              '@resolver=native/resolver %dhcp=1 %router=0 %hostname=wired-check %dhcp2=1\n'
              'wait netready 60000\n'
              f'native two-link-check @network=network @resolver=resolver %target={address}:{port} %wifi=10.0.3.15\n'
              'sleep 3000000\nreboot\n')
    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=['-netdev', 'user,id=wifi,net=10.0.3.0/24',
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02',
                             '-netdev', 'user,id=wired',
                             '-device', 'virtio-net-device,netdev=wired,mac=52:54:00:00:00:01'])
    step = stepper(guest)
    try:
        step(b'two-link-check: STEP wifi-only')
        if b'netd: DHCP bound 10.0.2.15/24 from 10.0.2.2 for' not in guest.output or b', no router' not in guest.output:
            raise RuntimeError(f'wired did not take its lease without the router; see {guest.log}')
        print('ok wired leased without its router: connections leave by the second link', flush=True)
        monitor_command(monitor, 'set_link wifi off')
        step(b'two-link-check: STEP wifi-down')
        monitor_command(monitor, 'set_link wifi on')
        step(b'two-link-check: PASS')
        print('ok second link down and back, wired never the way out', flush=True)
    finally:
        guest.close()
        server.shutdown()


def same_subnet(work, accel):
    """Both links on one subnet, as wired and Wi-Fi on a home network: two user networks with the same 10.0.2.0/24.
    Wired is static (10.0.2.206), the second link takes 10.0.2.15 by DHCP once it comes up. The host pulls 3 MB through
    each address, before the second link joins and for a minute after, and every transfer must finish quickly.
    (A QEMU hub joining both NICs to one network stalls even with a separate netd per NIC: it holds every port's
    traffic while any one NIC is behind, so it can't stand for a switch here.)"""
    ports = []
    for _ in range(2):
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            ports.append(probe.getsockname()[1])
    wired_port, wifi_port = ports
    monitor = work / 'monitor.sock'
    conf = ('channel ethernet\nchannel ethernet2\nchannel netready\nchannel network\n'
            + VIRTIOD.format(extra='@ethernet=ethernet @ethernet2=ethernet2')
            + 'native unix-netd @ethernet=ethernet @ethernet2=ethernet2 @netready=ready @network=native/network '
              '%ip=10.0.2.206 %prefix=24 %gateway=10.0.2.2 %dhcp2=1\n'
              'wait netready 60000\n'
              'native two-link-check @network=network %listen=7\n'
              'sleep 3000000\nreboot\n')
    # A switch keeps unicast to its own port: a reply that left by the wrong link reaches a network with no such
    # connection, and its pull fails.
    networks = ['-netdev', f'user,id=wired,hostfwd=tcp:127.0.0.1:{wired_port}-10.0.2.206:7',
                '-netdev', f'user,id=wifi,hostfwd=tcp:127.0.0.1:{wifi_port}-10.0.2.15:7']
    guest = Guest(work, conf, accel=accel, rootfs=False, monitor=f'unix:{monitor},server,nowait',
                  modules=[('unix-netd', NETSTACK / 'unix-netd'), ('two-link-check', NETSTACK / 'two-link-check')],
                  arguments=[*networks,
                             '-device', 'virtio-net-device,netdev=wifi,mac=52:54:00:00:00:02',
                             '-device', 'virtio-net-device,netdev=wired,mac=52:54:00:00:00:01'])
    payload = os.urandom(3 << 20)

    def pull(port, what):
        started = time.monotonic()
        with socket.create_connection(('127.0.0.1', port), timeout=30) as s:
            s.settimeout(30)
            back = bytearray()
            sender = threading.Thread(target=s.sendall, args=(payload,), daemon=True)
            sender.start()
            while len(back) < len(payload):
                try:
                    chunk = s.recv(1 << 20)
                except TimeoutError:
                    raise RuntimeError(f'{what}: stalled after {len(back)} of {len(payload)} bytes, '
                                       f'{time.monotonic() - started:.1f} s in; see {guest.log}') from None
                if not chunk:
                    raise RuntimeError(f'{what}: connection ended after {len(back)} bytes; see {guest.log}')
                back += chunk
            sender.join()
        seconds = time.monotonic() - started
        if back != payload:
            raise RuntimeError(f'{what}: echo differs')
        return seconds

    times = {'wired before': [], 'wired after': [], 'second after': []}
    try:
        deadline = time.monotonic() + 10
        while not monitor.exists() and time.monotonic() < deadline:
            time.sleep(.05)
        monitor_command(monitor, 'set_link wifi off')
        guest.wait_for(b'two-link-check: listening on 7', 120)
        for _ in range(3):
            times['wired before'].append(pull(wired_port, 'wired before the second link'))
        monitor_command(monitor, 'set_link wifi on')
        guest.wait_for(b'DHCP bound 10.0.2.15/24', 60)
        end = time.monotonic() + 60
        while time.monotonic() < end:
            times['wired after'].append(pull(wired_port, 'wired with the second link up'))
            times['second after'].append(pull(wifi_port, 'the second link'))
        guest.check()
    finally:
        guest.close()
    summary = {k: f'{len(v)} pulls, {min(v):.2f}-{max(v):.2f} s' for k, v in times.items() if v}
    print(f'ok same subnet: {summary}', flush=True)
    (work / 'times.json').write_text(json.dumps(times))
    slow = max(times['wired before'])
    if max(times['wired after'] + times['second after']) > max(5 * slow, 3):
        raise RuntimeError(f'transfers slowed with both links on one subnet: {times}')


def monitor_command(path, line):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        client.sendall(line.encode() + b'\n')
        # The monitor echoes the command, then prompts when it's done.
        reply = b''
        while reply.count(b'(qemu)') < 2:
            reply += client.recv(4096)


def tablet(path, x, y):
    """Sends an absolute pointer position through QMP, as HMP's mouse_move can only send relative ones."""
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        stream = client.makefile('rwb')
        stream.readline()
        def execute(request):
            stream.write(json.dumps(request).encode() + b'\n')
            stream.flush()
            while True:
                reply = json.loads(stream.readline())
                if 'error' in reply:
                    raise RuntimeError(reply)
                if 'return' in reply:
                    return
        execute({'execute': 'qmp_capabilities'})
        execute({'execute': 'input-send-event', 'arguments': {'events': [
            {'type': 'abs', 'data': {'axis': 'x', 'value': x}}, {'type': 'abs', 'data': {'axis': 'y', 'value': y}}]}})


def changes_display(socket_path, work, action, what):
    before = screen(socket_path, work, 'before')[2]
    action()
    deadline = time.monotonic() + 15
    while screen(socket_path, work, 'after')[2] == before:
        if time.monotonic() > deadline:
            # Whether it's the one event that was lost, or everything since.
            action()
            time.sleep(2)
            again = screen(socket_path, work, 'after')[2] != before
            raise RuntimeError(f'{what} changed nothing on the display; {"it did on a retry" if again else "nor did a retry"}')
        time.sleep(.2)


def screen(path, work, name):
    """The display, as QEMU has it: width, height and RGB bytes."""
    dump = work / f'{name}.ppm'
    dump.unlink(missing_ok=True)
    monitor_command(path, f'screendump {dump}')
    deadline = time.monotonic() + 10
    while not dump.exists() or dump.stat().st_size < 1000:
        if time.monotonic() > deadline:
            raise RuntimeError('no screen dump')
        time.sleep(.05)
    time.sleep(.2)
    data = dump.read_bytes()
    magic, width, height, maximum, pixels = data.split(maxsplit=4)
    if magic != b'P6' or maximum != b'255':
        raise RuntimeError(f'screen dump header {magic} {maximum}')
    return int(width), int(height), pixels


def typed(text):
    """QEMU's key names for what a US keyboard types as `text`."""
    names = {' ': 'spc', '-': 'minus', '/': 'slash', '.': 'dot', ';': 'semicolon', '\n': 'ret'}
    shifted = {'>': 'dot', '_': 'minus', '"': 'apostrophe', '|': 'backslash'}
    for character in text:
        if character in shifted:
            yield 'shift-' + shifted[character]
        elif character.isupper():
            yield 'shift-' + character.lower()
        else:
            yield names.get(character, character)


def drawn(socket_path, work, guest):
    """Waits for the desktop to draw on virtio-gpu; its screen."""
    deadline = time.monotonic() + 60
    while True:
        width, height, pixels = screen(socket_path, work, 'desktop')
        colors = len({pixels[at:at + 3] for at in range(0, len(pixels), 3 * 97)})
        if (width, height) == (1280, 800) and colors >= 3:
            return width, height, pixels, colors
        guest.check()
        if time.monotonic() > deadline:
            raise RuntimeError(f'the desktop never drew: {width}x{height}, {colors} colors')
        time.sleep(.5)


def desktop(work, accel):
    image = disk(work)
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    qmp_path = socket_path.with_suffix('.qmp')
    socket_path.unlink(missing_ok=True)
    qmp_path.unlink(missing_ok=True)
    session = ('%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format')
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    conf = ('channel disk\nchannel seat\nchannel term\nmount root /disk\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service %writable=1\n'
            'start unix-terminal-bridge @term=terminal %columns=82 %rows=24\n'
            'native oscar-session @module/oscar-windowd=module/oscar-windowd @module/oscar-terminal=module/oscar-terminal '
            f'{fonts} @display=display @seat=input @term=terminal %app=terminal {session}\n'
            'sleep 3000000\nreboot\n')
    modules = [('unix-terminal-bridge', UNIX / 'esp/modules/unix-terminal-bridge'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-terminal']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, disk=image, accel=accel, modules=modules, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-qmp', f'unix:{qmp_path},server,nowait',
                             '-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    try:
        guest.wait_for(b'virtiod: display 1280x800', 60)
        guest.wait_for(b'virtiod: virtiod: 3 devices started', 60)
        width, height, pixels, colors = drawn(socket_path, work, guest)
        print(f'ok the desktop on virtio-gpu: {width}x{height}, {colors} sampled colors', flush=True)
        # The terminal's shell is up once a key echoes on the display.
        before = pixels
        for name in typed('ec'):
            monitor_command(socket_path, f'sendkey {name}')
        deadline = time.monotonic() + 30
        while True:
            pixels = screen(socket_path, work, 'echoed')[2]
            if pixels != before:
                break
            if time.monotonic() > deadline:
                raise RuntimeError('typing changed nothing on the display')
            time.sleep(.2)
        print('ok keys reach the terminal and change the display', flush=True)
        changes_display(socket_path, work, lambda: monitor_command(socket_path, 'mouse_move 120 90'), 'moving the mouse')
        print('ok the mouse moves the pointer', flush=True)
        changes_display(socket_path, work, lambda: tablet(qmp_path, 3000, 25000), 'moving the tablet')
        print('ok the tablet moves the pointer', flush=True)
        # The rest of a command, with shifted characters, whose result outlives the guest.
        for name in typed('ho Typed_OK > /disk/result; sync; /bin/busybox reboot -f\n'):
            monitor_command(socket_path, f'sendkey {name}')
        guest.finish(60)
    finally:
        guest.close()
        socket_path.unlink(missing_ok=True)
        qmp_path.unlink(missing_ok=True)
    debugfs = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin')) / 'debugfs'
    result = subprocess.run([str(debugfs), '-R', 'cat /result', str(image)], capture_output=True, text=True)
    if 'Typed_OK' not in result.stdout:
        raise RuntimeError(f'the typed command left: {result.stdout!r}')
    print('ok the typed command ran: its file is on the disk', flush=True)


def qmp_events(path, *events):
    """Sends input events through QMP: a key or button pressed with no release, say."""
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        stream = client.makefile('rwb')
        stream.readline()
        for request in [{'execute': 'qmp_capabilities'},
                        {'execute': 'input-send-event', 'arguments': {'events': list(events)}}]:
            stream.write(json.dumps(request).encode() + b'\n')
            stream.flush()
            while True:
                reply = json.loads(stream.readline())
                if 'error' in reply:
                    raise RuntimeError(reply)
                if 'return' in reply:
                    break


def seat_restart(work, accel):
    """windowd across a restart of a seat writer (DRIVER-RESTART.md §4): seat-relay sits between virtiod's seat and
    the window server as an init service and is restarted with `initctl restart` while a key and the left button are
    held. The new run's reset must release them (the key's repeat stops on the display, no key-up sent), windowd must go
    on, and keys typed after the restart must reach the terminal: the command they type leaves its file on the disk."""
    image = disk(work)
    (work / 'disk-root/test/restart.sh').write_text('''until [ -e /disk/test/go ]; do sleep 0.1; done
echo seat-test: go
sleep 4
/usr/bin/initctl restart seat-relay && echo seat-test: restarted
''')
    image.unlink()
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(work / 'disk-root')],
                   check=True, stdout=subprocess.DEVNULL)
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    qmp_path = socket_path.with_suffix('.qmp')
    socket_path.unlink(missing_ok=True)
    qmp_path.unlink(missing_ok=True)
    session = ('%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format')
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    # virtiod writes its seat to the relay, and the relay to the window server, as its own writer.
    conf = ('channel disk\nchannel seat\nchannel relayed\nchannel term\nmount root /disk\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service %writable=1\n'
            'service seat-relay @seat=upstream @relayed=seat\n'
            'start unix-terminal-bridge @term=terminal %columns=82 %rows=24\n'
            'native oscar-session @module/oscar-windowd=module/oscar-windowd @module/oscar-terminal=module/oscar-terminal '
            f'{fonts} @display=display @relayed=input @term=terminal %app=terminal {session}\n'
            'start /bin/busybox sh /disk/test/restart.sh\n'
            'sleep 3000000\nreboot\n')
    modules = [('unix-terminal-bridge', UNIX / 'esp/modules/unix-terminal-bridge'), ('seat-relay', NATIVE / 'seat-relay'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-terminal']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, disk=image, accel=accel, modules=modules, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-qmp', f'unix:{qmp_path},server,nowait',
                             '-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    def changing(name, seconds):
        """Where the display above the taskbar (whose clock ticks) changes within this long: x0, y0, x1, y1, or None."""
        width, height, before = screen(socket_path, work, name)
        top = 3 * width * (height - 32)
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            time.sleep(.25)
            after = screen(socket_path, work, name)[2]
            if after[:top] != before[:top]:
                changed = [at // 3 for at in range(0, top, 3) if after[at:at + 3] != before[at:at + 3]]
                xs, ys = [at % width for at in changed], [at // width for at in changed]
                return min(xs), min(ys), max(xs), max(ys)
        return None
    key = lambda down: {'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': 'a'}}}
    button = lambda down: {'type': 'btn', 'data': {'down': down, 'button': 'left'}}
    try:
        guest.wait_for(b'seat-relay: run 1 writes the seat', 60)
        drawn(socket_path, work, guest)
        relay = re.search(rb'seat-relay: run 1 writes the seat as ([0-9a-f]{8})', guest.output).group(1)
        print(f'ok the desktop drew through seat-relay (writer {relay.decode()})', flush=True)
        for name in typed('touch /disk/test/go\n'):
            monitor_command(socket_path, f'sendkey {name}')
        guest.wait_for(b'seat-test: go', 30)
        # Held, and never let go until after the restart: the window server's repeat types until it hears a release.
        qmp_events(qmp_path, key(True), button(True))
        time.sleep(1)
        if not (area := changing('held', 5)):
            raise RuntimeError('a held key did not repeat on the display')
        print(f'ok a held key repeats (the display changed at {area})', flush=True)
        guest.wait_for(b'seat-test: restarted', 30)
        guest.wait_for(b'seat-relay: run 2 writes the seat', 30)
        line = rb'windowd: seat writer ' + relay + rb' run 2: released (\d+) held'
        deadline = time.monotonic() + 10
        while not (released := re.search(line, guest.output)):
            if time.monotonic() > deadline:
                raise RuntimeError(f'windowd said nothing of the relay\'s second run; see {guest.log}')
            time.sleep(.1)
        # The key and the button, and the keyboard state that says the key is down.
        if int(released.group(1)) < 3:
            raise RuntimeError(f'windowd released {released.group(1)} held at the restart, not the key, the button and '
                               f'the keyboard state; see {guest.log}')
        time.sleep(1)
        if area := changing('released', 3):
            raise RuntimeError(f'the key still repeats after the writer restarted: the display changed at {area}')
        print(f'ok the restart released what the first run held ({released.group(1).decode()}): the repeat stopped', flush=True)
        if b'windowd: the seat' in guest.output or b'session: windowd' in guest.output:
            raise RuntimeError(f'windowd ended; see {guest.log}')
        qmp_events(qmp_path, key(False), button(False))
        # A line of a's, then a command typed through the relay's second run, whose result outlives the guest.
        for name in typed('\necho After_OK > /disk/result; sync; /bin/busybox reboot -f\n'):
            monitor_command(socket_path, f'sendkey {name}')
        guest.finish(60)
    finally:
        guest.close()
        socket_path.unlink(missing_ok=True)
        qmp_path.unlink(missing_ok=True)
    debugfs = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin')) / 'debugfs'
    result = subprocess.run([str(debugfs), '-R', 'cat /result', str(image)], capture_output=True, text=True)
    if 'After_OK' not in result.stdout:
        raise RuntimeError(f'the command typed after the restart left: {result.stdout!r}')
    print('ok keys after the restart reached the terminal: the typed command left its file on the disk', flush=True)


def click(path, x, y, width=1280, height=800):
    """A left click at a display position, through QMP's absolute pointer."""
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(str(path))
        stream = client.makefile('rwb')
        stream.readline()
        def execute(command, **arguments):
            stream.write(json.dumps({'execute': command, 'arguments': arguments}).encode() + b'\n')
            stream.flush()
            while True:
                reply = json.loads(stream.readline())
                if 'error' in reply:
                    raise RuntimeError(reply)
                if 'return' in reply:
                    return
        execute('qmp_capabilities')
        position = [{'type': 'abs', 'data': {'axis': 'x', 'value': x * 32767 // (width - 1)}},
                    {'type': 'abs', 'data': {'axis': 'y', 'value': y * 32767 // (height - 1)}}]
        execute('input-send-event', events=position)
        time.sleep(.2)
        for down in [True, False]:
            execute('input-send-event', events=[{'type': 'btn', 'data': {'button': 'left', 'down': down}}])
            time.sleep(.2)


def png(path, width, height, pixels):
    import struct
    import zlib
    rows = b''.join(b'\0' + pixels[y * width * 3:(y + 1) * width * 3] for y in range(height))
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    path.write_bytes(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
                     + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b''))


def tray(work, accel):
    """The taskbar's status icons on the desktop, with the Wi-Fi fake, a fake battery and netd on a wired virtio NIC:
    each icon appears, each opens its panel, a network is joined with a password from the keyboard, and the wired
    icon follows its cable. Screenshots of each step are left in the work directory (keep them with --keep)."""
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    qmp_path = socket_path.with_suffix('.qmp')
    socket_path.unlink(missing_ok=True)
    qmp_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        port = probe.getsockname()[1]
    # A disk for the desktop's settings, with the home directory fsd serves as the user's files. The time zone the tray
    # kept there before settingsd is imported once, into settingsd's private store beside it.
    home = work / 'disk-root'
    (home / 'home/.oscar').mkdir(parents=True)
    (home / 'home/.oscar/settings').write_text('timezone Europe/Paris\n')
    # And, for the last session, a build of the tray to put where init looks for a shipped service while the desktop
    # runs, then `initctl restart`, as `desktop/tools/ship.py --restart oscar-tray` does on a real machine
    # (user/init/src/service.rs).
    (home / 'staged').mkdir()
    (home / 'test').mkdir()
    # Without their debug lines, as ship.py sends them: the guest's /tmp is small.
    sys.path.insert(0, str(ROOT / 'rv64'))
    from module import compact
    for path in build([DESKTOP / name for name in ['oscar-tray', 'tray-power-fake']]):
        (home / 'staged' / path.name).write_bytes(compact(path.read_bytes()))
    (home / 'test/ship.sh').write_text('echo ship: waiting\nsleep 25\nmkdir -p /tmp/services\ncp /disk/staged/oscar-tray /tmp/services/oscar-tray.new\n'
                                       'mv /tmp/services/oscar-tray.new /tmp/services/oscar-tray\necho ship: tray in place\n'
                                       # Init takes a shipped build when it starts a run, which initctl asks for.
                                       '/usr/bin/initctl restart oscar-tray\n'
                                       # Then the battery's service restarts under the tray, as powerd's does.
                                       # The guest's /tmp holds one build at a time; init leaves a running program alone when its
                                       # shipped file goes.
                                       'sleep 20\nrm /tmp/services/oscar-tray\ncp /disk/staged/tray-power-fake /tmp/services/tray-power-fake.new\n'
                                       'mv /tmp/services/tray-power-fake.new /tmp/services/tray-power-fake\necho ship: battery service in place\n'
                                       '/usr/bin/initctl restart tray-power-fake\n'
                                       # And settingsd: it reads its store and gives every value again; the tray reconnects.
                                       'sleep 25\n/usr/bin/initctl restart oscar-settingsd\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '160', str(home)], check=True, stdout=subprocess.DEVNULL)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel wifiadmin\nchannel poweradmin\nchannel netadmin\n'
            'channel ethernet\nchannel netready\nchannel shot\nchannel shotnet\nchannel disk\nchannel fsadmin\nmount root /disk\n'
            'channel audiocontrol\nchannel micadmin\nchannel tray\nchannel trayview\nchannel camadmin\nchannel camview\n'
            'channel settings\nchannel settingsadmin\nchannel settingsview\n'
            'broker @wifiadmin=admin/wifi @poweradmin=admin/power @netadmin=admin/net @fsadmin=admin/files @micadmin=admin/microphone '
            '@services=view/desktop %rules/desktop=net/connect:network,files:files '
            '@trayview=view/tray %rules/tray=wifi/control:wifi,power:power,net/connect:network,files:files,microphone/state:microphone,camera/status:camera,desktop/settings:settings '
            '@settingsadmin=admin/settings @settingsview=view/settingsd %rules/settingsd=settings:files,files:files,wifi/control:wifi '
            '@camadmin=admin/camera @camview=view/check %rules/check=camera:camera,camera/status:camera\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display @ethernet=ethernet %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services %writable=1 %files-root=/home %settings-root=/settings\n'
            'native wifi-fake @wifiadmin=services\n'
            'service tray-power-fake @poweradmin=services %percent=82 %charging=1\n'
            'native tray-volume-fake @audiocontrol=control\n'
            'native tray-mic-fake @micadmin=services MICROPHONE\n'
            'native camera-fake @camadmin=services\n'
            'native unix-netd @ethernet=ethernet @netadmin=services @netready=ready @shotnet=native/listen %dhcp=1\n'
            'service oscar-settingsd @settings=window @settingsadmin=admin @settingsview=services @audiocontrol=volume\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher @tray=tray @settings=settings @shot=screenshot %app=none {session}\n'
            'native oscar-screenshot @shot=windowd @shotnet=network %port=5999\n'
            f'native oscar-launcher @launch=windowd @services=services {fonts}\n'
            f'service oscar-tray @tray=tray @trayview=services {fonts}\n'
            'CAMERA'
            'SHIP'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('wifi-fake', NATIVE / 'wifi-fake'), 
               # Where netstack3/build-netd.py --arch aarch64 leaves it.
               ('unix-netd', UNIX / 'native/aarch64-unknown-none/release/unix-netd'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-tray',
                                                     'tray-power-fake', 'tray-volume-fake', 'tray-mic-fake', 'oscar-screenshot',
                                                     'oscar-settingsd']],
               ('camera-fake', NATIVE / 'camera-fake'), ('camera-check', NATIVE / 'camera-check'),
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    def boot(microphone='', ship='', camera=''):
        # In the first session nothing uses the microphone; in the second something does for a while. In the third
        # the Unix side's shell ships a new tray.
        return Guest(work, conf.replace(' MICROPHONE', microphone).replace('SHIP', ship).replace('CAMERA', camera), accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                     arguments=['-qmp', f'unix:{qmp_path},server,nowait',
                                '-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                                '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device',
                                '-netdev', f'user,id=wired,hostfwd=tcp:127.0.0.1:{port}-:5999',
                                '-device', 'virtio-net-device,netdev=wired'])
    guest = boot()
    shots = []
    def shot(name):
        width, height, pixels = screen(socket_path, work, 'shot')
        path = work / f'{len(shots) + 1:02}-{name}.png'
        png(path, width, height, pixels)
        shots.append(path)
        return pixels
    def icon(pixels, index):
        """The 16 by 16 pixels of the tray's icon at this place from the left."""
        return b''.join(pixels[((768 + 8 + y) * 1280 + 6 + 22 * index) * 3:][:48] for y in range(16))
    def settle(what, changed_from=None, timeout=20):
        """Waits for the display to stop changing, and to differ from `changed_from` if that's given."""
        deadline = time.monotonic() + timeout
        last = None
        while True:
            pixels = screen(socket_path, work, 'settle')[2]
            if pixels == last and (changed_from is None or pixels != changed_from):
                return pixels
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'{what}: the display never showed it; see {guest.log}')
            last = pixels
            time.sleep(.4)
    def keys(text):
        for name in text:
            monitor_command(socket_path, f'sendkey {name}')
            time.sleep(.08)
    WIRED, WIFI, VOLUME, BATTERY = [(14 + 22 * index, 784) for index in range(4)]
    try:
        for marker in [b'settingsd: imported the user\'s earlier settings', b'settingsd: timezone Europe/Paris', b'settingsd: serving',
                       b'tray: started', b'tray: settings', b'tray: wifi Some(Idle)', b'tray: volume Some(Volume { level: 50, muted: false })',
                       b'tray: battery Some(Battery { percent: 82, power: Charging })', b'tray: wired Some(Wired { up: true']:
            guest.wait_for(marker, 90)
        idle = settle('the icons')
        shot('desktop-with-tray')
        face = bytes([0xaa]) * 3
        for index, name in enumerate(['wired', 'Wi-Fi', 'volume', 'battery']):
            if len(icon(idle, index).replace(face, b'')) < 3 * 16 or icon(idle, index)[:3] != face:
                raise RuntimeError(f'no {name} icon on the taskbar; see {shots[-1]}')
        print('ok four icons: wired, Wi-Fi, volume and battery, each from its service', flush=True)
        # Wi-Fi: the list, then Home with its password, all from the keyboard.
        click(qmp_path, *WIFI)
        settle('the Wi-Fi panel', idle)
        # The panel opens saying it's looking; the networks follow at its next refresh, a second later at most.
        time.sleep(2.5)
        listed = settle('the networks', idle)
        shot('wifi-networks')
        # The pointer chooses a row, which shows its button; Enter then joins it, as the button would.
        click(qmp_path, 60, 493)
        chosen = settle('the chosen network', listed)
        shot('wifi-network-chosen')
        keys(['ret'])
        asked = settle('the password form', chosen)
        shot('wifi-password')
        keys(list('password1') + ['ret'])
        guest.wait_for(b'tray: wifi Some(Bars(4))', 30)
        joined = settle('the joined network', asked)
        shot('wifi-connected')
        if icon(joined, 1) == icon(idle, 1):
            raise RuntimeError('the Wi-Fi icon did not change on joining')
        print('ok Wi-Fi: listed, joined Home with a typed password, four bars on the taskbar', flush=True)
        click(qmp_path, *WIFI)
        closed = settle('the Wi-Fi panel closing', joined)
        # Volume: the slider from the keyboard, then mute, each reaching the service and the icon.
        click(qmp_path, *VOLUME)
        panel = settle('the volume panel', closed)
        shot('volume')
        keys(['right', 'right'])
        guest.wait_for(b'tray-volume-fake: level 60', 20)
        louder = settle('the volume up', panel)
        keys(['tab', 'spc'])
        guest.wait_for(b'tray-volume-fake: level 60, muted', 20)
        muted = settle('mute', louder)
        shot('volume-muted')
        if icon(muted, 2) == icon(idle, 2):
            raise RuntimeError('the volume icon does not show mute')
        click(qmp_path, *VOLUME)
        closed = settle('the volume panel closing', muted)
        print('ok volume: the slider and mute reach the service and the icon', flush=True)
        # Battery.
        click(qmp_path, *BATTERY)
        battery = settle('the battery panel', closed)
        shot('battery')
        click(qmp_path, *BATTERY)
        closed = settle('the battery panel closing', battery)
        print('ok battery: its panel opens and closes', flush=True)
        # The guest's own picture of its screen, as hardware tests take one, is what QEMU shows.
        with socket.create_connection(('127.0.0.1', port), timeout=20) as client:
            own = b''
            while chunk := client.recv(1 << 20):
                own += chunk
        magic, width, height, maximum, own = own.split(maxsplit=4)
        (work / 'screenshot-from-guest.ppm').write_bytes(b'P6\n%s %s\n255\n' % (width, height) + own)
        if (magic, int(width), int(height), maximum) != (b'P6', 1280, 800, b'255') or own != screen(socket_path, work, 'settle')[2]:
            raise RuntimeError('oscar-screenshot does not match the display')
        with socket.create_connection(('127.0.0.1', port), timeout=20) as client:
            client.sendall(b'crop 940 360 340 440\n')
            client.shutdown(socket.SHUT_WR)
            part = b''
            while chunk := client.recv(1 << 20):
                part += chunk
        whole = screen(socket_path, work, 'settle')[2]
        if part != b'P6\n340 440\n255\n' + b''.join(whole[((360 + y) * 1280 + 940) * 3:][:340 * 3] for y in range(440)):
            raise RuntimeError('oscar-screenshot: a cropped picture is not that part of the display')
        # Its click is a click: it closes the battery panel reopened here, as the pointer's would.
        click(qmp_path, *BATTERY)
        reopened = settle('the battery panel again', closed)
        with socket.create_connection(('127.0.0.1', port), timeout=20) as client:
            client.sendall(b'tap %d %d\n' % BATTERY)
            client.shutdown(socket.SHUT_WR)
            if client.recv(16) != b'ok\n':
                raise RuntimeError('oscar-screenshot did not acknowledge a tap')
        closed = settle('the battery panel closing on a remote click', reopened)
        print('ok oscar-screenshot: the guest\'s own picture matches the display, and its click closes a panel', flush=True)
        # Wired: its panel, then the cable out and back.
        click(qmp_path, *WIRED)
        wired = settle('the network panel', closed)
        shot('network')
        monitor_command(socket_path, 'set_link wired off')
        guest.wait_for(b'tray: wired Some(Wired { up: false', 30)
        unplugged = settle('the cable out', wired)
        shot('network-unplugged')
        if icon(unplugged, 0) == icon(wired, 0):
            raise RuntimeError('the wired icon did not change with the cable out')
        monitor_command(socket_path, 'set_link wired on')
        deadline = time.monotonic() + 40
        while guest.output.count(b'tray: wired Some(Wired { up: true') < 2:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the wired icon did not come back; see {guest.log}')
            time.sleep(.2)
        back = settle('the cable back', unplugged)
        if icon(back, 0) != icon(wired, 0):
            raise RuntimeError('the wired icon is not as it was with the cable back')
        # Using another window closes a panel: here, turning Wi-Fi off first, then a click on the desktop.
        click(qmp_path, *WIRED)
        closed = settle('the network panel closing', back)
        click(qmp_path, *WIFI)
        settle('the Wi-Fi panel again', closed)
        time.sleep(2.5)
        panel = settle('the networks again', closed)
        # The switch is the first control; Shift-Tab from the list reaches it, and Space turns Wi-Fi off.
        keys(['shift-tab', 'spc'])
        guest.wait_for(b'tray: wifi Some(Off)', 30)
        off = settle('Wi-Fi off', panel)
        shot('wifi-off')
        if icon(off, 1) in (icon(idle, 1), icon(joined, 1)):
            raise RuntimeError('the Wi-Fi icon does not show the radio off')
        print('ok wired follows its cable; Wi-Fi off shows on the taskbar', flush=True)
        # The clock: a press opens the time zones, typing finds one, Enter sets it, and the clock shows it at once.
        def clock(pixels):
            return b''.join(pixels[((773 + y) * 1280 + 1212) * 3:][:64 * 3] for y in range(24))
        click(qmp_path, 600, 300)
        closed = settle('the Wi-Fi panel closing for another window', off)
        if b'tray: time zone' in guest.output:
            raise RuntimeError('a time zone was set before anyone chose one')
        click(qmp_path, 1244, 784)
        zones = settle('the time zones', closed)
        shot('time-zones')
        keys(list('asia') + ['slash'] + list('kol') + ['ret'])
        guest.wait_for(b'tray: time zone Asia/Kolkata', 30)
        kolkata = settle('the clock in another zone', zones)
        shot('clock-in-kolkata')
        if clock(kolkata) == clock(closed):
            raise RuntimeError('the clock did not change with its time zone')
        if b'tray: time zone Asia/Kolkata refused' in guest.output or b'settingsd: the store didn\'t take a change' in guest.output:
            raise RuntimeError('the time zone was not saved')
        print('ok the clock: a press lists the time zones, and the one set shows at once', flush=True)
        guest.close()
        shutil.copy(guest.log, work / 'serial-1.log')
        # The next session starts in that zone: the setting is in the user's files.
        # And, once the microphone is done with, a program streams from the camera for a while.
        # A program streams from the camera from the start, for about 20 s; later something captures from a microphone.
        guest = boot(' %start-ms=45000 %for-ms=8000', camera='native camera-check @camview=view %frames=600\n')
        # Every icon is up before this session's pictures: the wired one waits for its address.
        # settingsd gives the next session what was set in this one, from its store: the zone, the volume and mute, and
        # Wi-Fi off. The old file isn't imported again.
        for marker in [b'settingsd: store read', b'settingsd: timezone Asia/Kolkata', b'settingsd: volume 60', b'settingsd: mute 1',
                       b'settingsd: wifi 0', b'tray: wired Some(Wired { up: true', b'tray: volume Some(Volume { level: 60, muted: true })',
                       b'tray: battery Some', b'tray: wifi Some(Off)', b'tray: camera in use']:
            guest.wait_for(marker, 90)
        if b'settingsd: imported' in guest.output:
            raise RuntimeError('the old settings file was imported a second time')
        streaming = settle('the camera indicator')
        shot('camera-in-use')
        print('ok the time zone is kept for the next session', flush=True)
        # The camera indicator: there only while a program streams, between volume and battery.
        guest.wait_for(b'tray: camera not in use', 60)
        quiet = settle('the camera indicator gone', streaming)
        shot('next-session')
        if icon(streaming, 3) == icon(quiet, 3) or icon(streaming, 4) != icon(quiet, 3):
            raise RuntimeError('the camera indicator is not between volume and battery')
        if b'tray: camera in use' in guest.output[guest.output.rfind(b'tray: camera not in use'):]:
            raise RuntimeError('the camera indicator came back after the stream ended')
        if b'camera-check: camera off after its client left' not in guest.output:
            raise RuntimeError('camera-check did not finish; see the log')
        print('ok the camera indicator shows only while a program streams', flush=True)
        # The microphone indicator: there only while something captures, between volume and battery.
        if b'tray: microphone\n' not in guest.output.replace(b'\r', b'') or b'tray: microphone in use' in guest.output:
            raise RuntimeError('the microphone service was not reached, or something already captures')
        guest.wait_for(b'tray-mic-fake: capturing', 60)
        guest.wait_for(b'tray: microphone in use', 10)
        live = settle('the microphone indicator', quiet)
        shot('microphone-in-use')
        if icon(live, 3) == icon(quiet, 3) or icon(live, 4) != icon(quiet, 3):
            raise RuntimeError('the microphone indicator is not between volume and battery')
        if icon(live, 3) == icon(streaming, 3):
            raise RuntimeError('the microphone indicator looks like the camera\'s')
        guest.wait_for(b'tray-mic-fake: stopped', 20)
        guest.wait_for(b'tray: microphone not in use', 10)
        after = settle('the indicator gone', live)
        if [icon(after, index) for index in range(4)] != [icon(quiet, index) for index in range(4)]:
            raise RuntimeError('the microphone indicator stayed after the capture ended')
        print('ok the microphone indicator shows only while something captures', flush=True)
        guest.close()
        shutil.copy(guest.log, work / 'serial-2.log')
        # A new tray shipped to the running desktop takes over without a restart, and its icons come back.
        guest = boot(ship='start /bin/busybox sh /disk/test/ship.sh\n')
        for marker in [b'tray: started', b'tray: battery Some', b'tray: wired Some(Wired { up: true']:
            guest.wait_for(marker, 90)
        first = settle('the desktop a third time')
        for marker in [b'service oscar-tray: restarting for initctl', b'tray: stopping, as asked',
                       b'service oscar-tray: start 2, shipped', b'tray: started, run 2']:
            guest.wait_for(marker, 120)
        if b'did not stop when asked' in guest.output:
            raise RuntimeError('the tray did not leave when init asked it to')
        deadline = time.monotonic() + 40
        while guest.output.count(b'tray: battery Some') < 2 or guest.output.count(b'tray: wired Some(Wired { up: true') < 2:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the shipped tray did not bring its icons back; see {guest.log}')
            time.sleep(.2)
        again = settle('the shipped tray')
        shot('shipped-tray')
        if [icon(again, index) for index in range(4)] != [icon(first, index) for index in range(4)]:
            raise RuntimeError('the taskbar is not as it was after the tray was replaced')
        click(qmp_path, *BATTERY)
        settle('the shipped tray\'s battery panel', again)
        print('ok a tray shipped to the running desktop replaces the old one through init, icons and panels working', flush=True)
        # The battery's service restarts: the tray keeps its icon meanwhile, finds the new run and goes on.
        held = settle('before the battery service restarts')
        for marker in [b'service tray-power-fake: start 2, shipped', b'tray: power connection lost, looking again']:
            guest.wait_for(marker, 90)
        after_loss = guest.output.rfind(b'tray: power connection lost')
        deadline = time.monotonic() + 30
        while b'tray: power\r\n' not in guest.output[after_loss:] and b'tray: power\n' not in guest.output[after_loss:]:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the tray did not reconnect to the restarted battery service; see {guest.log}')
            time.sleep(.2)
        if b'tray: battery None' in guest.output[after_loss:]:
            raise RuntimeError('the battery icon went away while its service restarted')
        time.sleep(4)
        if icon(settle('after the battery service restarted'), 3) != icon(held, 3):
            raise RuntimeError('the battery icon is not as it was after its service restarted')
        print('ok the battery service restarts under the tray: its icon stays, and the tray reconnects', flush=True)
        # settingsd restarts: it reads its store, gives the session its values again, and the tray connects again.
        before = len(guest.output)
        for marker in [b'service oscar-settingsd: restarting for initctl', b'settingsd: serving, run 2']:
            guest.wait_for(marker, 90)
        deadline = time.monotonic() + 30
        while b'tray: settings' not in guest.output[before:]:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the tray did not reconnect to the restarted settingsd; see {guest.log}')
            time.sleep(.2)
        if b'settingsd: timezone Asia/Kolkata' not in guest.output[before:]:
            raise RuntimeError('the restarted settingsd did not give the session its time zone again')
        while b'tray: volume Some(Volume { level: 60, muted: true })' not in guest.output[before:]:
            guest.check()
            if time.monotonic() > deadline:
                raise RuntimeError(f'the tray did not get the volume from the restarted settingsd; see {guest.log}')
            time.sleep(.2)
        ready = settle('before the volume panel')
        click(qmp_path, *VOLUME)
        settle('the volume panel after settingsd restarted', ready)
        keys(['left'])
        guest.wait_for(b'tray-volume-fake: level 55, muted', 20)
        print('ok settingsd restarts: its values hold, and the tray reconnects and sets the volume through it', flush=True)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
        qmp_path.unlink(missing_ok=True)


def recorder(work, accel):
    """The Recorder app against the fake microphone (audiod's mic-fake): Enter presses Record, the microphone state
    goes in use, Enter presses Stop, and `Recording 1.wav` on the disk is a mono 48 kHz WAV of the fake's 1 kHz tone
    as long as the recording ran. During the first take the fake is restarted (`initctl restart mic-fake`): the
    recording carries on through it with a short silence. A second take becomes `Recording 2.wav`."""
    import struct
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    # Once the first take has begun, restart the microphone service under it.
    (home / 'restart.sh').write_text('while ! ls /disk/home/.Recording* > /dev/null 2>&1; do sleep 1; done\nsleep 1\n'
                                     '/usr/bin/initctl restart mic-fake\necho restart: $?\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    apps = work / 'apps.conf'
    # Recorder has the microphone reach; Notepad, beside it, has files only and gets no microphone handle.
    apps.write_text('recorder oscar-recorder native 320x132 files,microphone,resources Recorder\n')
    channel, resourced, admin, rule, resource_modules = resource_service(work)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel micadmin\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            + channel + 'mount root /disk\n'
            'broker @micadmin=admin/microphone @fsadmin=admin/files ' + admin + '@services=view/desktop '
            '%rules/desktop=microphone:microphone,microphone/state:microphone,files:files' + rule + '\n'
            + resourced
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            # The launcher connects a program's services when it starts it: the files must be there by then.
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home\n'
            'require fsready 60000 7265616479\n'
            'service mic-fake @micadmin=services\n'
            'start /bin/busybox sh /disk/restart.sh\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            f'native oscar-launcher @launch=windowd @services=services @module/apps.conf=apps '
            f'@module/oscar-recorder=module/oscar-recorder {fonts} %start=recorder\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('mic-fake', NATIVE / 'mic-fake'), ('apps.conf', apps), *resource_modules,
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-recorder']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    seconds = [3.0, 1.5]
    try:
        guest.wait_for(b'mic-fake: serving microphone and microphone/state', 90)
        guest.wait_for(b'launcher: started oscar-recorder', 90)
        time.sleep(2)
        for take, length in enumerate(seconds, 1):
            # Record is the window's default button: Enter presses it, and Stop after it.
            monitor_command(socket_path, 'sendkey ret')
            guest.wait_for(b'mic-fake: capturing', 20)
            if take == 1:
                guest.wait_for(b'mic-fake: carried over, 1 capturing', 30)
                guest.wait_for(b'restart: 0', 10)
            time.sleep(length)
            monitor_command(socket_path, 'sendkey ret')
            guest.wait_for(b'mic-fake: stopped after', 20)
            print(f'ok take {take}: the microphone was in use from Record to Stop', flush=True)
            time.sleep(2)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
    tools = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    debugfs = tools / 'debugfs'
    # The guest was stopped without unmounting: each take was synced, so replaying the journal must show it.
    replay = subprocess.run([str(tools / 'e2fsck'), '-fy', str(image)], capture_output=True, text=True)
    if replay.returncode not in (0, 1):
        raise RuntimeError(f'the disk does not check clean after its journal:\n{replay.stdout[-2000:]}')
    listing = subprocess.run([str(debugfs), '-R', 'ls -l /home', str(image)], capture_output=True, text=True).stdout
    if '.saving' in listing:
        raise RuntimeError(f'a temporary file was left behind:\n{listing}')
    for take, length in enumerate(seconds, 1):
        path = work / f'take-{take}.wav'
        subprocess.run([str(debugfs), '-R', f'dump "/home/Recording {take}.wav" {path}', str(image)], capture_output=True)
        data = path.read_bytes() if path.exists() else b''
        path.unlink(missing_ok=True)
        if len(data) < 44 or data[:4] != b'RIFF' or data[8:16] != b'WAVEfmt ':
            raise RuntimeError(f'Recording {take}.wav is not a WAV file ({len(data)} bytes)')
        kind, channels, rate, _, _, bits = struct.unpack_from('<HHIIHH', data, 20)
        size = struct.unpack_from('<I', data, 40)[0]
        if (kind, channels, rate, bits) != (1, 1, 48000, 16) or size != len(data) - 44:
            raise RuntimeError(f'Recording {take}.wav: format {kind}/{channels}/{rate}/{bits}, {size} of {len(data) - 44} bytes')
        samples = struct.unpack(f'<{size // 2}h', data[44:])
        played = len(samples) / 48000
        # The longest silence: the restart in take 1, nothing to speak of in take 2.
        gap = run = 0
        for sample in samples:
            run = run + 1 if sample == 0 else 0
            gap = max(gap, run)
        if take == 1 and not 96 <= gap <= 96000 or take == 2 and gap > 48:
            raise RuntimeError(f'Recording {take}.wav: its longest silence is {gap} samples')
        if not length - .7 <= played <= length + (4.5 if take == 1 else 1.5):
            raise RuntimeError(f'Recording {take}.wav holds {played:.2f} s for a {length} s recording')
        # The fake's wave: peak 3277, 1 kHz, so 2000 zero crossings a second.
        crossings = sum(1 for a, b in zip(samples, samples[1:]) if (a < 0) != (b < 0))
        if not 3200 <= max(samples) <= 3277 or abs(crossings / (played - gap / 48000) - 2000) > 40:
            raise RuntimeError(f'Recording {take}.wav: peak {max(samples)}, {crossings / played:.0f} crossings a second')
        print(f'ok Recording {take}.wav: {played:.2f} s of the 1 kHz tone, mono 16-bit 48 kHz'
              + (f', carried through the restart with {gap / 48:.0f} ms of silence' if take == 1 else ''), flush=True)


def audio_restart(work, accel):
    """A playback stream across restarts of its provider and of the launcher (ARCHITECTURE.md §2.5: a gap, not an
    error). audio-check, an app with the `audio` reach, plays a tone through audiod's playback client for 30 s; the
    launcher has the broker make it an `audio-view`, a view of the `audio` service alone. audio-fake, the provider, is
    an init service that registers `audio` (audiod::factory), restarted twice under it with `initctl restart`: run 1's
    streams close with it (PeerClosed), and run 2 hands its streams to run 3, which refuses them (NotFound). Between
    the two the launcher is restarted, so the second time the client connects through a view that has outlived the
    launcher run that gave it. Each time the client must open a new stream through its view, log the gap, and go on:
    frames must reach runs 2 and 3, and no write may fail."""
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    home.mkdir(parents=True)
    # Each restart once the client has shown it is streaming, then has come back from the last one.
    (home / 'restart.sh').write_text(
        "grep -m 1 -q 'audio-check: streaming' /dev/kmsg\nsleep 2\n"
        '/usr/bin/initctl restart audio-fake\necho audio-test: restart 1: $?\n'
        "grep -m 1 -q 'audio stream: a new stream after a gap' /dev/kmsg\nsleep 2\n"
        '/usr/bin/initctl restart oscar-launcher\necho audio-test: launcher restarted: $?\nsleep 3\n'
        '/usr/bin/initctl restart audio-fake\necho audio-test: restart 2: $?\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    apps = work / 'apps.conf'
    apps.write_text('audio-check audio-check native 320x132 audio Audio check\n')
    conf = ('channel seat\nchannel launch\nchannel services\nchannel audioadmin\nchannel disk\nmount root /disk\n'
            'broker @audioadmin=admin/audio @services=view/desktop %rules/desktop=audio:audio\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + DISK_READY + served('native fsd @disk=block @root=service %writable=1')
            # Each later run comes up 1.5 s after the last ends: longer than one open waits (1 s), so the client
            # drops frames, tries again, and must not block or fail meanwhile.
            + 'service audio-fake @audioadmin=services %start-ms=1500\n'
            'start /bin/busybox sh /disk/restart.sh\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            f'service oscar-launcher @launch=windowd @services=services @module/apps.conf=apps '
            f'@module/audio-check=module/audio-check {fonts} %start=audio-check\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('audio-fake', NATIVE / 'audio-fake'), ('audio-check', NATIVE / 'audio-check'), ('apps.conf', apps),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    try:
        guest.wait_for(b'audio-fake: run 1 serving', 90)
        guest.wait_for(b'launcher: started audio-check', 90)
        guest.wait_for(b'audio-check: streaming', 30)
        for line in [b'audio-test: restart 1: 0', b'audio stream: lost (PeerClosed)', b'audio-fake: run 2 serving',
                     b'audio-test: launcher restarted: 0', b'audio-test: restart 2: 0', b'audio-fake: run 3: 1 streams handed over',
                     b'audio stream: lost (NotFound)', b'audio-check: done']:
            guest.wait_for(line, 60)
        time.sleep(1)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
    output = guest.output.decode(errors='replace')
    if 'audio-check: audio-view true' not in output:
        raise RuntimeError(f'the launcher did not give a view; see {work}/serial.log')
    # The second gap came after the launcher's restart, through the view its first run gave.
    if not output.index('audio-test: launcher restarted: 0') < output.rindex('audio stream: a new stream after a gap'):
        raise RuntimeError(f'no new stream after the launcher restarted; see {work}/serial.log')
    if output.count('launcher: started audio-check') != 1 or 'the view has gone' in output:
        raise RuntimeError(f'the app was started again, or lost its view; see {work}/serial.log')
    gaps = re.findall(r'audio stream: a new stream after a gap of (\d+) ms, (\d+) frames dropped', output)
    done = re.search(r'audio-check: done: (\d+) frames queued, (\d+) dropped, (\d+) full, (\d+) gaps, (\d+) failed', output)
    if not done or len(gaps) != 2:
        raise RuntimeError(f'gaps {gaps}, summary {done and done[0]!r}; see {work}/serial.log')
    queued, dropped, full, recovered, failed = map(int, done.groups())
    if failed or recovered != 2 or 'audio stream: ended after' in output or 'write failed' in output:
        raise RuntimeError(f'{done[0]}; see {work}/serial.log')
    # What each run of the provider took in: every run must have had a good share of the 30 s.
    received = {}
    for run, frames in re.findall(r'audio-fake: run (\d+): (\d+) frames in', output):
        received[int(run)] = max(received.get(int(run), 0), int(frames))
    for run, frames in re.findall(r'audio-fake: run (\d+) stopping: (\d+) frames', output):
        received[int(run)] = max(received.get(int(run), 0), int(frames))
    if any(received.get(run, 0) < 48000 for run in (1, 2, 3)):
        raise RuntimeError(f'frames each run received: {received}; see {work}/serial.log')
    # The first gap is run 2's 1.5 s start and a little, heard as silence: the client wrote on, its frames dropped.
    # In the second the old stream stays open until run 3 serves and refuses it; its writes time out meanwhile.
    if not 1400 <= int(gaps[0][0]) <= 3000 or int(gaps[0][1]) < 48000 or int(gaps[1][0]) > 3000:
        raise RuntimeError(f'gaps {gaps}, {dropped} frames dropped; see {work}/serial.log')
    # Writing went on through the gaps: 30 s of 10 ms writes, each queued or dropped, but for the timed-out ones.
    if queued + dropped < 27 * 48000:
        raise RuntimeError(f'{done[0]}: the client fell behind; see {work}/serial.log')
    print(f'ok audio-restart: the stream came through two provider restarts and a launcher restart with gaps of {", ".join(ms for ms, _ in gaps)} ms '
          f'({dropped} frames dropped); runs received {received}; no write failed', flush=True)


def shell_mic(work, accel):
    """A program started from a shell asks for the microphone (unix/probe/mic-level.c opens /dev/microphone): the
    launcher asks the user, and the program gets the microphone only by a yes. Four runs against the fake
    microphone: Escape refuses; Allow Once gives levels; Always Allow gives levels and is remembered by settingsd;
    the fourth run is not asked. Then the `settings` command (unix/probe/settings.c, /dev/settings): asked once and
    allowed always, it lists the keys, then sets one without asking, and a value out of range is refused. Last,
    Settings is opened and settingsd restarted under it: Settings connects again."""
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    tool = home / 'mic-level'
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/mic-level.c'), '-o', str(tool), '-lm'],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    tool.chmod(0o755)
    # In a folder of its own: /settings at the disk's root is settingsd's store.
    (home / 'bin').mkdir()
    command = home / 'bin/settings'
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/settings.c'), '-o', str(command)],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    command.chmod(0o755)
    settings_runs = ['/disk/bin/settings', '/disk/bin/settings clock 12', '/disk/bin/settings key-repeat-delay 5']
    (home / 'run.sh').write_text(''.join(
        f'echo shellmic: asking {n}\n/disk/mic-level 1 > /disk/out{n} 2>&1\necho shellmic: {n} exit=$?\nsync\n'
        for n in range(1, 5)) + ''.join(
        f'echo shellmic: asking {n}\n{line} > /disk/out{n} 2>&1\necho shellmic: {n} exit=$?\nsync\n'
        for n, line in enumerate(settings_runs, 5))
        # Settings open while settingsd restarts: it connects again through the launcher's view of settingsd.
        + 'echo shellmic: opening settings\n{ : < /dev/open/settings; } && echo shellmic: settings open\nsleep 5\n'
        '/usr/bin/initctl restart oscar-settingsd\necho shellmic: settingsd restarted\nsleep 10\n'
        + 'echo shellmic: all written\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    channel, resourced, admin, rule, resource_modules = resource_service(work)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel micadmin\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            'channel settings\nchannel settingsadmin\nchannel settingsview\n' + channel + 'mount root /disk\n'
            'broker @micadmin=admin/microphone @fsadmin=admin/files ' + admin + '@services=view/desktop '
            '%rules/desktop=microphone:microphone,microphone/state:microphone,files:files,desktop/settings:settings' + rule + ' '
            '@settingsadmin=admin/settings @settingsview=view/settingsd %rules/settingsd=settings:files,files:files\n'
            + resourced
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home %settings-root=/settings\n'
            'require fsready 60000 7265616479\n'
            'native mic-fake @micadmin=services\n'
            'service oscar-settingsd @settings=window @settingsadmin=admin @settingsview=services\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher @settings=settings %app=none {session}\n'
            # The launcher takes the shell's requests: unixd holds the other end of `unix-grants`.
            f'native oscar-launcher @launch=windowd @services=services @unix-grants=shell-grants @module/oscar-settings=module/oscar-settings {fonts}\n'
            'start /bin/busybox sh /disk/run.sh\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('mic-fake', NATIVE / 'mic-fake'), *resource_modules,
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-settingsd',
                                                     'oscar-settings']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    # What the user does at each prompt, and what the launcher then logs.
    # Allow Once is first and the default (Enter), Always Allow second, Don't Allow third; Escape refuses.
    answers = [(['esc'], b'asked for microphone: Deny'), (['ret'], b'asked for microphone: Once'),
               (['tab', 'tab', 'spc'], b'asked for microphone: Always'), ([], b'has microphone by the standing grant'),
               (['tab', 'tab', 'spc'], b'asked for settings: Always'), ([], b'has settings by the standing grant'),
               ([], b'has settings by the standing grant')]
    try:
        guest.wait_for(b'mic-fake: serving microphone and microphone/state', 90)
        for run, (keys, logged) in enumerate(answers, 1):
            guest.wait_for(f'shellmic: asking {run}'.encode(), 60)
            if keys:
                # The prompt's window, opened and drawn.
                time.sleep(4)
                for key in keys:
                    monitor_command(socket_path, f'sendkey {key}')
                    time.sleep(.3)
            guest.wait_for(logged, 30)
            guest.wait_for(f'shellmic: {run} exit={1 if run in (1, 7) else 0}'.encode(), 30)
            print(f'ok run {run}: {logged.decode()}', flush=True)
        for line in [b'shellmic: settings open', b'settings: window open', b'service oscar-settingsd: restarting for initctl',
                     b'settings: settingsd connection lost', b'settingsd: serving, run 2', b'settings: settingsd connection back']:
            guest.wait_for(line, 60)
        if guest.output.rfind(b'settings: settingsd connection back') < guest.output.rfind(b'settingsd: serving, run 2'):
            raise RuntimeError('Settings reconnected before settingsd was back')
        print('ok Settings open while settingsd restarts connects to it again', flush=True)
        guest.wait_for(b'shellmic: all written', 30)
        time.sleep(1)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
    tools = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    replay = subprocess.run([str(tools / 'e2fsck'), '-fy', str(image)], capture_output=True, text=True)
    if replay.returncode not in (0, 1):
        raise RuntimeError(f'the disk does not check clean after its journal:\n{replay.stdout[-2000:]}')
    def cat(path):
        return subprocess.run([str(tools / 'debugfs'), '-R', f'cat {path}', str(image)], capture_output=True, text=True).stdout
    if 'not allowed to use the microphone' not in cat('/out1'):
        raise RuntimeError(f'the refused run said: {cat("/out1")!r}')
    for run in (2, 3, 4):
        text = cat(f'/out{run}')
        # The fake's triangle wave peaks at a tenth of full scale: -20.0 dBFS, and -24.8 dBFS RMS.
        if '48000 frames at 48000 Hz, 3 microphones' not in text or text.count('rms -24.8 dBFS, peak -20.0 dBFS') != 3:
            raise RuntimeError(f'run {run} measured: {text!r}')
    if cat('/settings/permissions') != 'shell microphone allow\nshell settings allow\n':
        raise RuntimeError(f'settingsd\'s permissions hold: {cat("/settings/permissions")!r}')
    print('ok levels of the fake tone in runs 2 to 4; the standing grants are in settingsd\'s store', flush=True)
    listed, changed, refused = cat('/out5'), cat('/out6'), cat('/out7')
    if not re.search(r'^clock +24$', listed, re.M) or not re.search(r'^timezone +America/Los_Angeles$', listed, re.M):
        raise RuntimeError(f'settings listed: {listed!r}')
    if changed != '12\n' or 'clock 12\n' not in cat('/settings/settings'):
        raise RuntimeError(f'settings clock 12 said {changed!r}; the store holds {cat("/settings/settings")!r}')
    if 'not a value key-repeat-delay can have' not in refused or 'key-repeat-delay' in cat('/settings/settings'):
        raise RuntimeError(f'settings key-repeat-delay 5 said {refused!r}')
    print('ok the settings command: asked once, it lists the keys, sets one and refuses a value out of range', flush=True)


def shell_wifi(work, accel):
    """The `wifi` command (unix/probe/wifi.c, /dev/wifi), as desktop/tools/wifi-test-network.py drives it: the launcher
    asks once and is allowed always; a WPA2 network is saved with its passphrase on standard input, joined and waited
    for, and listed; the Wi-Fi owner (wifi-fake here, with the shared owner store) keeps it in fsd's private `wifi`
    store, which the shell can't read. The passphrase appears in no output and in no log."""
    socket_path = Path(tempfile.gettempdir()) / f'virtio-monitor-{os.getpid()}.sock'
    socket_path.unlink(missing_ok=True)
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    (home / 'bin').mkdir()
    command = home / 'bin/wifi'
    subprocess.run([str(ROOT / 'unix/cc'), '-O2', '-static', str(ROOT / 'unix/probe/wifi.c'), '-o', str(command)],
                   env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    command.chmod(0o755)
    secret = 'correct horse 42'
    # The first, which is asked, runs as an SSH login's would: with SSH_CLIENT, which the question shows.
    runs = ['SSH_CLIENT="192.0.2.7 51234 22" /disk/bin/wifi saved', f'echo "{secret}" | /disk/bin/wifi save Home', '/disk/bin/wifi join Home',
            '/disk/bin/wifi wait 10', '/disk/bin/wifi saved', 'cat /disk/wifi/networks', 'echo short1 | /disk/bin/wifi save Cafe2']
    (home / 'run.sh').write_text(''.join(
        f'echo shellwifi: asking {n}\n{line} > /disk/out{n} 2>&1\necho shellwifi: {n} exit=$?\nsync\n'
        for n, line in enumerate(runs, 1)) + 'echo shellwifi: all written\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel wifiadmin\nchannel wifistore\nchannel disk\nchannel fsadmin\n'
            'channel fsready\nchannel settings\nchannel settingsadmin\nchannel settingsview\nmount root /disk\n'
            'broker @wifiadmin=admin/wifi @wifistore=view/wifi %rules/wifi=wifi:files @fsadmin=admin/files @services=view/desktop '
            '%rules/desktop=wifi/control:wifi,files:files,desktop/settings:settings '
            '@settingsadmin=admin/settings @settingsview=view/settingsd %rules/settingsd=settings:files,files:files\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home '
            '%settings-root=/settings %wifi-root=/wifi\n'
            'require fsready 60000 7265616479\n'
            'native wifi-fake @wifiadmin=services @wifistore=store\n'
            'service oscar-settingsd @settings=window @settingsadmin=admin @settingsview=services\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher @settings=settings %app=none {session}\n'
            f'native oscar-launcher @launch=windowd @services=services @unix-grants=shell-grants {fonts}\n'
            'start /bin/busybox sh /disk/run.sh\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('wifi-fake', NATIVE / 'wifi-fake'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-settingsd']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image, monitor=f'unix:{socket_path},server,nowait',
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    # Only the first run is asked: Always Allow (the second button).
    exits = {1: 0, 2: 0, 3: 0, 4: 0, 5: 0, 6: 1, 7: 2}
    try:
        guest.wait_for(b'wifi-fake: serving wifi/control', 90)
        for run in range(1, len(runs) + 1):
            guest.wait_for(f'shellwifi: asking {run}'.encode(), 60)
            if run == 1:
                # The prompt's window, opened and drawn.
                time.sleep(4)
                for key in ['tab', 'tab', 'spc']:
                    monitor_command(socket_path, f'sendkey {key}')
                    time.sleep(.3)
                guest.wait_for(b'asked for wifi: Always', 30)
                # unixd said where it came from: SSH, from the address in SSH_CLIENT.
                if b'(pid ' not in guest.output or b', ssh 192.0.2.7 wifi,' not in guest.output:
                    raise RuntimeError(f'the request did not say where it came from; see {guest.log}')
            if run == 3:
                guest.wait_for(b'wifi-fake: saved networks written', 30)
            guest.wait_for(f'shellwifi: {run} exit={exits[run]}'.encode(), 30)
            print(f'ok run {run}: {runs[run - 1].replace(secret, "PASSPHRASE")}', flush=True)
        guest.wait_for(b'shellwifi: all written', 30)
        time.sleep(1)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
        socket_path.unlink(missing_ok=True)
    tools = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    replay = subprocess.run([str(tools / 'e2fsck'), '-fy', str(image)], capture_output=True, text=True)
    if replay.returncode not in (0, 1):
        raise RuntimeError(f'the disk does not check clean after its journal:\n{replay.stdout[-2000:]}')
    def cat(path):
        return subprocess.run([str(tools / 'debugfs'), '-R', f'cat {path}', str(image)], capture_output=True, text=True).stdout
    outputs = {n: cat(f'/out{n}') for n in range(1, len(runs) + 1)}
    if any(secret in text for text in outputs.values()) or secret.encode() in guest.output:
        raise RuntimeError('the passphrase appears in an output or the log')
    if outputs[2] != 'saved Home\n' or 'connected to Home' not in outputs[3] or 'connected to Home' not in outputs[4]:
        raise RuntimeError(f'save, join and wait said {outputs[2]!r}, {outputs[3]!r}, {outputs[4]!r}')
    if not re.search(r'^Home +WPA2$', outputs[5], re.M) or not outputs[6].startswith('cat:'):
        raise RuntimeError(f'saved said {outputs[5]!r}; reading the store from the shell said {outputs[6]!r}')
    if '8 to 63 characters' not in outputs[7]:
        raise RuntimeError(f'a short passphrase said {outputs[7]!r}')
    stored = cat('/wifi/networks')
    if stored != f'dross-wifi-networks 1\nwpa2 {b"Home".hex()} {secret.encode().hex()}\n':
        raise RuntimeError(f'the private store holds {len(stored)} bytes, not the saved network')
    if cat('/settings/permissions') != 'shell wifi allow\n':
        raise RuntimeError(f'settingsd\'s permissions hold: {cat("/settings/permissions")!r}')
    print('ok the wifi command: asked once, saves a network into the private store, joins it and lists it; the '
          'passphrase is in no output or log', flush=True)


def shell_open(work, accel):
    """The shell's `open APP` (desktop/oscar/open.sh): unixd's /dev/open/APP asks the launcher on `unix-grants`, and the
    launcher starts the app in the session as a click would. `open notepad` starts Notepad and exits 0; an app not in
    the list exits 1, and so does an argument to an app that takes none (only the browser takes one, a URL)."""
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    # Notepad shipped to the disk, with the record ship.py writes: the launcher starts it rather than the image's, and
    # says which build it ran.
    version = re.search(r'pub const VERSION: u16 = (\d+);', (ROOT / 'desktop/core/src/protocol.rs').read_text())[1]
    shipped = home / 'oscar/bin' / version / 'oscar-notepad'
    shipped.parent.mkdir(parents=True)
    shutil.copy(*build([DESKTOP / 'oscar-notepad']), shipped)
    shipped.with_name('oscar-notepad.source').write_text('0123abcd 1700000000\n')
    for script in ['open', 'close']:
        shutil.copy(ROOT / f'desktop/oscar/{script}.sh', home / script)
        (home / script).chmod(0o755)
    (home / 'run.sh').write_text('echo shellopen: asking\n'
                                 'sh /disk/open notepad; echo shellopen: notepad exit=$?\n'
                                 'sh /disk/open nosuchapp; echo shellopen: nosuchapp exit=$?\n'
                                 'sh /disk/open notepad https://example.com/a?b; echo shellopen: notepad url exit=$?\n'
                                 'sleep 3; sh /disk/close notepad; echo shellopen: close notepad exit=$?\n'
                                 'sh /disk/close notepad; echo shellopen: close again exit=$?\n'
                                 # close -f reaches the launcher as a close carrying `force`; no other argument does.
                                 'sh /disk/open notepad; sleep 3; sh /disk/close -f notepad; echo shellopen: close -f exit=$?\n'
                                 '{ : < /dev/close/notepad/other; } 2>&1 | grep -q "nvalid argument" && echo shellopen: other refused\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    channel, resourced, admin, rule, resource_modules = resource_service(work)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            + channel + 'mount root /disk\n'
            'broker @fsadmin=admin/files ' + admin + '@services=view/desktop %rules/desktop=files:files,programs:files' + rule + '\n'
            + resourced
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home %programs-root=/oscar\n'
            'require fsready 60000 7265616479\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            f'native oscar-launcher @launch=windowd @services=services @unix-grants=shell-grants @module/oscar-notepad=module/oscar-notepad {fonts}\n'
            'start /bin/busybox sh /disk/run.sh\n'
            'sleep 3000000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), *resource_modules,
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-notepad']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image,
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    try:
        for line in [b'shellopen: asking', b'launcher: open notepad from a shell',
                     f'launcher: started oscar-notepad from disk (0123abcd, shipped at 1700000000, {shipped.stat().st_size} bytes)'.encode(),
                     b'shellopen: notepad exit=0', b'launcher: open nosuchapp from a shell', b'no such app',
                     b"open: nosuchapp is not in the launcher's list", b'shellopen: nosuchapp exit=1',
                     # An argument reaches the launcher whole (slashes and all), and an app that takes none refuses it.
                     b'launcher: notepad takes no such argument', b'open: notepad doesn\'t take "https://example.com/a?b"',
                     b'shellopen: notepad url exit=1',
                     b'launcher: close oscar-notepad from a shell', b'launcher: closed oscar-notepad',
                     b'shellopen: close notepad exit=0', b'close: notepad is not running', b'shellopen: close again exit=1',
                     # close -f ends the app at once: no close request to its windows, no wait.
                     b'launcher: close -f oscar-notepad from a shell', b'launcher: ended oscar-notepad',
                     b'shellopen: close -f exit=0', b'shellopen: other refused']:
            guest.wait_for(line, 90)
            print(f'ok {line.decode()}', flush=True)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')


def session_end(work, accel):
    """The session's end with the launcher as an init `service`, as the one desktop graph runs it, and nothing an app
    started left running on any path. Each started app is a job (the account it is charged to): oscar-jobcheck leaves a
    child behind as it exits (`jobleave`), or stays and won't close (`jobstay`), and only its job can end the child.
    The launcher ends the child when the app exits, ends the app with its child when `close` has to force it, and at
    the session's end stops Notepad and a running `jobstay` with its child, then exits 0, which init reports as a clean
    stop. Each child says it runs every half second: none may go on after the launcher says it ended it."""
    session = '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format'
    fonts = ' '.join(f'@module/{name}=file/{name}' for name in FONTS)
    home = work / 'disk-root'
    (home / 'home').mkdir(parents=True)
    for script in ['open', 'close']:
        shutil.copy(ROOT / f'desktop/oscar/{script}.sh', home / script)
        (home / script).chmod(0o755)
    (home / 'run.sh').write_text('sleep 2\n'
                                 'sh /disk/open jobleave; echo jobtest: leave exit=$?\n'
                                 'sleep 3; sh /disk/open jobstay; echo jobtest: stay exit=$?\n'
                                 'sleep 2; sh /disk/close jobstay; echo jobtest: close stay exit=$?\n'
                                 'sleep 2; sh /disk/open jobstay; echo jobtest: stay again exit=$?\n')
    apps = work / 'apps.conf'
    apps.write_text('notepad oscar-notepad native 720x800 - Notepad\n'
                    'jobleave oscar-jobcheck native 200x100 - Jobleave\n'
                    'jobstay oscar-jobstay native 200x100 - Jobstay\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True, stdout=subprocess.DEVNULL)
    conf = ('channel seat\nchannel launch\nchannel services\nchannel disk\nchannel fsadmin\nchannel fsready\n'
            'mount root /disk\n'
            'broker @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files\n'
            + VIRTIOD.format(extra='@disk=disk @seat=seat @display=display %display-phys=$display-phys '
                                   '%width=$display-width %height=$display-height %stride=$display-stride')
            + 'native fsd @disk=block @root=service @fsadmin=services @fsready=ready %writable=1 %files-root=/home\n'
            'require fsready 60000 7265616479\n'
            f'native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none {session}\n'
            'service oscar-launcher @launch=windowd @services=services @unix-grants=shell-grants @module/apps.conf=apps '
            '@module/oscar-notepad=module/oscar-notepad @module/oscar-jobcheck=module/oscar-jobcheck '
            '@module/oscar-jobstay=module/oscar-jobstay @module/oscar-jobcheck=grant/oscar-jobcheck/image '
            f'@module/oscar-jobcheck=grant/oscar-jobstay/image @module/apps.conf=grant/oscar-jobstay/stay {fonts} %start=notepad\n'
            'start /bin/busybox sh /disk/run.sh\n'
            'sleep 30000\nreboot\n')
    modules = [('serviced', NATIVE / 'serviced'), ('apps.conf', apps), ('oscar-jobstay', DESKTOP / 'oscar-jobcheck'),
               *[(name, DESKTOP / name) for name in ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-notepad', 'oscar-jobcheck']],
               *[(name, ROOT / 'desktop/fonts' / name) for name in FONTS]]
    guest = Guest(work, conf, accel=accel, modules=modules, disk=image,
                  arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device',
                             '-device', 'virtio-mouse-device', '-device', 'virtio-tablet-device'])
    try:
        for line in [b'launcher: started oscar-notepad',
                     b'jobcheck: leaving the child running', b'jobtest: leave exit=0',
                     b'launcher: oscar-jobcheck ended, leaving 1 of its processes running; ending them',
                     b'jobcheck: staying, and not closing when asked', b'jobtest: stay exit=0',
                     b'launcher: oscar-jobstay did not close in time; ending it and all it started',
                     b'launcher: closed oscar-jobstay', b'jobtest: close stay exit=0', b'jobtest: stay again exit=0',
                     b'launcher: oscar-jobstay ended, leaving 1 of its processes running; ending them',
                     b'graphics shutdown: the oscar-launcher service stopped its programs and exited',
                     b'service oscar-launcher: exited with 0']:
            guest.wait_for(line, 90)
            print(f'ok {line.decode()}', flush=True)
        time.sleep(2)
        text = bytes(guest.output)
        if b'did not exit normally after stop' in text or b'still has processes running' in text:
            raise RuntimeError(f'session-end: the launcher\'s stop was not clean; see {work / "serial.log"}')
        # The orphan check: each child ran, and stopped once the launcher ended it (one line may already be on its way).
        children = [int(pid) for pid in re.findall(rb'jobcheck: started child (\d+)', text)]
        ends = [m.end() for m in re.finditer(rb'(ended, leaving 1 of its processes running; ending them|ending it and all it started)', text)]
        if len(children) != 3 or len(ends) != 3:
            raise RuntimeError(f'session-end: {len(children)} children started, {len(ends)} ended; see {work / "serial.log"}')
        for pid, end in zip(children, ends):
            running = re.findall(rb'jobcheck: child %d running' % pid, text)
            after = re.findall(rb'jobcheck: child %d running' % pid, text[end:])
            if not running or len(after) > 1:
                raise RuntimeError(f'session-end: child {pid} ran {len(running)} times, {len(after)} after it was ended')
            print(f'ok child {pid}: ran, and stopped when its job was ended', flush=True)
        print('ok session-end: no app left anything running, and the service launcher exited 0', flush=True)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')

def jobs(work, accel):
    """Jobs from accounts (abi PROCESS_ACCOUNT, ACCOUNT_TERMINATE, ACCOUNT_PROCESSES): user/job-test, given its own image,
    checks the refusals (a shared account's job, a third party's, a parent's; an account handle with no kill
    authority), a grandchild ended with its job, a job that keeps spawning ended by one terminate, and a process that
    never started counted, ended and seen to exit."""
    conf = 'native-check job-test 0 @module/job-test=image\nreboot\n'
    guest = Guest(work, conf, accel=accel, modules=[('job-test', NATIVE / 'job-test')])
    try:
        guest.wait_for(b'job-test: PASS', 120)
        text = bytes(guest.output)
        for line in re.findall(rb'job-test: (?:ok|FAIL) [^\r\n]*', text):
            print(line.decode(), flush=True)
        if b'job-test: FAIL' in text:
            raise RuntimeError(f'jobs: a check failed; see {work / "serial.log"}')
        print('ok jobs: refusals, grandchildren, spawning jobs and unstarted processes', flush=True)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')

def unclean(work, accel):
    """An unclean stop must never strand the data disk. A session that appends and syncs as logd does, with a file held
    open after it was deleted (an orphan), is killed mid-write. The next boot mounts the disk read-only, leaving it
    byte-identical; the one after mounts it writable, which replays and cleans up; then the host's e2fsck finds it
    clean."""
    root = tree(work)
    marker = hashlib.sha256((root / 'test/marker').read_bytes()).hexdigest()
    (root / 'test/churn.sh').write_text('''exec 3>/disk/test/held
rm /disk/test/held
echo churn: writing
while :; do
  date >> /disk/test/log; echo held >&3; sync
  sleep 0.2
done
''')
    (root / 'test/read.sh').write_text(f'''set -e
test "$(sha256sum /disk/test/marker | cut -d' ' -f1)" = "{marker}"
test -s /disk/test/log
test ! -e /disk/test/held
echo unclean: read
''')
    (root / 'test/write.sh').write_text('''set -e
echo after >> /disk/test/log
mkdir -p /disk/test/after
sync
echo unclean: written
''')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(root)], check=True,
                   stdout=subprocess.DEVNULL)
    start = 'channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
    guest = Guest(work, start + served('native fsd @disk=block @root=service %writable=1') + 'start /bin/busybox sh /disk/test/churn.sh\n',
                  disk=image, accel=accel)
    try:
        guest.wait_for(b'churn: writing', 120)
        time.sleep(3)
    finally:
        guest.close()
    shutil.copy(guest.log, work / 'killed.log')
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    header = subprocess.run([str(sbin / 'dumpe2fs'), '-h', str(image)], capture_output=True, text=True).stdout
    unclean_state = [line for line in header.splitlines() if line.startswith(('Filesystem state', 'Filesystem features'))]
    print('killed mid-write: ' + '; '.join(unclean_state), flush=True)
    before = hashlib.sha256(image.read_bytes()).hexdigest()
    for phase, options, script in [('read-only', '', 'read'), ('writable', ' %writable=1', 'write')]:
        guest = Guest(work, start + served('native fsd @disk=block @root=service' + options)
                      + f'check /bin/busybox 0 sh /disk/test/{script}.sh\nreboot\n', disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        if phase == 'read-only' and hashlib.sha256(image.read_bytes()).hexdigest() != before:
            raise RuntimeError('the read-only boot changed the disk')
        if phase == 'writable':
            clean(image, 'unclean: writable boot after the kill')
        print(f'ok unclean: {phase} boot after the kill', flush=True)
    result = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError('e2fsck after recovery: ' + result.stdout + result.stderr)
    print('ok unclean: e2fsck clean after the writable boot', flush=True)

def provider_restart(work, accel):
    """fsd across a restart of its block provider, mid-write (DRIVER-RESTART.md, "Clients reconnect"). block-relay sits
    between virtiod and fsd as an init service and is restarted while a writer appends and syncs, with every write held
    20 ms so the restart lands among them. `handover`: the next run keeps the window and serves at once under a new
    generation. `fresh`: it makes a new window and refuses everything but INFO until fsd asks again, which fsd must do,
    remounting; writing from the old window would put the new run's memory on the disk. Either way a file copied after
    the restart reads back exactly at the next boot, and the host's e2fsck finds the disk clean. `fresh-read`: as
    `fresh`, read-only and idle, with only a file's data to read after the restart (its metadata cached before): the
    ESTALE on a data read alone must make fsd ask again (hallow, usb-crash-274). `broker`: as `fresh`, but fsd reaches
    block-relay through the broker, as on the phone: its channel dies with the old run, and it must connect again
    through its view. `virtiod`: no relay; virtiod itself is the service (`%service=virtio-block`, disks only), and
    `initctl restart virtio-block` lands under the writer: the stopping run resets the device and reclaims its window,
    and the next serves a new window under a new generation, so fsd must ask again and remount, as for `fresh`."""
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    for mode in ('handover', 'fresh', 'fresh-read', 'broker', 'virtiod'):
        run = work / mode
        root = run / 'disk-root'
        (root / 'test').mkdir(parents=True)
        payload = os.urandom(3 << 20)
        (root / 'test/payload').write_bytes(payload)
        digest = hashlib.sha256(payload).hexdigest()
        (root / 'test/writer.sh').write_text('''echo relay-test: writing
while :; do
  date >> /disk/test/log 2>/dev/null; sync 2>/dev/null
  sleep 0.05
done
''')
        restarted = 'virtio-block' if mode == 'virtiod' else 'block-relay'
        (root / 'test/restart.sh').write_text(f'''sleep 4
/usr/bin/initctl restart {restarted} && echo relay-test: restarted
i=0
until touch /disk/test/probe 2>/dev/null; do
  i=$((i + 1)); [ $i -gt 300 ] && {{ echo relay-test: the disk never came back; exit 1; }}
  sleep 0.1
done
cp /disk/test/payload /disk/test/copy && sync
test "$(sha256sum /disk/test/copy | cut -d' ' -f1)" = "{digest}" && echo relay-test: copied after the restart
''')
        (root / 'test/read.sh').write_text(f'''test "$(sha256sum /disk/test/copy | cut -d' ' -f1)" = "{digest}" && echo relay-test: read back
''')
        (root / 'test/copy').write_bytes(payload)
        (root / 'test/restart-read.sh').write_text(f'''ls -l /disk/test/copy
sleep 2
/usr/bin/initctl restart block-relay && echo relay-test: restarted
i=0
until test "$(sha256sum /disk/test/copy 2>/dev/null | cut -d' ' -f1)" = "{digest}"; do
  i=$((i + 1)); [ $i -gt 300 ] && {{ echo relay-test: the disk never came back; exit 1; }}
  sleep 0.1
done
echo relay-test: copied after the restart
''')
        image = run / 'disk.img'
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(root)], check=True,
                       stdout=subprocess.DEVNULL)
        start = 'channel disk\nchannel relayed\nchannel fsready\nmount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
        relay = f'service block-relay @disk=upstream @relayed=client %mode={mode.removesuffix("-read")} %delay-ms=20\n'
        modules = [('block-relay', NATIVE / 'block-relay')]
        first = start
        if mode == 'broker':
            first = ('channel disk\nchannel relayadmin\nchannel relayview\nchannel fsready\nmount root /disk\n'
                     + VIRTIOD.format(extra='@disk=disk')
                     + 'broker @relayadmin=admin/storage @relayview=view/storage %rules/storage=block/relay:block\n')
            relay = 'service block-relay @disk=upstream @relayadmin=services %register=block/relay %mode=fresh %delay-ms=20\n'
            modules.append(('serviced', NATIVE / 'serviced'))
            lines = ('native fsd @relayview=disk-view %block-service=block/relay @root=service @fsready=ready %writable=1\n'
                     'wait fsready 60000\nstart /bin/busybox sh /disk/test/writer.sh\ncheck /bin/busybox 0 sh /disk/test/restart.sh\nreboot\n')
        elif mode == 'virtiod':
            served = VIRTIOD.replace('native virtiod', 'service virtiod', 1).format(extra='@disk=disk %service=virtio-block')
            first, relay, modules = start.replace(VIRTIOD.format(extra='@disk=disk'), served), '', []
            lines = ('native fsd @disk=block @root=service @fsready=ready %writable=1\nwait fsready 60000\n'
                     'start /bin/busybox sh /disk/test/writer.sh\ncheck /bin/busybox 0 sh /disk/test/restart.sh\nreboot\n')
        elif mode == 'fresh-read':
            lines = 'native fsd @relayed=block @root=service @fsready=ready\nwait fsready 60000\ncheck /bin/busybox 0 sh /disk/test/restart-read.sh\nreboot\n'
        else:
            lines = ('native fsd @relayed=block @root=service @fsready=ready %writable=1\nwait fsready 60000\n'
                     'start /bin/busybox sh /disk/test/writer.sh\ncheck /bin/busybox 0 sh /disk/test/restart.sh\nreboot\n')
        guest = Guest(run, first + relay + lines, disk=image, accel=accel, modules=modules)
        try:
            guest.finish(180)
        finally:
            guest.close()
        shutil.copy(guest.log, run / 'restart.log')
        # The session's own `reboot`, after the provider restarted under the mount: the disk must still finish.
        clean(image, f'provider-restart {mode}')
        output = guest.output
        second = b'virtiod: disk' if mode == 'virtiod' else b'block-relay: run 2'
        needed = [b'relay-test: restarted', second, b'relay-test: copied after the restart']
        if mode == 'virtiod':
            needed += [b'virtiod: run 1 stopping, as init asked', b'virtiod: disk stopped, run 1: device reset, memory reclaimed',
                       b'run 2, generation 0x200000001']
            if b'window asked for again, mounted again' not in output and b'what its last run lost is sent again' not in output:
                raise RuntimeError(f'{mode}: fsd neither recovered nor mounted again; see {run}/restart.log')
        if mode == 'broker':
            needed.append(b"the disk's provider restarted: connected again")
        for line in needed:
            if line not in output:
                raise RuntimeError(f'{mode}: no {line.decode()!r}; see {run}/restart.log')
        if mode.startswith('fresh') or mode == 'broker':
            # fsd sends again what the dead run lost when the disk is the same (no new mount), and mounts again otherwise.
            if b'window asked for again, mounted again' not in output and b'what its last run lost is sent again' not in output:
                raise RuntimeError(f'fresh: fsd did not map the new window; see {run}/restart.log')
            if b'a new window' not in output.split(b'block-relay: run 2', 1)[1][:200]:
                raise RuntimeError(f'fresh: run 2 did not make a new window; see {run}/restart.log')
        elif mode == 'handover':
            if b"the last run's window" not in output.split(b'block-relay: run 2', 1)[1][:200]:
                raise RuntimeError(f'handover: run 2 did not take the window over; see {run}/restart.log')
        print(f'ok provider-restart {mode}: written across the restart', flush=True)
        plain = 'channel disk\nchannel fsready\nmount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
        guest = Guest(run, plain + 'native fsd @disk=block @root=service @fsready=ready\nwait fsready 60000\ncheck /bin/busybox 0 sh /disk/test/read.sh\nreboot\n',
                      disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, run / 'read.log')
        if b'relay-test: read back' not in guest.output:
            raise RuntimeError(f'{mode}: the copy did not read back; see {run}/read.log')
        result = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(image)], capture_output=True, text=True)
        if result.returncode != 0:
            raise RuntimeError(f'{mode}: e2fsck: ' + result.stdout + result.stderr)
        print(f'ok provider-restart {mode}: read back, e2fsck clean', flush=True)
    for mode in ('ramdiskd', 'ramdiskd-remount', 'ramdiskd-crash'):
        ramdisk_restart(work / mode, mode, accel)


def ramdisk_restart(run, mode, accel):
    """ramdiskd as the restarted provider, on the shared block server (dross_rt::protocol::block). It runs as an init
    service under a writable fsd that formats it, and `initctl restart ramdiskd` lands while a writer appends and syncs.
    The stopping run hands its disk and window to the next, which serves fsd at once under a new generation. A RAM
    disk ends with the boot, so the proof is within it: a file stored before the restart and one copied after it read
    back exactly. `ramdiskd-remount`: block-relay %mode=fresh sits between them, and is restarted after ramdiskd, so
    fsd gets ESTALE, drops everything it held and mounts again from what ramdiskd's memory holds (replaying the
    journal): both files and the log must still read back. `ramdiskd-crash`: `initctl kill ramdiskd` under the writer, so
    the next run has nothing handed over and an empty disk; fsd must not send the dead run's lost writes to it (as it
    would to the same disk), but find the disk changed and mount again, or refuse it. No host e2fsck: the disk never
    leaves the guest."""
    root = run / 'disk-root'
    (root / 'test').mkdir(parents=True)
    payload = os.urandom(3 << 20)
    (root / 'test/payload').write_bytes(payload)
    digest = hashlib.sha256(payload).hexdigest()
    (root / 'test/writer.sh').write_text('''mkdir -p /ram/test
echo ram-test: writing
while :; do
  date >> /ram/test/log 2>/dev/null; sync 2>/dev/null
  sleep 0.05
done
''')
    check = f'''for f in before copy; do
  test "$(sha256sum /ram/test/$f | cut -d' ' -f1)" = "{digest}" || {{ echo ram-test: $f differs; exit 1; }}
done
test -s /ram/test/log || {{ echo ram-test: no log; exit 1; }}
'''
    remount = '''/usr/bin/initctl restart block-relay && echo ram-test: relay restarted
i=0
until touch /ram/test/probe2 2>/dev/null; do
  i=$((i + 1)); [ $i -gt 300 ] && { echo ram-test: the disk never came back after the relay; exit 1; }
  sleep 0.1
done
''' + check + 'echo ram-test: read back after the remount\n' if mode == 'ramdiskd-remount' else ''
    crash = '''mkdir -p /ram/test
cp /disk/test/payload /ram/test/before && sync
sleep 3
/usr/bin/initctl kill ramdiskd && echo ram-test: killed
sleep 8
touch /ram/test/probe 2>/dev/null && echo ram-test: the empty disk took a write || echo ram-test: the empty disk refused
'''
    (root / 'test/restart.sh').write_text(crash if mode == 'ramdiskd-crash' else f'''mkdir -p /ram/test
cp /disk/test/payload /ram/test/before && sync
sleep 3
/usr/bin/initctl restart ramdiskd && echo ram-test: restarted
i=0
until touch /ram/test/probe 2>/dev/null; do
  i=$((i + 1)); [ $i -gt 300 ] && {{ echo ram-test: the disk never came back; exit 1; }}
  sleep 0.1
done
cp /disk/test/payload /ram/test/copy && sync
{check}echo ram-test: read back after the restart
{remount}''')
    image = run / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(root)], check=True,
                   stdout=subprocess.DEVNULL)
    modules = [('ramdiskd', NATIVE / 'ramdiskd')]
    conf = ('channel disk\nchannel ramblock\nchannel fsready\nchannel ramready\nmount root /disk\nmount ram /ram\n'
            + VIRTIOD.format(extra='@disk=disk')
            + 'native fsd @disk=block @root=service @fsready=ready\nrequire fsready 60000 7265616479\n'
            + 'service ramdiskd @ramblock=disk %megabytes=64\n')
    ram_fsd = 'native fsd @{}=block @ram=service @ramready=ready %writable=1 %format=1 %uuid=0f5ca7d1-5c00-4d15-8000-72616d646b31\n'
    if mode == 'ramdiskd-remount':
        conf = conf.replace('channel ramblock\n', 'channel ramblock\nchannel relayed\n')
        conf += 'service block-relay @ramblock=upstream @relayed=client %mode=fresh\n' + ram_fsd.format('relayed')
        modules.append(('block-relay', NATIVE / 'block-relay'))
    else:
        conf += ram_fsd.format('ramblock')
    conf += ('require ramready 60000 7265616479\nstart /bin/busybox sh /disk/test/writer.sh\n'
             'check /bin/busybox 0 sh /disk/test/restart.sh\nreboot\n')
    guest = Guest(run, conf, disk=image, accel=accel, modules=modules)
    try:
        guest.finish(180)
    finally:
        guest.close()
    shutil.copy(guest.log, run / 'restart.log')
    output = bytes(guest.output)
    if mode == 'ramdiskd-crash':
        for line in [b'ram-test: writing', b'ram-test: killed', b'ramdiskd: run 2', b'a new disk and window']:
            if line not in output:
                raise RuntimeError(f'{mode}: no {line.decode()!r}; see {run}/restart.log')
        if b'what its last run lost is sent again' in output:
            raise RuntimeError(f'{mode}: fsd sent the dead run\'s writes to the new, empty disk; see {run}/restart.log')
        if b'mount failed' not in output and b'refuses a new window' not in output and b'the empty disk refused' not in output:
            raise RuntimeError(f'{mode}: fsd neither mounted again nor refused the new disk; see {run}/restart.log')
        print(f'ok provider-restart {mode}: the killed RAM disk came back empty, and fsd did not write the lost data to it',
              flush=True)
        return
    needed = [b'ram-test: writing', b'ram-test: restarted', b'ramdiskd: run 1 stopped; the disk goes to the next run',
              b"ramdiskd: run 2, generation 0x200000001, 64 MiB: the last run's disk and window",
              b'ram-test: read back after the restart']
    if mode == 'ramdiskd-remount':
        needed += [b'ram-test: relay restarted', b'ram-test: read back after the remount']
        # The same disk behind the relay: fsd sends again what was lost and reads from the device, or mounts again.
        if b'window asked for again, mounted again' not in output and b'what its last run lost is sent again' not in output:
            raise RuntimeError(f'{mode}: fsd neither recovered nor mounted again; see {run}/restart.log')
    for line in needed:
        if line not in output:
            raise RuntimeError(f'{mode}: no {line.decode()!r}; see {run}/restart.log')
    if b'window asked for again' in output and mode == 'ramdiskd':
        raise RuntimeError(f'{mode}: fsd mounted again, though ramdiskd handed its window over; see {run}/restart.log')
    print(f'ok provider-restart {mode}: stored before and after the restart, read back'
          + (' after a remount from the device' if mode == 'ramdiskd-remount' else ''), flush=True)


def failed_mount(work, accel):
    """A machine reset with one disk whose provider refuses everything (apple-ans after a restart, as #272 tested on
    hallow) and one healthy disk: the healthy disk must still finish (clean, no journal to replay), and the failed one
    must not hold the reset up. block-relay %mode=refuse serves the second disk; after `initctl restart block-relay`
    every request on it is ESTALE until the reset."""
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    healthy, failing = work / 'healthy-root', work / 'failing-root'
    (healthy / 'test').mkdir(parents=True)
    failing.mkdir()
    (healthy / 'test/failed.sh').write_text('''echo first > /disk/test/first
echo first > /second/first
sync
/usr/bin/initctl restart block-relay && echo failed-test: provider restarted
sleep 1
echo after > /second/after 2>/dev/null; sync
echo after > /disk/test/after
sync
echo failed-test: rebooting
''')
    images = []
    for name, tree in (('healthy', healthy), ('failing', failing)):
        image = work / f'{name}.img'
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(tree)], check=True,
                       stdout=subprocess.DEVNULL)
        images.append(image)
    conf = ('channel disk\nchannel disk2\nchannel relayed\nchannel fsready\nchannel fsready2\n'
            'mount root /disk\nmount second /second\n'
            + VIRTIOD.format(extra='@disk=disk @disk2=disk2')
            + 'native fsd @disk=block @root=service @fsready=ready %writable=1\n'
            'service block-relay @disk2=upstream @relayed=client %mode=refuse\n'
            'native fsd @relayed=block @second=service @fsready=ready2 %writable=1\n'
            'require fsready 60000 7265616479\nrequire fsready2 60000 7265616479\n'
            'check /bin/busybox 0 sh /disk/test/failed.sh\nreboot\n')
    conf = conf.replace('@fsready=ready2', '@fsready2=ready')
    # QEMU's virt machine puts the device added last at the lowest transport, which virtiod finds first and gives
    # @disk: so the healthy image goes second on the command line.
    guest = Guest(work, conf, disk=images[1], disk2=images[0], accel=accel, modules=[('block-relay', NATIVE / 'block-relay')])
    try:
        guest.wait_for(b'failed-test: rebooting', 120)
        rebooting = time.monotonic()
        guest.child.wait(timeout=30)
        took = time.monotonic() - rebooting
    finally:
        guest.close()
    shutil.copy(guest.log, work / 'failed-mount.log')
    for needed in (b'failed-test: provider restarted', b'refuses a new window (-116): staying failed',
                   b'vfs: /second: unmount incomplete', b'vfs: /disk unmounted',
                   b'power: storage drain incomplete', b'aarch64: shutdown (failure)'):
        if needed not in guest.output:
            raise RuntimeError(f'failed-mount: no {needed.decode()!r}; see {work}/failed-mount.log')
    lines = [line for line in guest.output.decode(errors='replace').splitlines() if 'vfs:' in line]
    print(f'failed-mount: reset {took:.1f} s after the script; ' + '; '.join(lines), flush=True)
    clean(images[0], 'failed-mount: the healthy disk')
    debugfs = subprocess.run([str(sbin / 'debugfs'), '-R', 'cat /test/after', str(images[0])], capture_output=True, text=True).stdout
    if 'after' not in debugfs:
        raise RuntimeError('failed-mount: what the healthy disk took after the other failed is not on it')
    print('ok failed-mount: the healthy disk finished clean beside a refused one', flush=True)


def bonds(work, accel):
    """Paired Bluetooth devices across a reboot, as on hallow's /system fsd: a private `bluetooth` store beside Wi-Fi's
    (%bluetooth-root, %wifi-root), which only a view with `bluetooth:files` reaches. bluetooth-store-check saves two
    bonds, the guest reboots, and the next boot reads them back field by field; both boots check that the same fsd's
    `files` service, which serves the disk's root, can't reach the store. (Root's own mount of the disk can, as it can
    Wi-Fi's.)"""
    image = disk(work)
    fsd = 'native fsd @disk=block @root=service %writable=1 %files-root=/ %wifi-root=/wifi %bluetooth-root=/bluetooth'
    for phase in ['save', 'load']:
        conf = ('channel disk\nchannel fsadmin\nchannel fsready\nchannel store\nchannel user\nmount root /disk\n'
                'broker @fsadmin=admin/files @store=view/bluetooth %rules/bluetooth=bluetooth:files '
                '@user=view/user %rules/user=files:files\n'
                + VIRTIOD.format(extra='@disk=disk') + fsd + ' @fsadmin=services @fsready=ready\n'
                'require fsready 60000 7265616479\n'
                f'native-check bluetooth-store-check 0 @store=store @user=user %phase={phase}\nreboot\n')
        guest = Guest(work, conf, disk=image, accel=accel,
                      modules=[('serviced', NATIVE / 'serviced'), ('bluetooth-store-check', NATIVE / 'bluetooth-store-check')])
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        if b'bluetooth-store-check: PASS' not in guest.output:
            raise RuntimeError(f'bonds {phase}: no PASS; see {work / (phase + ".log")}')
        clean(image, f'bonds {phase}')
        print(f'ok bonds {phase}', flush=True)
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))
    mode = subprocess.run([str(sbin / 'debugfs'), '-R', 'stat /bluetooth/bonds', str(image)], capture_output=True, text=True).stdout
    if 'Mode:  0600' not in mode and 'Mode: 0600' not in mode:
        raise RuntimeError('bonds: the file is not 0600: ' + mode[:200])
    print('ok bonds: the file is 0600 on the disk', flush=True)


def reconnect(work, accel):
    """A paired mouse coming back by itself after a reboot: bluetooth-reconnect-check runs the real host
    (bluetooth-control's HostBackend over bt-host) and the real bond store (fsd's private `bluetooth` store), with a
    simulated controller and mouse in place of the radio. The first boot pairs and saves; the second reads the bond,
    waits while the mouse is away without connecting, and when it wakes, it connects, encrypts and reports with no
    Connect from anyone."""
    image = disk(work)
    fsd = 'native fsd @disk=block @root=service %writable=1 %private-only=1 %bluetooth-root=/bluetooth'
    for phase in ['pair', 'return']:
        conf = ('channel disk\nchannel fsadmin\nchannel fsready\nchannel store\nmount root /disk\n'
                'broker @fsadmin=admin/files @store=view/bluetooth %rules/bluetooth=bluetooth:files\n'
                + VIRTIOD.format(extra='@disk=disk') + fsd + ' @fsadmin=services @fsready=ready\n'
                'require fsready 60000 7265616479\n'
                f'native-check bluetooth-reconnect-check 0 @store=store %phase={phase}\nreboot\n')
        guest = Guest(work, conf, disk=image, accel=accel,
                      modules=[('serviced', NATIVE / 'serviced'), ('bluetooth-reconnect-check', NATIVE / 'bluetooth-reconnect-check')])
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        if b'bluetooth-reconnect-check: PASS' not in guest.output:
            raise RuntimeError(f'reconnect {phase}: no PASS; see {work / (phase + ".log")}')
        clean(image, f'reconnect {phase}')
        print(f'ok reconnect {phase}', flush=True)


def layout(work, accel):
    """Hallow's USB disk getting the layout every data disk shares (desktop/APPS.md), on a copy of its folders, with
    hallow's own fsd words (desktop/oscar/platforms/hallow.toml): links at the shared names, nothing moved. The Linux side
    reads and writes the user's files through /disk/home; on the host (debugfs) the files keep their inodes in
    /dross-m2. Then an older image's fsd (DROSS_OLD_FSD, built from the installed system's commit) boots the same disk
    with its own roots: it serves the files the new one wrote, the saved Wi-Fi and /.tailscale are there. A disk where a
    shared name is a plain file changes nothing and says the files were left in place."""
    sys.path.insert(0, str(ROOT / 'desktop/tools'))
    import desktop_graph
    old_fsd = Path(os.environ['DROSS_OLD_FSD'])
    words = desktop_graph.platform_data('hallow')['base']['fsd'].split()
    link = next(word for word in words if word.startswith('%link='))
    sbin = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin'))

    def debugfs(image, request, write=False):
        return subprocess.run([str(sbin / 'debugfs'), *(['-w'] if write else []), '-R', request, str(image)],
                              capture_output=True).stdout

    def inode(image, path):
        found = re.search(rb'Inode: (\d+)', debugfs(image, f'stat {path}'))
        return int(found[1]) if found else None

    files = {'home/notes.txt': b'the user\'s own notes\n', 'home/Quake/id1/pak0.pak': os.urandom(1 << 20),
             'oscar/bin/3/oscar-notepad': os.urandom(4096),
             'oscar/apps.conf': b'notepad oscar-notepad native 640x480 files Notepad\n',
             'wifi/networks': b'saved network\n', 'keys/device.pub': b'key\n'}

    def hallow_disk(name):
        tree = work / f'{name}-tree'
        for path, data in files.items():
            target = tree / 'dross-m2' / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
        (tree / '.tailscale').mkdir(parents=True)
        (tree / '.tailscale/tailscaled.state').write_text('{}')
        image = work / f'{name}.img'
        subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '128', str(tree)], check=True,
                       stdout=subprocess.DEVNULL)
        return image

    def boot(image, phase, fsd, checks='', modules=(), stops=False):
        # With the broker, fsd registers each root it serves (files, programs, wifi) before it says it is ready.
        conf = ('channel disk\nchannel fsadmin\nchannel fsready\nchannel services\nmount root /disk\n'
                'broker @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files,programs:files,wifi:files\n'
                + VIRTIOD.format(extra='@disk=disk') + fsd + ' @fsadmin=services @fsready=ready\n'
                'require fsready 60000 7265616479\n' + checks + 'reboot\n')
        guest = Guest(work, conf, disk=image, accel=accel, modules=[('serviced', NATIVE / 'serviced'), *modules])
        try:
            guest.finish(120)
        except RuntimeError:
            # A boot that should stop (fsd finds no /home) ends in a failed shutdown; any other is a failure.
            if not stops or b'required service was not ready; stopping this boot' not in guest.output:
                raise
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        return bytes(guest.output)

    def need(output, phase, lines):
        for line in lines:
            if line not in output:
                raise RuntimeError(f'{phase}: no {line!r}; see {work / (phase + ".log")}')

    new = f'native fsd @disk=block @root=service %writable=1 %files-root=/home %programs-root=/oscar {link} %wifi-root=/wifi'
    image = hallow_disk('hallow')
    before = {path: inode(image, f'/dross-m2/{path}') for path in files}
    output = boot(image, 'link', new, 'check /bin/busybox 0 test -L /disk/home\n'
                                      'check /bin/busybox 0 cmp /disk/home/notes.txt /disk/dross-m2/home/notes.txt\n'
                                      'check /bin/busybox 0 test -f /disk/oscar/bin/3/oscar-notepad\n'
                                      'check /bin/busybox 0 cp /etc/os-release /disk/home/written-by-new.txt\n')
    need(output, 'link', [b'layout: /home now leads to /dross-m2/home', b'layout: /oscar now leads to /dross-m2/oscar',
                          b'layout: /wifi now leads to /dross-m2/wifi', b'layout: /home is served from /dross-m2/home',
                          b'layout: /wifi is served from /dross-m2/wifi'])
    if b'unexpected' in output or before != {path: inode(image, f'/dross-m2/{path}') for path in files}:
        raise RuntimeError(f'link: something moved; see {work / "link.log"}')
    if b'dross-m2/home' not in debugfs(image, 'stat /home') or inode(image, '/dross-m2/home/written-by-new.txt') is None:
        raise RuntimeError('link: /home is no link to dross-m2/home, or the new file is elsewhere')
    for path, data in files.items():
        if debugfs(image, f'cat /dross-m2/{path}') != data:
            raise RuntimeError(f'link: /dross-m2/{path} differs')
    result = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError('e2fsck: ' + result.stdout + result.stderr)
    print('ok layout: links at /home, /oscar and /wifi; nothing moved (same inodes); written through /disk/home; e2fsck clean',
          flush=True)

    old = ('native fsd-old @disk=block @root=service %writable=1 %files-root=/dross-m2/home %programs-root=/dross-m2/oscar '
           '%wifi-root=/dross-m2/wifi')
    output = boot(image, 'rollback', old, 'check /bin/busybox 0 cmp /etc/os-release /disk/dross-m2/home/written-by-new.txt\n'
                                          'check /bin/busybox 0 test -f /disk/dross-m2/oscar/bin/3/oscar-notepad\n'
                                          'check /bin/busybox 0 test -f /disk/.tailscale/tailscaled.state\n',
                  modules=[('fsd-old', old_fsd)])
    if b'require fsready 60000 7265616479: Ok("ready")' not in output or \
            debugfs(image, 'cat /dross-m2/wifi/networks') != files['wifi/networks']:
        raise RuntimeError(f'rollback: the old fsd did not serve its roots; see {work / "rollback.log"}')
    print('ok layout: the installed system\'s fsd serves the same disk: the new files, its programs, the saved Wi-Fi '
          'and /.tailscale', flush=True)

    output = boot(image, 'again', new)
    if b'now leads to' in output or b'unexpected' in output:
        raise RuntimeError(f'again: the layout step changed something; see {work / "again.log"}')
    print('ok layout: a second boot changes nothing', flush=True)

    image = hallow_disk('conflict')
    (work / 'plain').write_bytes(b'not a folder\n')
    debugfs(image, f'write {work / "plain"} /oscar', write=True)
    before = {path: inode(image, f'/dross-m2/{path}') for path in files}
    # Without /home, fsd can't serve the user's files: this boot stops, and rollback boots the image before.
    output = boot(image, 'conflict', new, stops=True)
    need(output, 'conflict', [b'layout: /oscar is there and is neither a folder nor a link',
                              b'layout: 1 unexpected; nothing changed, files left in place under /dross-m2'])
    if b'now leads to' in output or inode(image, '/home') is not None or \
            before != {path: inode(image, f'/dross-m2/{path}') for path in files}:
        raise RuntimeError(f'conflict: something changed; see {work / "conflict.log"}')
    print('ok layout: with a plain file at a shared name, nothing changes, the log says the files were left in place, '
          'and the boot stops', flush=True)


def shipped_age(work, accel):
    """A shipped build older than the image gives way to the image's own (init's %image-time against the commit time in
    the shipped file's PATH.source, as tools/ship.py writes it). Four Unix services, each with a program of its own on
    the disk and a shipped one: with an older record and with none, init retires the shipped one and says so; with a
    newer record, and with no %image-time (as before), it runs the shipped one."""
    import tarfile
    with tarfile.open(UNIX / 'esp/modules/rootfs.tar') as root:
        busybox = root.extractfile('bin/busybox').read()
    tree = work / 'disk-root'
    cases = {'older': '1000', 'newer': '3000', 'unrecorded': None, 'untimed': '1000'}
    for name, time in cases.items():
        for folder in ['bin', 'ship']:
            (tree / folder).mkdir(parents=True, exist_ok=True)
            (tree / folder / f'svc-{name}').write_bytes(busybox)
            (tree / folder / f'svc-{name}').chmod(0o755)
        if time:
            (tree / 'ship' / f'svc-{name}.source').write_text(f'0123abcd {time}\n')
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(tree)], check=True,
                   stdout=subprocess.DEVNULL)
    services = ''.join(f'service /disk/bin/svc-{name} %unix=1 %shipped=/disk/ship/svc-{name}'
                       + ('' if name == 'untimed' else ' %image-time=2000') + ' sleep 600\n' for name in cases)
    conf = ('channel disk\nchannel fsadmin\nchannel fsready\nchannel services\nmount root /disk\n'
            'broker @fsadmin=admin/files @services=view/desktop %rules/desktop=files:files\n'
            + VIRTIOD.format(extra='@disk=disk') + 'native fsd @disk=block @root=service %writable=1 @fsadmin=services '
            '@fsready=ready\nrequire fsready 60000 7265616479\n' + services + 'sleep 20000\nreboot\n')
    guest = Guest(work, conf, disk=image, accel=accel, modules=[('serviced', NATIVE / 'serviced')])
    try:
        guest.finish(120)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
    output = bytes(guest.output)
    expect = {
        'older': b'service svc-older: the shipped /disk/ship/svc-older (from 0123abcd, shipped before this image was built) is retired',
        'unrecorded': b'service svc-unrecorded: the shipped /disk/ship/svc-unrecorded (no record of what it was built from) is retired',
        'newer': b'service svc-newer: start 1, shipped',
        'untimed': b'service svc-untimed: start 1, shipped',
    }
    for name, line in expect.items():
        if line not in output:
            raise RuntimeError(f'{name}: no {line!r}; see {work / "serial.log"}')
    for name in ['older', 'unrecorded']:
        if f'service svc-{name}: start 1, shipped'.encode() in output:
            raise RuntimeError(f'{name}: the retired build ran; see {work / "serial.log"}')
    print('ok shipped-age: older and unrecorded shipped builds retired, the image\'s ran; newer and untimed ones ran',
          flush=True)


def crash_reports(work, accel):
    """Crash and lockup reports (kernel/src/crash.rs, kernel/src/watch.rs, unixd's compat/linux/unix/crash.rs). A native
    program's fault (user/service-check crash-check), a Unix program's SIGSEGV from a fault and its SIGABRT
    (unix/probe/crash.c, built with frame pointers) are each logged with who, the signal or fault, the address, every
    register, the frame chain and the code addresses on the stack. Booted with dross.lockup-test, the last CPU spins
    8 s with interrupts off 10 s after boot: the lockup report names it and what it runs and dumps blocked threads,
    once, and it says when the CPU is back; no other CPU is reported. Vitals lines come every 5 s."""
    home = work / 'disk-root'
    home.mkdir(parents=True)
    tool = home / 'crash-probe'
    subprocess.run([str(ROOT / 'unix/cc'), '-O1', '-static', '-fno-omit-frame-pointer', str(ROOT / 'unix/probe/crash.c'),
                    '-o', str(tool)], env=dict(os.environ, DROSS_LINUX_ARCH='aarch64'), check=True)
    tool.chmod(0o755)
    image = work / 'disk.img'
    subprocess.run([sys.executable, str(ROOT / 'linux/mkroot.py'), str(image), '64', str(home)], check=True,
                   stdout=subprocess.DEVNULL)
    conf = ('channel disk\n' + DISK_READY + 'mount root /disk\n' + VIRTIOD.format(extra='@disk=disk')
            + served('native fsd @disk=block @root=service')
            + 'native-check crash-check -1 @module/crash-check=image\n'
            'check /disk/crash-probe 139 segv\n'
            'check /disk/crash-probe 134 abort\n'
            'sleep 30000\nreboot\n')
    guest = Guest(work, conf, disk=image, accel=accel, modules=[('crash-check', NATIVE / 'crash-check')],
                  arguments=['-append', 'dross.lockup-test'])
    try:
        guest.wait_for(b'lockup test: armed', 60)
        guest.wait_for(b'/disk/crash-probe abort exited with', 90)
        guest.wait_for(b'reached a safe point again after', 60)
        guest.wait_for(b'vitals: up', 30)
        guest.finish(60)
    finally:
        guest.close()
        shutil.copy(guest.log, work / 'serial.log')
    text = bytes(guest.output).replace(b'\r', b'')
    lines = [line for line in text.decode(errors='replace').split('\n')]
    def report(first):
        """The report starting at the first line containing `first`: that line and the `crash:   ` lines after it."""
        start = next((i for i, line in enumerate(lines) if first in line), None)
        if start is None:
            raise RuntimeError(f'crash-reports: no report with {first!r}; see {work / "serial.log"}')
        block = [lines[start]]
        for line in lines[start + 1:]:
            if 'crash:   ' not in line:
                break
            block.append(line)
        for line in block:
            print(line, flush=True)
        for part in ['crash:   registers', 'crash:   frames:', 'crash:   code on its stack']:
            if not any(part in line for line in block):
                raise RuntimeError(f'crash-reports: {first!r} has no {part!r}; see {work / "serial.log"}')
        return block
    native = report('crash: pid ', )
    if ' crash-check tid ' not in native[0]:
        raise RuntimeError(f'crash-reports: the first report is not crash-check\'s: {native[0]}')
    # One report per crash: the kernel leaves a Unix program's to unixd.
    if text.count(b'crash: pid ') != 3:
        raise RuntimeError(f'crash-reports: {text.count(b"crash: pid ")} reports for three crashes')
    if '0xdead0000' not in native[0] or not any('crash:   code mapped: 0x' in line for line in native):
        raise RuntimeError('crash-reports: the native report lacks the address or the code mappings')
    segv = report('SIGSEGV ended the program')
    if 'address 0xdead0000' not in segv[0]:
        raise RuntimeError('crash-reports: the SIGSEGV report lacks the fault address')
    frames = next(line for line in segv if 'crash:   frames:' in line).split('frames:')[1].split()
    # The link register (into outer), then outer's and main's return addresses through the frame records; libc's own
    # frames past main may lack frame records.
    if len(frames) < 3 or not all('(+0x' in f for f in frames[:3]):
        raise RuntimeError(f'crash-reports: the SIGSEGV frame walk found {frames}')
    report('SIGABRT ended the program')
    for line in [b'crash-check exited with Ok(-1)', b'/disk/crash-probe segv exited with Ok(139)',
                 b'/disk/crash-probe abort exited with Ok(134)']:
        if line not in text:
            raise RuntimeError(f'crash-reports: no {line.decode()!r}')
    lockups = [line for line in lines if 'lockup: ' in line]
    for line in lockups:
        print(line, flush=True)
    stuck = [line for line in lockups if 'has had no safe point' in line]
    spinning = re.search(r'lockup test: (cpu\d+) spinning', text.decode(errors='replace'))
    if not spinning or len(stuck) != 1 or f'lockup: {spinning[1]} has had' not in stuck[0]:
        raise RuntimeError(f'crash-reports: expected one lockup report, for the spinning CPU; got {stuck}')
    if any(not line.split('lockup: ', 1)[1].startswith(spinning[1] + ' ') for line in lockups):
        raise RuntimeError('crash-reports: a CPU other than the spinning one was reported')
    if not any(f'lockup: {spinning[1]} runs ' in line for line in lockups):
        raise RuntimeError('crash-reports: the lockup report does not say what the CPU runs')
    if not re.search(rb'threads: \d+ waiting, \d+ running or runnable', text):
        raise RuntimeError('crash-reports: no dump of blocked threads after the lockup')
    vitals = [line for line in lines if 'vitals: up' in line]
    print(vitals[-1], flush=True)
    print(f'ok crash-reports: native, SIGSEGV and SIGABRT reports; {spinning[1]} reported stuck and back; '
          f'{len(vitals)} vitals lines', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel')
    parser.add_argument('--keep', type=Path, help='a directory for logs and images, kept afterwards')
    parser.add_argument('tests', nargs='*', default=['block', 'network', 'desktop'])
    args = parser.parse_args()
    for name in args.tests:
        with tempfile.TemporaryDirectory(prefix=f'virtio-{name}-') as temporary:
            work = Path(temporary)
            if args.keep:
                work = args.keep / name
                shutil.rmtree(work, ignore_errors=True)
                work.mkdir(parents=True)
            {'block': block, 'format': formatted, 'disk-check': disk_check, 'lwext4-check': lwext4_check, 'relabel': relabelled, 'network': network, 'network-restart': network_restart, 'location-restart': location_restart, 'desktop': desktop,
             'unclean': unclean, 'provider-restart': provider_restart, 'failed-mount': failed_mount,
             'late-wired': late_wired, 'offline-adapters': offline_adapters, 'two-links': two_links, 'wifi-only': wifi_only, 'silent-wired': lambda w, a: wifi_only(w, a, silent_first=True), 'wired-no-router': wired_no_router, 'same-subnet': same_subnet, 'tray': tray, 'recorder': recorder, 'audio-restart': audio_restart, 'shell-mic': shell_mic, 'shell-wifi': shell_wifi, 'shell-open': shell_open, 'session-end': session_end, 'jobs': jobs, 'crash-reports': crash_reports, 'layout': layout, 'bonds': bonds, 'reconnect': reconnect, 'shipped-age': shipped_age,
             'seat-restart': seat_restart, 'native-providers': lambda w, a: provider_boundaries(w, a, False),
             'mixed-providers': lambda w, a: provider_boundaries(w, a, True)}[name](work, args.accel)
    print('PASS: virtiod', flush=True)


if __name__ == '__main__':
    main()
