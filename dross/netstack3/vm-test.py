#!/usr/bin/env python3
"""Boot a finite native network acceptance program in a local QEMU VM. Build first.

x86_64 boots the UEFI image under KVM where /dev/kvm is usable, else TCG. aarch64 builds a QEMU virt kernel with the
program as its init and boots it under HVF on a Mac or KVM on an arm64 Linux host; native-net-test is x86_64 only.
"""
from pathlib import Path
import argparse, os, platform, shutil, subprocess, sys, time

r = Path(__file__).resolve().parents[2]
CASES = ['ip-link-test', 'engine-test', 'dual-stack-test', 'native-net-test', 'two-link-test', 'window-test', 'resolver-test',
         'icmp-echo-test', 'tun-test']
p = argparse.ArgumentParser()
p.add_argument('name', choices=CASES)
p.add_argument('smp', nargs='?', default='1', choices=['1', '4'])
p.add_argument('--arch', default='x86_64', choices=['x86_64', 'aarch64'])
a = p.parse_args()
name, smp = a.name, a.smp
if a.arch == 'aarch64' and name == 'native-net-test':
    raise SystemExit('native-net-test needs boot modules; run it on x86_64')
out = r / 'results/ip-link' / (f'{name}-smp{smp}' + ('' if a.arch == 'x86_64' else '-aarch64'))
out.mkdir(parents=True, exist_ok=True)
if a.arch == 'x86_64':
    esp = r / 'dross/target/ip-esp'
    (esp / 'EFI/BOOT').mkdir(parents=True, exist_ok=True)
    (esp / 'modules').mkdir(exist_ok=True)
    shutil.copy(r / 'dross/target/x86_64-unknown-uefi/release/dross-boot.efi', esp / 'EFI/BOOT/BOOTX64.EFI')
    shutil.copy(r / 'dross/target/x86_64-unknown-none/release/dross', esp / 'dross.elf')
    shutil.copy(r / f'dross/netstack3/target/x86_64-unknown-none/release/{name}', esp / 'modules/init')
    if name == 'native-net-test':
        for binary in ['native-net-test', 'unix-netd']:
            shutil.copy(r / f'dross/netstack3/target/x86_64-unknown-none/release/{binary}', esp / f'modules/{binary}')
    found = [(Path(d) / c, Path(d) / v)
             for d in ['/opt/homebrew/share/qemu', '/usr/share/qemu', '/usr/local/share/qemu', '/usr/share/OVMF']
             for c, v in [('edk2-x86_64-code.fd', 'edk2-i386-vars.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'),
                          ('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd')] if (Path(d) / c).exists()]
    if not found:
        raise SystemExit('EDK2 QEMU firmware required')
    code, variables = found[0]
    shutil.copy(str(variables), out / 'vars.fd')
    accel = 'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi'
    args = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', accel, '-cpu', 'IvyBridge,+x2apic', '-smp', smp,
            '-m', '2G', '-device', 'intel-iommu,intremap=off',
            '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
            '-drive', f'if=pflash,format=raw,file={out}/vars.fd', '-drive', f'format=raw,file=fat:rw:{esp}',
            '-serial', f'file:{out}/qemu.log', '-display', 'none', '-no-reboot', '-net', 'none']
else:
    dross = r / 'dross'
    module = dross / f'target/aarch64-modules/{name}.elf'
    module.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run([sys.executable, dross / 'rv64/module.py',
                    dross / f'netstack3/target/aarch64-unknown-none/release/{name}', module], check=True)
    subprocess.run(['cargo', 'build', '--release', '--target', 'aarch64-unknown-none-softfloat', '-p', 'dross'],
                   cwd=dross, env={**os.environ, 'DROSS_A64_INIT': str(module)}, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    image = dross / f'target/{name}-aarch64.Image'
    subprocess.run([sys.executable, dross / 'aarch64/image.py',
                    dross / 'target/aarch64-unknown-none-softfloat/release/dross', image], check=True)
    accel = 'hvf' if platform.system() == 'Darwin' else 'kvm'
    args = ['qemu-system-aarch64', '-machine', 'virt,gic-version=3', '-accel', accel, '-cpu', 'host', '-smp', smp,
            '-m', '512M', '-kernel', str(image), '-display', 'none', '-monitor', 'none', '-no-reboot', '-nic', 'none',
            '-serial', f'file:{out}/qemu.log']
(out / 'command.txt').write_text(' '.join(map(str, args)))
(out / 'qemu.log').write_text('')
with (out / 'stderr.log').open('w') as err:
    p = subprocess.Popen(args, stdout=err, stderr=err, stdin=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            log = (out / 'qemu.log').read_text(errors='replace') if (out / 'qemu.log').exists() else ''
            if ('native-net-test: OIPL ALL PASSED' in log or f'{name}: ALL PASSED' in log
                    or (name == 'dual-stack-test' and 'dual-stack-test: PASS UDP' in log)
                    or (name == 'engine-test' and 'engine-test: PASS' in log)
                    or (name == 'resolver-test' and 'resolver-test: PASS' in log)):
                print(log[-3500:])
                sys.exit(0)
            if ': FAILED' in log or 'panicked at' in log or p.poll() is not None:
                print(log[-4000:])
                sys.exit(1)
            time.sleep(.25)
        print(log[-4000:])
        sys.exit(2)
    finally:
        p.terminate()
        p.wait(timeout=10)
