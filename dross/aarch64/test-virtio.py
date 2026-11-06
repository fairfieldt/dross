#!/usr/bin/env python3
"""Checks virtiod's devices end to end on QEMU virt, under HVF: an ext4 disk through fsd, across a reboot; and Ethernet
through Netstack3, by SSH from this host into the guest. Needs aarch64/build.sh virtio and unix/build.py --arch aarch64."""
import argparse
import hashlib
import os
from pathlib import Path
import platform
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

NATIVE = ROOT / 'target/aarch64-unknown-none/release'
UNIX = ROOT / 'unix/target/aarch64'
VIRTIOD = ('native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq '
           '@resource/dma-physical=resource/dma {extra} %base=$virtio-base %count=$virtio-count %irq=$virtio-irq\n')


class Guest:
    """A QEMU running a bundle, with its serial log kept and searched."""

    def __init__(self, work, conf, disk=None, arguments=(), memory='2G', cpus=4, accel=None, modules=()):
        self.work = work
        (work / 'init.conf').write_text(conf)
        bundle = work / 'modules'
        pack(bundle, [('init', NATIVE / 'init'), ('unixd', NATIVE / 'unixd'), ('virtiod', NATIVE / 'virtiod'),
                      ('fsd', NATIVE / 'fsd'), ('rootfs.tar', UNIX / 'esp/modules/rootfs.tar'),
                      ('init.conf', work / 'init.conf'), *modules])
        accel = accel or ('hvf' if platform.system() == 'Darwin' else 'kvm')
        command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', accel,
                   '-cpu', 'max' if accel == 'tcg' else 'host', '-smp', str(cpus), '-m', memory,
                   '-global', 'virtio-mmio.force-legacy=false',
                   '-kernel', str(ROOT / 'target/dross-aarch64.Image'), '-initrd', str(bundle), '-nographic',
                   '-monitor', 'none', '-no-reboot', '-nic', 'none', *arguments]
        if disk:
            command += ['-drive', f'if=none,id=disk,format=raw,file={disk}', '-device', 'virtio-blk-device,drive=disk']
        self.log = work / 'qemu.log'
        self.output = bytearray()
        self.child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        with self.log.open('wb') as log:
            while chunk := self.child.stdout.read1(65536):
                self.output.extend(chunk)
                log.write(chunk)
                log.flush()

    def wait_for(self, marker, timeout):
        deadline = time.monotonic() + timeout
        while marker not in self.output:
            self.check()
            if self.child.poll() is not None:
                raise RuntimeError(f'guest stopped before {marker!r}; see {self.log}')
            if time.monotonic() > deadline:
                raise RuntimeError(f'no {marker!r} in {timeout} s; see {self.log}')
            time.sleep(.05)

    def check(self):
        for failure in [b'panic on cpu', b'panicked at', b'panic:', b'checks FAILED', b'aarch64: shutdown (failure)']:
            if failure in self.output:
                raise RuntimeError(f'guest failed ({failure.decode()}); see {self.log}')

    def finish(self, timeout):
        self.wait_for(b'aarch64: shutdown (success)', timeout)
        self.child.wait(timeout=10)
        self.reader.join(timeout=5)
        self.check()

    def close(self):
        if self.child.poll() is None:
            self.child.kill()
            self.child.wait()
        self.reader.join(timeout=5)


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


def block(work, accel):
    image = disk(work)
    start = 'channel disk\nmount root /disk\n' + VIRTIOD.format(extra='@disk=disk') + 'native fsd @disk=block @root=service %writable=1\n'
    for phase in ['write', 'verify']:
        guest = Guest(work, start + f'check /bin/busybox 0 sh /disk/test/{phase}.sh\nreboot\n', disk=image, accel=accel)
        try:
            guest.finish(120)
        finally:
            guest.close()
        shutil.copy(guest.log, work / f'{phase}.log')
        print(f'ok disk {phase}', flush=True)
    # The filesystem as Linux's tools see it, after the guest's journal commits.
    e2fsck = Path(os.environ.get('E2FSPROGS', '/opt/homebrew/opt/e2fsprogs/sbin')) / 'e2fsck'
    result = subprocess.run([str(e2fsck), '-fn', str(image)], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError('e2fsck: ' + result.stdout + result.stderr)
    print('ok e2fsck on the host', flush=True)


def network(work, accel):
    image = disk(work)
    address = '127.0.0.1'
    if shutil.which('tailscale'):
        address = subprocess.check_output(['tailscale', 'ip', '-4'], text=True, timeout=10).strip().splitlines()[0]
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel')
    parser.add_argument('--keep', type=Path, help='a directory for logs and images, kept afterwards')
    parser.add_argument('tests', nargs='*', default=['block', 'network'])
    args = parser.parse_args()
    for name in args.tests:
        with tempfile.TemporaryDirectory(prefix=f'virtio-{name}-') as temporary:
            work = Path(temporary)
            if args.keep:
                work = args.keep / name
                shutil.rmtree(work, ignore_errors=True)
                work.mkdir(parents=True)
            {'block': block, 'network': network}[name](work, args.accel)
    print('PASS: virtiod', flush=True)


if __name__ == '__main__':
    main()
