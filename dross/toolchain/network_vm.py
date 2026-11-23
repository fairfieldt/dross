"""Build and boot native Oscar network services on an emulated e1000."""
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


def stage(directory, init_conf, modules, *, keep_usbd=False):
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
    for name in ['selftest', 'serviced', 'c-api-test', *([] if keep_usbd else ['usbd'])]:
        command.extend(['--omit-module', name])
    for name, path in images.items():
        command.extend(['--module', f'{name}={Path(path).resolve()}'])
    subprocess.run(command, cwd=DROSS, check=True)
    return directory / 'BOOTX64.EFI'


@contextmanager
def boot(image, log, host_port, guest_port, *, devices=(), unix_socket=None):
    """Yield the live QEMU process; a private ESP and OVMF variables live until it exits."""
    if not 1 <= guest_port <= 65535:
        raise ValueError('Guest port must be in 1..65535')
    if unix_socket is None:
        if host_port is None or not 1 <= host_port <= 65535:
            raise ValueError('Host port must be in 1..65535')
        forward = f'tcp:127.0.0.1:{host_port}'
    else:
        if host_port is not None:
            raise ValueError('Specify one host endpoint')
        unix_socket = Path(unix_socket).absolute()
        parent = unix_socket.parent.stat()
        if parent.st_uid != os.getuid() or parent.st_mode & 0o077:
            raise ValueError('The control socket needs an owner-only directory')
        if os.path.lexists(unix_socket) or ',' in str(unix_socket):
            raise ValueError('Control socket path exists or contains a comma')
        forward = f'unix:{unix_socket}'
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
                   '-netdev', f'user,id=wired,hostfwd={forward}-{GUEST_IP}:{guest_port}',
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
