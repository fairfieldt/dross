#!/usr/bin/env python3
"""Run the native std smoke test on x86_64, with no unixd in the bundle."""
import argparse
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tarfile
import tempfile
import time
from evidence import snapshot
from elf import check

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
parser = argparse.ArgumentParser()
parser.add_argument('--out', type=Path, required=True, help='Evidence directory outside target/')
parser.add_argument('--smp', type=int, default=4)
parser.add_argument('--seconds', type=int, default=120)
parser.add_argument('--memory-mib', type=int, default=2048, help='VM RAM in MiB (128–8192)')
parser.add_argument('--source-manifest-only', action='store_true', help='Record source hashes without a rebuildable source archive')
parser.add_argument('--audit', action='store_true', help='Run kernel allocation, IPC, wait and capability audit checks at boot')
parser.add_argument('--program', type=Path, help='Run this native executable instead of the standard fixture')
parser.add_argument('--marker', help='Required success text for --program')
parser.add_argument('--arg', action='append', default=[], help='Bootstrap argument for --program (one word)')
parser.add_argument('--grant', action='append', default=[], metavar='NAME=PATH:HANDLE',
                    help='Boot with PATH as module NAME and give it to --program as HANDLE (for example a driver module)')
parser.add_argument('--fixture', type=Path, help='Copy these files into the delegated filesystem root')
mode = parser.add_mutually_exclusive_group()
mode.add_argument('--filesystem', action='store_true')
mode.add_argument('--window', action='store_true')
mode.add_argument('--network', action='store_true')
args = parser.parse_args()
if not 128 <= args.memory_mib <= 8192 or args.seconds < 6:
    parser.error('--memory-mib must be 128–8192 and --seconds at least 6')
if args.program and (not args.marker or args.window or args.network):
    parser.error('--program requires --marker and cannot use --window or --network')
if args.fixture and not args.filesystem:
    parser.error('--fixture requires --filesystem')
if args.arg and (not args.program or any(not a or any(c.isspace() for c in a) for a in args.arg)):
    parser.error('--arg requires --program and a nonempty argument without whitespace')
grants = [g.partition('=')[::2] for g in args.grant]
grants = [(name, *rest.rpartition(':')[::2]) for name, rest in grants]
if grants and (not args.program or any(not all(g) for g in grants)):
    parser.error('--grant requires --program and NAME=PATH:HANDLE')
args.out = args.out.resolve()
args.out.mkdir(parents=True, exist_ok=True)
vm = HERE / 'target/vm'
vm.mkdir(parents=True, exist_ok=True)
conf = 'check-timeout 30000\nnative-check dross-std-smoke 0\nreboot\n'
extra_modules = []
omit = ['--omit-module', 'selftest', '--omit-module', 'pcid', '--omit-module', 'usbd']
extra_devices = []
name = 'dross-std-window' if args.window else 'dross-std-smoke'
if args.program:
    name = args.program.stem
    conf = (f'check-timeout 30000\nnative-check {name} 0'+''.join(f' %arg={a}' for a in args.arg)
            +''.join(f' @module/{n}={h}' for n, _, h in grants)+'\nreboot\n')
    extra_modules = [a for n, path, _ in grants for a in ['--module', f'{n}={Path(path).resolve()}']]
if args.window:
    subprocess.run(['cargo', 'build', '--release', '--manifest-path', str(DROSS / 'desktop/Cargo.toml'),
                    '-p', 'oscar-desktop-native', '--features', 'native', '--bin', 'oscar-session', '--bin', 'oscar-windowd',
                    '--target', 'x86_64-unknown-none', '--target-dir', str(vm / 'cargo')], cwd=DROSS, check=True)
    extra_modules = ['--module', f'oscar-session={vm}/cargo/x86_64-unknown-none/release/oscar-session',
                     '--module', f'oscar-windowd={vm}/cargo/x86_64-unknown-none/release/oscar-windowd',
                     '--module', f'NotoSans-Regular.ttf={DROSS}/desktop/fonts/NotoSans-Regular.ttf']
    omit = ['--omit-module', 'selftest']
    extra_devices = ['-device', 'qemu-xhci,id=xhci', '-device', 'usb-kbd,bus=xhci.0,usb_version=1',
                     '-monitor', f'unix:{vm}/monitor.sock,server=on,wait=off']
    conf = '''check-timeout 30000
channel seat
channel counter
native usbd @seat=seat %width=$display-width %height=$display-height
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @counter=client/counter %app=none %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format
native-check dross-std-window 0 @counter=window @module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf %hold-ms=5000
reboot
'''
if args.network:
    subprocess.run(['python3', str(DROSS / 'netstack3/build-netd.py')], check=True)
    subprocess.run(['cargo', 'build', '--release', '--manifest-path', str(HERE / 'network-fixture/Cargo.toml'),
                    '--target', 'x86_64-unknown-none', '--target-dir', str(vm / 'cargo')], cwd=DROSS, check=True)
    extra_modules = ['--module', f'unix-netd={DROSS}/unix/target/native/x86_64-unknown-none/release/unix-netd',
                     '--module', f'dross-std-network-fixture={vm}/cargo/x86_64-unknown-none/release/dross-std-network-fixture']
    conf = 'check-timeout 90000\nnative-check dross-std-network-fixture 0 @module/unix-netd=netd-image @module/dross-std-smoke=app-image\nreboot\n'
if args.filesystem:
    # The disk and seed tree are reproducible build output, not retained evidence.
    run_dir = tempfile.TemporaryDirectory(prefix='filesystem-', dir=vm)
    tree = Path(run_dir.name) / 'tree'
    (tree / 'project').mkdir(parents=True, exist_ok=True)
    (tree/'project/seeded/from/child').mkdir(parents=True,exist_ok=True)
    (tree/'project/seeded/to').mkdir(parents=True,exist_ok=True)
    (tree/'project/seeded/from/child/payload').write_bytes(b'moved directory\n')
    (tree / 'secret').write_text('outside the delegated root\n')
    (tree / 'project/bin').mkdir(exist_ok=True)
    if not args.program:
        shutil.copy2(HERE / 'target/build/x86_64-unknown-dross/release/dross-std-smoke', tree / 'project/bin/std-child')
    if args.fixture:
        shutil.copytree(args.fixture, tree / 'project', dirs_exist_ok=True)
    disk = Path(run_dir.name) / 'disk.img'
    subprocess.run(['python3', str(DROSS / 'linux/mkroot.py'), str(disk), '64', str(tree)], check=True)
    sbin = Path('/opt/homebrew/opt/e2fsprogs/sbin' if Path('/opt/homebrew/opt/e2fsprogs/sbin').is_dir() else '/usr/sbin')
    subprocess.run([str(sbin / 'debugfs'), '-w', '-R', 'symlink /project/escape /secret', str(disk)], check=True)
    subprocess.run(['cargo', 'build', '--release', '-p', 'fsd', '--target', 'x86_64-unknown-none',
                    '--target-dir', str(vm / 'cargo')], cwd=DROSS, check=True)
    extra_modules += ['--module', f'fsd={vm}/cargo/x86_64-unknown-none/release/fsd']
    omit = ['--omit-module', 'selftest']
    extra_devices = ['-device', 'qemu-xhci,id=xhci', '-drive', f'if=none,id=stick,format=raw,file={disk}',
                     '-device', 'usb-storage,bus=xhci.0,drive=stick']
    conf = '''check-timeout 30000
channel disk
channel files
fs-shutdown fs-stop
native usbd @disk=block
native fsd @disk=block @files=files @fs-stop=shutdown %writable=1 %files-root=/project %epoch=$boot-epoch
native-check NAME 0 @files=files
reboot
'''.replace('NAME', name)
    if args.program:
        conf = conf.replace(f'native-check {name} 0 @files=files',
                            f'native-check {name} 0 @files=files'+''.join(f' %arg={a}' for a in args.arg)
                            +''.join(f' @module/{n}={h}' for n, _, h in grants))
if args.program:
    conf = conf.replace('check-timeout 30000', f'check-timeout {(args.seconds - 5) * 1000}')
(args.out / 'init.conf').write_text(conf)
with tarfile.open(vm / 'empty.tar', 'w'): pass
image = args.program.resolve() if args.program else HERE / f'target/build/x86_64-unknown-dross/release/{name}'
with (args.out / 'stage.log').open('w') as log:
    subprocess.run(['python3', str(DROSS / 'stage-image.py'), '--out', str(vm), '--init-conf', str(args.out / 'init.conf'),
                    '--rootfs', str(vm / 'empty.tar'), '--features', 'audit-test' if args.audit else '', '--native-only',
                    *omit, *extra_modules,
                    '--module', f'{name}={image}'], stdout=log, stderr=subprocess.STDOUT, check=True)
manifest = json.loads((vm / 'manifest.json').read_text())
assert 'unixd' not in manifest
shutil.copy2(vm / 'manifest.json', args.out / 'manifest.json')
esp = vm / 'esp/EFI/BOOT'
esp.mkdir(parents=True, exist_ok=True)
shutil.copy2(vm / 'BOOTX64.EFI', esp / 'BOOTX64.EFI')
for directory in ['/opt/homebrew/share/qemu', '/usr/share/OVMF', '/usr/share/qemu']:
    for code, variables in [('edk2-x86_64-code.fd', 'edk2-i386-vars.fd'), ('OVMF_CODE.fd', 'OVMF_VARS.fd'), ('OVMF_CODE_4M.fd', 'OVMF_VARS_4M.fd')]:
        code, variables = Path(directory) / code, Path(directory) / variables
        if code.exists() and variables.exists(): break
    else: continue
    break
else: raise SystemExit('Install QEMU and OVMF firmware')
shutil.copy2(variables, vm / 'vars.fd')
command = ['qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel',
           'kvm' if os.access('/dev/kvm', os.W_OK) else 'tcg,thread=multi', '-cpu', 'IvyBridge,+x2apic',
           '-smp', str(args.smp), '-m', str(args.memory_mib)+'M', '-device', 'intel-iommu,intremap=off',
           '-drive', f'if=pflash,format=raw,readonly=on,file={code}',
           '-drive', f'if=pflash,format=raw,file={vm}/vars.fd',
           '-drive', f'format=raw,file=fat:rw:{vm}/esp',
           '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', '-serial', 'stdio', '-display', 'none', '-no-reboot', '-net', 'none', *extra_devices]
if args.program:
    record = snapshot(DROSS.parent, args.out, image, command,
                      paths=['dross/toolchain', 'dross/abi', 'dross/kernel', 'dross/user/rt', 'dross/stage-image.py', 'driver'],
                      archive_source=not args.source_manifest_only)
else:
    record = snapshot(DROSS, args.out, image, command,
                      paths=['toolchain', 'abi', 'kernel', 'user/rt', 'stage-image.py'],
                      archive_source=not args.source_manifest_only)
record['elf'] = check(image, 'x86_64')
start = time.monotonic()
with (args.out / 'serial.log').open('w') as log:
    process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
    try:
        if args.window:
            end = start + args.seconds
            while process.poll() is None and time.monotonic() < end:
                text = (args.out / 'serial.log').read_text(errors='replace')
                if 'std-window: ready' in text and 'usbd: input ready' in text:
                    with socket.socket(socket.AF_UNIX) as monitor:
                        monitor.settimeout(5)
                        monitor.connect(str(vm / 'monitor.sock'))
                        monitor.recv(4096)
                        monitor.sendall(f'screendump {args.out}/before.ppm\n'.encode())
                        time.sleep(0.3)
                        monitor.sendall(b'sendkey ret\n')
                        time.sleep(0.5)
                        monitor.sendall(f'screendump {args.out}/after.ppm\n'.encode())
                    break
                time.sleep(0.05)
        record['returncode'] = process.wait(timeout=max(1, args.seconds - (time.monotonic() - start)))
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
        record['returncode'] = 'timeout'
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
record['seconds'] = time.monotonic() - start
(args.out / 'run.json').write_text(json.dumps(record, indent=2) + '\n')
serial = (args.out / 'serial.log').read_text(errors='replace')
marker = 'std-window: count=1' if args.window else 'std-smoke: allocation'
if args.program:
    marker = args.marker
passed = record['returncode'] == 33 and marker in serial and 'init: all checks passed' in serial
if args.network:
    passed &= 'std-smoke: native UDP' in serial
if args.window:
    from PIL import Image
    for stem in ['before', 'after']:
        Image.open(args.out / f'{stem}.ppm').save(args.out / f'{stem}.png')
    passed &= (args.out / 'before.ppm').read_bytes() != (args.out / 'after.ppm').read_bytes()
if args.filesystem:
    if not args.program:
        passed &= 'std-smoke: filesystem' in serial
        passed &= 'std-smoke: native subprocess' in serial
    fsck = subprocess.run([str(sbin / 'e2fsck'), '-fn', str(disk)], capture_output=True, text=True)
    (args.out / 'fsck.log').write_text(fsck.stdout + fsck.stderr)
    passed &= fsck.returncode == 0
    secret = subprocess.check_output([str(sbin / 'debugfs'), '-R', 'cat /secret', str(disk)], stderr=subprocess.DEVNULL)
    passed &= secret == b'outside the delegated root\n'
    if fsck.returncode:
        # Keep the failed generated image only while its filesystem is being
        # diagnosed; the retained evidence records who must clean it afterward.
        diagnostic = vm / (Path(run_dir.name).name + '-fsck-failure.img')
        disk.replace(diagnostic)
        (args.out / 'fsck-failure.json').write_text(json.dumps({
            'disk': str(diagnostic), 'consumer': 'task diagnosing this failed filesystem check',
            'cleanup': 'delete after diagnosis; disk contains generated fixture data only'}, indent=2) + '\n')
    run_dir.cleanup()
print(serial[-5000:])
raise SystemExit(0 if passed else 1)
