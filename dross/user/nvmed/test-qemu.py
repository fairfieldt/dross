#!/usr/bin/env python3
"""Tests nvmed in QEMU's NVMe model: through fsd across a reboot, block requests with injected failures, a command that
never finishes, a read-only run that must leave the disk alone, and no controller at all. x86 under KVM with an IOMMU and
MSI-X, RV64 virt under TCG with physical DMA and polling.

Build where the toolchains are, then run on an x86_64 machine, never under TCG on the Mac:
  user/nvmed/test-qemu.py build target/nvme-test
  rsync -a target/nvme-test user/nvmed/test-qemu.py voyage.tdf.sh:/storage/work/NAME/
  ssh voyage.tdf.sh /storage/work/NAME/test-qemu.py run /storage/work/NAME/nvme-test /storage/work/NAME/logs
"""
import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

DROSS = Path(__file__).resolve().parents[2]
QEMU_RV64 = os.environ.get('QEMU_RV64', '/storage/work/dross-aarch64/bin/qemu-system-riscv64')
SBIN = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
RV_MODES = ['read-only', 'files', 'files-fail', 'block', 'hang', 'raw', 'install', 'speed', 'files-speed']
X86_MODULES = ['init', 'pcid', 'fsd', 'nvmed', 'nvme-check']
DISK_MIB = 2048
FIXTURE_MIB = 64
LARGE_BYTES = 3 << 20
REWRITE_AT = 1 << 20
REWRITE = b'rewritten in place'
PATTERN_AT = 16384
WINDOW = 1 << 20

THROUGH_FSD = '''channel disk
channel files
channel stop
channel done
native nvmed @disk=block @done=report %writable=1
native fsd @disk=block @files=files @stop=service %writable=1
native-check nvme-check 0 @files=files @stop=stop @done=done %mode=MODE
reboot
'''
BLOCK = '''channel disk
channel done
native nvmed @disk=block @done=report WRITABLE
native-check nvme-check CODE @disk=block @done=done %mode=MODE
reboot
'''
READ_FAILS = '[inject-error]\nevent = "read_aio"\nerrno = "5"\nsector = "2048"\nonce = "on"\n'
WRITE_FAILS = '[inject-error]\nevent = "write_aio"\nerrno = "5"\nsector = "4096"\nonce = "on"\n'
ALL_WRITES_FAIL = '[inject-error]\nevent = "write_aio"\nerrno = "5"\n'


def pattern(length, seed=0):
    return bytes(((at ^ (at >> 8) ^ (at >> 16)) & 255) ^ seed for at in range(length))


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


def build(out):
    out.mkdir(parents=True, exist_ok=True)
    x86 = ['--target', 'x86_64-unknown-none', '--release']
    run('cargo', 'build', '-p', 'dross-boot', '--target', 'x86_64-unknown-uefi', '--release', cwd=DROSS)
    run('cargo', 'build', '-p', 'dross', *x86, cwd=DROSS)
    run('cargo', 'build', '-p', 'init', '-p', 'pcid', '-p', 'fsd', *x86, cwd=DROSS)
    run('cargo', 'build', '-p', 'nvmed', '--features', 'native', '--bins', *x86, cwd=DROSS)
    esp = out / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    (esp / 'EFI/BOOT').mkdir(parents=True)
    (esp / 'modules').mkdir()
    shutil.copy(DROSS / 'target/x86_64-unknown-uefi/release/dross-boot.efi', esp / 'EFI/BOOT/BOOTX64.EFI')
    shutil.copy(DROSS / 'target/x86_64-unknown-none/release/dross', esp / 'dross.elf')
    for module in X86_MODULES:
        shutil.copy(DROSS / 'target/x86_64-unknown-none/release' / module, esp / 'modules' / module)
    filesystem = out / 'fixture.ext4'
    filesystem.unlink(missing_ok=True)
    run(SBIN / 'mke2fs', '-q', '-t', 'ext4', '-b', '4096', '-E', 'lazy_itable_init=0,lazy_journal_init=0', '-F', filesystem, f'{FIXTURE_MIB}M')
    for mode in RV_MODES:
        run(DROSS / 'rv64/build.sh', 'rv-nvme', cwd=DROSS, env={**os.environ, 'DROSS_RV_NVME_MODE': mode, 'DROSS_RV_NVME_FIXTURE': str(filesystem)})
        shutil.copy(DROSS / f'target/dross-rv64-rv-nvme-{mode}.Image', out / f'rv-nvme-{mode}.Image')


def ext4(path):
    path.unlink(missing_ok=True)
    run(SBIN / 'mke2fs', '-q', '-t', 'ext4', '-b', '4096', '-F', path, f'{DISK_MIB}M')


def zeros(path):
    path.unlink(missing_ok=True)
    with path.open('wb') as disk:
        disk.truncate(DISK_MIB << 20)


def fixture(path):
    """Contents that matter to nobody but must not change."""
    zeros(path)
    with path.open('r+b') as disk:
        disk.write(hashlib.sha512(b'block 0').digest() * 7 + b'\0' * 62 + b'\x55\xaa')
        disk.seek((DISK_MIB << 20) - 512)
        disk.write(hashlib.sha512(b'last').digest())


def debugfs(image, command):
    return run(SBIN / 'debugfs', '-R', command, image, capture_output=True).stdout


def fsck(image):
    result = subprocess.run([SBIN / 'e2fsck', '-fn', image], capture_output=True, text=True)
    if result.returncode != 0:
        return f'e2fsck: {result.stdout}'


def after_write(image):
    large = bytearray(pattern(LARGE_BYTES))
    large[REWRITE_AT:REWRITE_AT + len(REWRITE)] = REWRITE
    if debugfs(image, 'cat /nvme-check/large.bin') != bytes(large):
        return 'the large file differs on the disk'
    if debugfs(image, 'cat /nvme-check/renamed.txt') != b'Dross NVMe\n':
        return 'the small file differs on the disk'
    return fsck(image)


def after_verify(image):
    if b'nvme-check' in debugfs(image, 'ls -l /'):
        return 'the directory was not removed'
    return fsck(image)


def after_block(image):
    with image.open('rb') as disk:
        disk.seek(PATTERN_AT * 512)
        if disk.read(4096) != pattern(4096, 0x5a):
            return 'the last round trip differs on the disk'
        disk.seek((PATTERN_AT + 4 * 8192) * 512)
        if disk.read(WINDOW) != pattern(WINDOW, 5):
            return 'the whole-window write differs on the disk'


def after_raw(image):
    with image.open('rb') as disk:
        disk.seek(((DISK_MIB << 20) // 512 - 8) * 512)
        if disk.read(4096) != pattern(4096, 0x77):
            return 'the write at the end of the disk differs'
        disk.seek((PATTERN_AT + 65536 + 2048) * 512)
        if disk.read(WINDOW) != pattern(WINDOW, 1):
            return 'a timed write differs on the disk'


def digest(path):
    return hashlib.file_digest(path.open('rb'), 'sha256').hexdigest()


class Case:
    def __init__(self, name, mode, disk=None, keep=False, inject=None, throttle=False, marker=None, code=0, check=None, rv64_only=False):
        self.name, self.mode, self.disk, self.keep, self.rv64_only = name, mode, disk, keep, rv64_only
        self.inject, self.throttle, self.marker, self.code, self.check = inject, throttle, marker, code, check


CASES = [
    Case('files-write', 'files', disk=ext4, check=after_write),
    Case('files-verify', 'files', keep=True, check=after_verify),
    Case('block', 'block', disk=zeros, inject=READ_FAILS + WRITE_FAILS, check=after_block),
    Case('hang', 'hang', disk=zeros, throttle=True),
    Case('files-fail', 'files-fail', disk=ext4, inject=ALL_WRITES_FAIL),
    Case('read-only', 'read-only', disk=fixture),
    Case('raw', 'raw', disk=zeros, check=after_raw),
    # What the board does: nothing formats a drive there, so a filesystem goes on from outside.
    Case('install', 'install', disk=fixture, check=fsck, rv64_only=True),
    Case('installed-write', 'files', keep=True, check=after_write, rv64_only=True),
    Case('installed-verify', 'files', keep=True, check=after_verify, rv64_only=True),
    Case('speed', 'speed', keep=True, check=fsck, rv64_only=True),
    Case('files-speed', 'files-speed', keep=True, check=fsck, rv64_only=True),
    Case('absent', 'read-only', marker='no-controller', code=1),
]


def nvme_arguments(case, image, work):
    if image is None:
        return []
    if case.inject:
        config = work / f'{case.name}.blkdebug'
        config.write_text(case.inject)
        file = f'file.driver=blkdebug,file.config={config},file.image.driver=file,file.image.filename={image}'
    else:
        file = f'file={image}'
    throttle = ',throttling.bps-write=1024' if case.throttle else ''
    return ['-drive', f'if=none,id=nvm,format=raw,{file}{throttle}', '-device', 'nvme,serial=DROSS0001,drive=nvm']


def x86_command(case, built, work, image):
    esp = work / 'esp'
    shutil.rmtree(esp, ignore_errors=True)
    shutil.copytree(built / 'esp', esp)
    if case.mode.startswith('files'):
        conf = THROUGH_FSD.replace('MODE', case.mode)
    else:
        writable = '%writable=1' if case.mode != 'read-only' else ''
        conf = BLOCK.replace('MODE', case.mode).replace('WRITABLE', writable).replace('CODE', str(case.code))
    (esp / 'modules/init.conf').write_text(conf)
    firmware = next(d for d in [Path('/usr/share/OVMF'), Path('/usr/share/qemu')] if (d / 'OVMF_CODE_4M.fd').exists() or (d / 'OVMF_CODE.fd').exists())
    code, variables = ('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd') if (firmware / 'OVMF_CODE_4M.fd').exists() else ('OVMF_CODE.fd', 'OVMF_VARS.fd')
    shutil.copy(firmware / variables, work / 'vars.fd')
    return ['qemu-system-x86_64', '-device', 'intel-iommu,intremap=off', '-machine', 'q35,i8042=off', '-accel', 'kvm',
            '-cpu', 'IvyBridge,+x2apic', '-smp', '4', '-m', '2G',
            '-drive', f'if=pflash,format=raw,readonly=on,file={firmware / code}',
            '-drive', f'if=pflash,format=raw,file={work / "vars.fd"}',
            '-drive', f'format=raw,file=fat:rw:{esp}',
            '-device', 'isa-debug-exit,iobase=0xf4,iosize=4',
            '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', *nvme_arguments(case, image, work)]


def rv64_command(case, built, work, image):
    return [QEMU_RV64, '-machine', 'virt', '-cpu', 'sifive-u54', '-smp', '2', '-m', '1G',
            '-kernel', str(built / f'rv-nvme-{case.mode}.Image'),
            '-nographic', '-monitor', 'none', '-no-reboot', '-nic', 'none', *nvme_arguments(case, image, work)]


def finished(arch, case, text):
    """Whether the log has reached its end, and the failure if it failed."""
    if 'panic on cpu' in text or 'panicked at' in text:
        return True, 'panic'
    if arch == 'rv64':
        lines = [line.strip() for line in text.splitlines() if line.startswith('rv-init: rv-nvme: ')]
        if any(line.endswith(' FAIL') for line in lines):
            return True, 'FAIL in the log'
        return any(line.endswith(' PASS') for line in lines), None
    if 'all checks passed' in text:
        return True, None
    if 'checks FAILED' in text:
        return True, 'init reports a failed check'
    return False, None


def image_absent(case):
    return case.marker == 'no-controller'


def boot(arch, case, built, work, logs):
    image = None if image_absent(case) else work / f'{arch}-disk.img'
    if case.disk:
        case.disk(image)
    before = digest(image) if case.mode == 'read-only' and image else None
    command = (x86_command if arch == 'x86' else rv64_command)(case, built, work, image)
    log = logs / f'{arch}-{case.name}.log'
    limit = 400 if arch == 'x86' else 1200
    started = time.monotonic()
    failure = 'timed out'
    with log.open('w') as output:
        output.write(' '.join(command) + '\n')
        output.flush()
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
        while time.monotonic() - started < limit:
            time.sleep(1)
            done, why = finished(arch, case, log.read_text(errors='replace'))
            if done:
                failure = why
                break
            if process.poll() is not None:
                done, failure = finished(arch, case, log.read_text(errors='replace'))
                if not done:
                    failure = f'QEMU exited with {process.returncode}'
                break
        # x86's kernel exits by itself on success; give it a moment to finish the last writes.
        for _ in range(10):
            if process.poll() is not None:
                break
            time.sleep(1)
        if process.poll() is None:
            process.kill()
            process.wait()
    text = log.read_text(errors='replace')
    if failure is None and arch == 'x86' and process.returncode != 33:
        failure = f'QEMU exited with {process.returncode}'
    if failure is None and image_absent(case) and arch == 'x86' and 'nvmed: no NVMe controller' not in text:
        failure = 'nvmed did not say the controller is absent'
    if failure is None and not image_absent(case) and f'nvme-check: {case.mode} PASS' not in text:
        failure = 'no PASS from nvme-check'
    if failure is None and before is not None and digest(image) != before:
        failure = 'a read-only run changed the disk'
    if failure is None and case.check:
        failure = case.check(image)
    print(f'{arch} {case.name}: {"PASS" if failure is None else "FAIL: " + failure} in {time.monotonic() - started:.0f} s', flush=True)
    return failure is None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('build').add_argument('out', type=Path)
    runner = commands.add_parser('run')
    runner.add_argument('built', type=Path)
    runner.add_argument('logs', type=Path)
    runner.add_argument('--arch', choices=['x86', 'rv64'], action='append')
    runner.add_argument('--case', action='append')
    arguments = parser.parse_args()
    if arguments.command == 'build':
        build(arguments.out.resolve())
        return
    built, logs = arguments.built.resolve(), arguments.logs.resolve()
    logs.mkdir(parents=True, exist_ok=True)
    work = logs / 'work'
    work.mkdir(exist_ok=True)
    passed = True
    for arch in arguments.arch or ['x86', 'rv64']:
        for case in CASES:
            if arguments.case and case.name not in arguments.case or case.rv64_only and arch != 'rv64':
                continue
            passed &= boot(arch, case, built, work, logs)
    shutil.rmtree(work)
    sys.exit(0 if passed else 1)


if __name__ == '__main__':
    main()
