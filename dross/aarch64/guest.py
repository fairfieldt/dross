"""A QEMU virt under HVF booting a module bundle, with its serial log kept and searched."""
from pathlib import Path
import platform
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack
from guest_programs import DESKTOP, NATIVE, UNIX, build

KERNEL = ROOT / 'target/dross-aarch64.Image'
VIRTIOD = ('native virtiod @resource/virtio=resource/virtio @resource/virtio-irq=resource/virtio-irq '
           '@resource/dma-physical=resource/dma {extra} %base=$virtio-base %count=$virtio-count %irq=$virtio-irq\n')


class Guest:
    """A QEMU running a bundle, with its serial log kept and searched."""

    def __init__(self, work, conf, disk=None, arguments=(), memory='2G', cpus=4, accel=None, modules=(), monitor='none',
                 rootfs=True, disk2=None, unixd=True):
        self.work = work
        (work / 'init.conf').write_text(conf)
        bundle = work / 'modules'
        personality = [('unixd', NATIVE / 'unixd')] if unixd else []
        archive = [('rootfs.tar', UNIX / 'esp/modules/rootfs.tar')] if unixd and rootfs else []
        modules = [('init', NATIVE / 'init'), *personality, ('virtiod', NATIVE / 'virtiod'),
                   ('fsd', NATIVE / 'fsd'), *archive, ('init.conf', work / 'init.conf'), *modules]
        # Every program it packs, built now (aarch64/guest_programs.py): never a missing or stale one.
        build([KERNEL, *[path for _, path in modules]])
        pack(bundle, modules)
        accel = accel or ('hvf' if platform.system() == 'Darwin' else 'kvm')
        command = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', accel,
                   '-cpu', 'max' if accel == 'tcg' else 'host', '-smp', str(cpus), '-m', memory,
                   '-global', 'virtio-mmio.force-legacy=false',
                   '-kernel', str(KERNEL), '-initrd', str(bundle), '-nographic',
                   '-monitor', monitor, '-no-reboot', '-nic', 'none', *arguments]
        if disk:
            command += ['-drive', f'if=none,id=disk,format=raw,file={disk}', '-device', 'virtio-blk-device,drive=disk']
        if disk2:
            # virtiod's @disk2: the second block device.
            command += ['-drive', f'if=none,id=disk2,format=raw,file={disk2}', '-device', 'virtio-blk-device,drive=disk2']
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
