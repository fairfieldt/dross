#!/usr/bin/env python3
"""Exercise Unix authority and native-only boot with private QEMU images."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

TARGETS = {
    'aarch64': ('aarch64-unknown-none', 'aarch64-unknown-none-softfloat'),
    'riscv64': ('riscv64gc-unknown-none-elf', 'riscv64gc-unknown-none-elf'),
    'x86_64': ('x86_64-unknown-none', 'x86_64-unknown-none'),
}
CASES = {
    'native-only': (
        'native-check unix-authority-test 0 %mode=native-only\nreboot\n',
        ['unix authority: native boot without Unix instance', 'all checks passed'],
    ),
    'instances': (
        'native-check unix-authority-test 0 %mode=instances @module/authority-unixd=server '
        '@module/unix-authority-probe=probe @module/unix-authority-test=actor @resource/system=system\nreboot\n',
        ['unix authority: independent mounts, networks and denied reset',
         'unix authority: peer death contained and launch survives admin close',
         'unix authority: borrowed rights, provenance and stale peer checked',
         'unix authority: explicit launch image rights, bootstrap and account checked', 'all checks passed'],
    ),
    'mixed': (
        'unix-instance-only\nmount test-mount /authority-a\nnetservice test-net\n'
        'native unix-authority-test %mode=providers @test-mount=files @test-net=net '
        '@module/unix-authority-probe=probe\n'
        'native-check unix-authority-test 0 %mode=launcher-check @personality=unix-launch '
        '@module/unix-authority-probe=probe\ncheck /probe 0 m\nreboot\n',
        ['unix authority: mixed graph without a default instance', '/probe m exited with Ok(0)',
         'all checks passed', '/authority-a unmounted',
         'unix authority: native client launched through delegated endpoint'],
    ),
    'root': (
        'channel test-ready\nnetservice test-net\n'
        'native unix-authority-test %mode=providers @test-mount=files @test-net=net @test-ready=ready\n'
        'root test-mount test-ready\ncheck unix-authority-probe 0 r\nreboot\n',
        ['root is on disk', 'unix-authority-probe r exited with Ok(0)', 'all checks passed'],
    ),
    'power': (
        'start unix-authority-probe power\nsleep 1000000\n',
        ['power: finishing the disks before a Unix power request',
         'power: Unix instance requested Restart'],
    ),
}

def run(command, **kwargs):
    subprocess.run(command, cwd=ROOT, check=True, **kwargs)

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def build(args, output, log):
    user_target, kernel_target = TARGETS[args.arch]
    target_dir = output / 'cargo'
    native = target_dir / user_target / 'release'
    common = ['cargo', 'build', '--locked', '--release', '--target-dir', str(target_dir)]
    kwargs = {'stdout': log, 'stderr': subprocess.STDOUT}
    smoke = ['-p', 'rv-smoke', '--bin', 'rv-smoke'] if args.arch != 'x86_64' else []
    run([*common, '--target', user_target, '-p', 'init', '-p', 'dross-unixd',
         '-p', 'personality-test', '--bin', 'init', '--bin', 'unixd',
         '--bin', 'unix-authority-test', *smoke], **kwargs)
    env = os.environ.copy()
    if args.arch == 'riscv64':
        env['DROSS_RV_INIT'] = str(native / 'rv-smoke')
    elif args.arch == 'aarch64':
        smoke = output / 'rv-smoke.elf'
        run([sys.executable, 'rv64/module.py', str(native / 'rv-smoke'), str(smoke)], **kwargs)
        env['DROSS_A64_INIT'] = str(smoke)
    else:
        run([*common, '--target', 'x86_64-unknown-uefi', '-p', 'dross-boot'], **kwargs)
    run([*common, '--target', kernel_target, '-p', 'dross'], env=env, **kwargs)
    kernel = target_dir / kernel_target / 'release/dross'
    if args.arch != 'x86_64':
        image = output / 'kernel.Image'
        directory = 'rv64' if args.arch == 'riscv64' else 'aarch64'
        run([sys.executable, f'{directory}/image.py', str(kernel), str(image)], **kwargs)
        kernel = image
    probe = output / 'unix-authority-probe'
    run(['zig', 'cc', '-target', f'{args.arch}-linux-musl', '-O2', '-ffreestanding', '-fno-builtin',
         '-fno-stack-protector', '-fno-pic', '-fno-pie', '-nostdlib', '-static', '-Wall',
         '-Wextra', '-Werror', 'user/personality-test/start.S',
         'user/personality-test/unix-authority-probe.c', '-o', str(probe)], **kwargs)
    return native, kernel, probe

def boot_command(args, kernel, target_dir, temporary, modules):
    common = ['-smp', str(args.smp), '-m', '1G', '-nographic', '-monitor', 'none',
              '-no-reboot', '-nic', 'none']
    command = [f'qemu-system-{args.arch}']
    if args.arch != 'x86_64':
        bundle = temporary / 'modules'
        pack(bundle, modules)
        machine, cpu = ('virt,gic-version=3', 'cortex-a72') if args.arch == 'aarch64' else ('virt', 'sifive-u54')
        return [*command, '-machine', machine, '-cpu', cpu, '-kernel', str(kernel),
                '-initrd', str(bundle), *common]
    esp = temporary / 'esp'
    (esp / 'EFI/BOOT').mkdir(parents=True)
    (esp / 'modules').mkdir()
    shutil.copyfile(target_dir / 'x86_64-unknown-uefi/release/dross-boot.efi',
                    esp / 'EFI/BOOT/BOOTX64.EFI')
    shutil.copyfile(kernel, esp / 'dross.elf')
    for name, file in modules:
        shutil.copyfile(file, esp / 'modules' / name)
    (esp / 'modules/entropy.seed').write_bytes(os.urandom(32))
    variables = temporary / 'vars.fd'
    shutil.copyfile(args.firmware_vars, variables)
    return [*command, '-machine', 'q35,i8042=off', '-cpu', 'max',
            '-drive', f'if=pflash,format=raw,readonly=on,file={args.firmware}',
            '-drive', f'if=pflash,format=raw,file={variables}',
            '-device', 'intel-iommu,intremap=off', '-drive', f'format=raw,file=fat:rw:{esp}',
            '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', *common]

def check_case(args, output, native, kernel, probe, case):
    conf, expected = CASES[case]
    config = output / f'{case}.conf'
    config.write_text(conf)
    modules = [('init', native / 'init'), ('init.conf', config),
               ('unix-authority-test', native / 'unix-authority-test')]
    if case == 'instances':
        modules += [('authority-unixd', native / 'unixd'), ('unix-authority-probe', probe)]
    elif case in ('mixed', 'root', 'power'):
        archive = output / 'rootfs.tar'
        with tarfile.open(archive, 'w', format=tarfile.USTAR_FORMAT) as rootfs:
            rootfs.add(probe, arcname='probe')
        modules += [('unixd', native / 'unixd'), ('unix-authority-probe', probe), ('rootfs.tar', archive)]
    with tempfile.TemporaryDirectory(prefix=f'.{case}-', dir=output) as path:
        command = boot_command(args, kernel, output / 'cargo', Path(path), modules)
        record = {
            'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
            'status': subprocess.check_output(['git', 'status', '--short'], cwd=ROOT, text=True),
            'command': command,
            'qemu': subprocess.check_output([command[0], '--version'], text=True).splitlines()[0],
            'inputs': {name: digest(file) for name, file in modules},
            'kernel': digest(kernel),
            'expected': expected,
        }
        manifest = output / f'{case}.json'
        manifest.write_text(json.dumps(record, indent=2) + '\n')
        serial = output / f'{case}.log'
        with serial.open('wb') as log:
            result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=args.timeout)
        text = serial.read_text(errors='replace')
        record['exit_code'] = result.returncode
        record['serial_sha256'] = digest(serial)
        manifest.write_text(json.dumps(record, indent=2) + '\n')
    missing = [marker for marker in expected if marker not in text]
    failed = any(marker in text for marker in ['panic:', 'checks FAILED', 'halted (failure)', 'shutdown (failure)'])
    if result.returncode != (33 if args.arch == 'x86_64' else 0) or failed or missing:
        raise RuntimeError(f'{args.arch}/{case}: exit {result.returncode}, missing {missing}, serial {serial}')
    print(f'PASS {args.arch}/{case}')

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=TARGETS, default='riscv64')
    parser.add_argument('--case', choices=CASES, action='append')
    parser.add_argument('--smp', type=int, default=4)
    parser.add_argument('--timeout', type=float, default=90)
    parser.add_argument('--output', type=Path)
    parser.add_argument('--firmware', type=Path, help='x86_64 OVMF code image (e.g. edk2-x86_64-code.fd)')
    parser.add_argument('--firmware-vars', type=Path, help='Matching OVMF variables template')
    args = parser.parse_args()
    if args.arch == 'x86_64' and any(file is None or not file.is_file()
                                         for file in (args.firmware, args.firmware_vars)):
        parser.error('--arch x86_64 needs an OVMF pair (--firmware and --firmware-vars)')
    output = (args.output or ROOT / 'target/unix-authority' / args.arch).resolve()
    output.mkdir(parents=True, exist_ok=True)
    with (output / 'build.log').open('w') as log:
        native, kernel, probe = build(args, output, log)
    for case in args.case or CASES:
        check_case(args, output, native, kernel, probe, case)

if __name__ == '__main__':
    main()
