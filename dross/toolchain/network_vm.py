"""Build and boot native Oscar network services on an emulated e1000."""
import ipaddress
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
from contextlib import contextmanager

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
TARGET = 'x86_64-unknown-none'
GUEST_IP = '10.0.2.15'


def stage(directory, init_conf, modules, *, keep_usbd=False, keep_serviced=False):
    """Build an x86 guest with pcid, unix-nic, unix-netd, and the supplied native modules."""
    directory = Path(directory).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    subprocess.run([sys.executable, DROSS / 'netstack3/build-netd.py'], check=True)
    subprocess.run(['cargo', 'build', '--locked', '--release', '--target', TARGET, '-p', 'unix-nic'],
                   cwd=DROSS / 'unix', check=True)
    native = DROSS / 'unix/target'
    images = {'unix-nic': native / TARGET / 'release/unix-nic',
              'unix-netd': native / 'native' / TARGET / 'release/unix-netd', **modules}
    rootfs = directory / 'empty.tar'
    with tarfile.open(rootfs, 'w'):
        pass
    command = [sys.executable, DROSS / 'stage-image.py', '--out', directory, '--native-only',
               '--features', '', '--init-conf', Path(init_conf).resolve(), '--rootfs', rootfs]
    omit = ['selftest', 'c-api-test']
    if not keep_usbd:
        omit.append('usbd')
    if not keep_serviced:
        omit.append('serviced')
    for name in omit:
        command.extend(['--omit-module', name])
    for name, path in images.items():
        command.extend(['--module', f'{name}={Path(path).resolve()}'])
    subprocess.run(command, cwd=DROSS, check=True)
    return directory / 'BOOTX64.EFI'


@contextmanager
def boot(image, log, host_port=None, guest_port=None, *, devices=(), user_options=(), host_address='127.0.0.1'):
    """Yield the live QEMU process; a private ESP and OVMF variables live until it exits."""
    network = ','.join(('user', 'id=wired', *user_options))
    if host_port is not None or guest_port is not None:
        if not all(isinstance(p, int) and 1 <= p <= 65535 for p in [host_port, guest_port]):
            raise ValueError('Expected a host and guest TCP port in 1..65535')
        address = ipaddress.IPv4Address(host_address)
        network += f',hostfwd=tcp:{address}:{host_port}-{GUEST_IP}:{guest_port}'
    firmware = runpy.run_path(str(DROSS / 'netstack3/two-link-vm.py'))['firmware']
    code, variables = firmware()
    image = Path(image).resolve()
    with tempfile.TemporaryDirectory(dir=image.parent, prefix='live-') as directory:
        run = Path(directory)
        esp = run / 'esp'
        (esp / 'EFI/BOOT').mkdir(parents=True)
        shutil.copy2(image, esp / 'EFI/BOOT/BOOTX64.EFI')
        shutil.copy2(variables, run / 'vars.fd')
        accel = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
        command = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', accel,
                   '-cpu', 'IvyBridge,+x2apic', '-smp', '4', '-m', '2G',
                   '-device', 'intel-iommu,intremap=off',
                   '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
                   '-drive', f'if=pflash,format=raw,file={run}/vars.fd',
                   '-drive', f'format=raw,file=fat:rw:{esp}',
                   '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
                   '-netdev', network,
                   '-device', 'e1000,netdev=wired', '-serial', 'stdio', '-monitor', 'none',
                   '-display', 'none', '-no-reboot', *devices]
        log = Path(log)
        log.parent.mkdir(parents=True, exist_ok=True)
        with log.open('x') as output:
            guest = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
            try:
                yield guest
            finally:
                if guest.poll() is None:
                    guest.terminate()
                    try:
                        guest.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        guest.kill()
                        guest.wait()
