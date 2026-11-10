#!/usr/bin/env python3
"""Build and boot the real Linux/musl Node + pi on an isolated Dross/unixd VM."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tarfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--host', default='voyage.tdf.sh', help='Linux KVM host, or local when building on it')
p.add_argument('--out', type=Path, required=True, help='Evidence directory, outside target/')
p.add_argument('--webb3-source', type=Path, help='Existing Webb3 source checkout; built into this fixture')
p.add_argument('--runtime', type=Path, help='Reuse an immutable runtime.tar while checking new OS services')
p.add_argument('--runtime-sha256', help='Required SHA-256 of --runtime')
p.add_argument('--source', help='Full source commit for an exported tree without .git')
p.add_argument('--startup', action='store_true', help='Run the bounded eight-cycle hermetic startup reproducer')
p.add_argument('--script', help='Run tests/SCRIPT instead of the suite (a measurement such as spawnbench.mjs); only its exit status is checked')
a = p.parse_args()
local = a.host == 'local'
if local and (not sys.platform.startswith('linux') or not os.access('/dev/kvm', os.W_OK)):
    p.error('--host local requires this Linux host to have writable /dev/kvm')
if bool(a.runtime) == bool(a.webb3_source):
    p.error('choose --webb3-source or --runtime')
if a.runtime and (not a.runtime_sha256 or len(a.runtime_sha256) != 64):
    p.error('--runtime needs its recorded --runtime-sha256')
if a.source and (len(a.source) != 40 or any(c not in '0123456789abcdef' for c in a.source)):
    p.error('--source must be a full commit')
a.out = a.out.resolve()
if 'target' in a.out.parts:
    p.error('--out must be outside target/')
if a.out.exists() and any(a.out.iterdir()):
    p.error('--out must be empty so earlier failure evidence cannot be overwritten')
a.out.mkdir(parents=True, exist_ok=True)
(a.out / 'run.json').write_text(json.dumps({'pid': os.getpid(), 'runtime': str(a.runtime), 'source': a.source, 'startup': a.startup, 'started': time.time(), 'host_load': os.getloadavg()}, indent=2) + '\n')

def run(args, **kwargs):
    return subprocess.run(list(map(str, args)), cwd=kwargs.pop('cwd', ROOT), check=True, **kwargs)

out = ROOT / 'target/pi'
run(['python3', HERE / 'test-launcher.py'])
if a.runtime:
    runtime_archive = a.runtime.resolve(strict=True)
    with runtime_archive.open('rb') as stream:
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    if digest != a.runtime_sha256:
        raise SystemExit('runtime archive checksum mismatch')
    with tarfile.open(runtime_archive) as package:
        metadata = json.load(package.extractfile('opt/pi/build.json'))
    for key, name in [('npmLockSha256', 'package-lock.json'), ('alpineLockSha256', 'packages.lock')]:
        if metadata[key] != hashlib.sha256((HERE / name).read_bytes()).hexdigest():
            raise SystemExit('runtime archive does not match ' + name)
    (a.out / 'runtime-input.json').write_text(json.dumps({'sha256': digest, 'build': metadata}, indent=2) + '\n')
    run(['python3', HERE / 'fetch-alpine.py'])
else:
    from prepare import prepare
    runtime_archive = prepare(a.webb3_source)
run(['python3', ROOT / 'netstack3/build-netd.py'])
run(['cargo', 'build', '--locked', '-p', 'oscar-netstack3-engine', '--bin', 'keepalive-check', '--release', '--target', 'x86_64-unknown-none'], cwd=ROOT / 'netstack3', env=dict(os.environ, CARGO_TARGET_DIR=str(ROOT / 'netstack3/target/service-build')))
run(['sh', ROOT / 'user/personality-test/build-fixture.sh'])
run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-O2', '-static', HERE / 'tests/ipc.c', '-o', out / 'ipc-check'])
run(['cargo', 'build', '-p', 'dross-boot', '--release', '--target', 'x86_64-unknown-uefi'])
run(['cargo', 'build', '-p', 'dross', '-p', 'init', '-p', 'pcid', '-p', 'dross-unixd', '-p', 'usbd', '-p', 'fsd', '--release', '--features', 'dross/unix', '--target', 'x86_64-unknown-none'])
esp = out / 'esp'
(esp / 'EFI/BOOT').mkdir(parents=True, exist_ok=True)
modules = esp / 'modules'
modules.mkdir(exist_ok=True)
shutil.copy(ROOT / 'target/x86_64-unknown-uefi/release/dross-boot.efi', esp / 'EFI/BOOT/BOOTX64.EFI')
shutil.copy(ROOT / 'target/x86_64-unknown-none/release/dross', esp / 'dross.elf')
for name in ['init', 'pcid', 'unixd', 'usbd', 'fsd']:
    shutil.copy(ROOT / 'target/x86_64-unknown-none/release' / name, modules / name)
shutil.copy(ROOT / 'unix/target/native/x86_64-unknown-none/release/unix-netd', modules / 'unix-netd')
shutil.copy(ROOT / 'netstack3/target/service-build/x86_64-unknown-none/release/keepalive-check', modules / 'keepalive-check')
(modules / 'entropy.seed').write_bytes(os.urandom(32))
(modules / 'init.conf').write_text(f'check-timeout 240000\nchannel netready\nnetservice net\nnative unix-netd @net=service @netready=ready\nchannel disk\nchannel rootup\nnative usbd @disk=block\nnative fsd @disk=block @rootfs=service @rootup=ready %writable=1 %epoch=$boot-epoch\nroot rootfs rootup 30000\nwait netready 30000\ncheck /bin/busybox 0 --install -s\nnative-check keepalive-check 0\ncheck /test/mremap-check 0 init-exec\ncheck /test/ipc-check 0\ncheck /bin/sh 0 /usr/bin/node --version\ncheck /bin/sh 0 /usr/bin/node /test/{a.script or ('startup.mjs' if a.startup else 'suite.mjs')}\nreboot\n')
extra = out / 'fixture-extra'
if extra.exists(): shutil.rmtree(extra)
shutil.copytree(HERE / 'tests', extra / 'test', dirs_exist_ok=True)
shutil.copy(ROOT / 'target/personality/personality-fixture', extra / 'test/mremap-check')
shutil.copy(out / 'ipc-check', extra / 'test/ipc-check')
(extra / 'etc').mkdir(exist_ok=True)
for directory in ['sbin', 'usr/sbin']: (extra / directory).mkdir(parents=True, exist_ok=True)
(extra / 'etc/hosts').write_text('127.0.0.1 localhost\n')
(extra / 'etc/passwd').write_text('root:x:0:0:root:/root:/bin/sh\n')
(extra / 'usr/bin').mkdir(parents=True, exist_ok=True)
node = extra / 'usr/bin/node'
node.write_text('#!/bin/sh\nexec /opt/pi/node "$@"\n')
node.chmod(0o755)
# The fixture supplies only a loader, BusyBox and system config. All of pi's
# libraries come from the add-on, rather than being masked by a full Alpine root.
with tarfile.open(out / 'base.tar', 'w') as packed, tarfile.open(out / 'alpine-node.tar') as alpine:
    for member in alpine:
        if member.name.startswith(('lib/', 'bin/', 'etc/')):
            packed.addfile(member, alpine.extractfile(member) if member.isfile() else None)
with tarfile.open(modules / 'rootfs.tar', 'w'): pass
runtime_tree = out / 'runtime-tree'
if runtime_tree.exists(): shutil.rmtree(runtime_tree)
with tarfile.open(runtime_archive) as package: package.extractall(runtime_tree, filter='data')
run(['python3', ROOT / 'linux/mkroot.py', out / 'root.img', '1024', out / 'base.tar', runtime_tree, extra])
remote = str(out) if local else '/storage/work/dross-pi-' + hashlib.sha256(str(ROOT).encode()).hexdigest()[:12]
if not local:
    run(['ssh', a.host, 'mkdir -p ' + shlex.quote(remote + '/esp')])
    run(['rsync', '-a', HERE / 'capture.py', a.host + ':' + remote + '/capture.py'])
    run(['rsync', '-a', str(esp) + '/', a.host + ':' + remote + '/esp/'])
    run(['rsync', '-az', '--sparse', str(out / 'root.img'), a.host + ':' + remote + '/root.img'])
remote_guest_state = remote + '/guest-state-' + hashlib.sha256(str(a.out).encode()).hexdigest()[:12]
script = '''import pathlib,subprocess,sys
p=pathlib.Path(sys.argv[1]); p.mkdir(exist_ok=True)
subprocess.run(['cp','/usr/share/OVMF/OVMF_VARS_4M.fd',str(p/'vars.fd')],check=True)
cmd=['nice','-n','19','ionice','-c','3','qemu-system-x86_64','-machine','q35,i8042=off','-accel','kvm','-cpu','IvyBridge,+x2apic','-smp','4','-m','4G','-device','intel-iommu,intremap=off','-drive','if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd','-drive','if=pflash,format=raw,file=vars.fd','-drive','format=raw,file=fat:rw:esp','-device','qemu-xhci,id=xhci','-drive','if=none,id=stick,format=raw,cache=none,file=root.img','-device','usb-storage,bus=xhci.0,drive=stick','-device','isa-debug-exit,iobase=0xf4,iosize=4','-serial','file:serial.log','-display','none','-no-reboot','-net','none']
try:
 r=subprocess.run(cmd,cwd=p,timeout=280); status=r.returncode
except subprocess.TimeoutExpired: status=124
print(status)
sys.exit(0 if status==33 else 1)
'''
command = [sys.executable, '-c', script, remote] if local else ['ssh', a.host, 'python3 -c ' + shlex.quote(script) + ' ' + shlex.quote(remote)]
r = subprocess.run(command, capture_output=True, text=True)
if local:
    shutil.copy(out / 'serial.log', a.out / 'serial.log')
else:
    run(['rsync', '-a', a.host + ':' + remote + '/serial.log', a.out / 'serial.log'])
# QEMU is stopped: retain small synthetic state, never a guest disk or a live account.
if local:
    run(['python3', HERE / 'capture.py', out / 'root.img', a.out / 'guest-state'])
else:
    run(['ssh', a.host, 'python3 ' + shlex.quote(remote + '/capture.py') + ' ' + shlex.quote(remote + '/root.img') + ' ' + shlex.quote(remote_guest_state)])
    run(['rsync', '-a', a.host + ':' + remote_guest_state + '/', str(a.out / 'guest-state') + '/'])
log = (a.out / 'serial.log').read_text(errors='replace')
print('\n'.join(log.splitlines()[-30:]))
source_sha = a.source or run(['git', 'rev-parse', 'HEAD'], capture_output=True, text=True).stdout.strip()
(a.out / 'source.txt').write_text(source_sha + '\n' + r.stdout + r.stderr)
source = a.out / 'source'
source.mkdir(exist_ok=True)
for directory in [HERE, ROOT / 'user/unixd/src/compat/linux', ROOT / 'netstack3/engine/src', ROOT / 'netstack3/netd/src']:
    for file in directory.rglob('*'):
        if file.is_file() and '__pycache__' not in file.parts:
            destination = source / file.relative_to(ROOT)
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(file, destination)
shutil.copy(ROOT / 'user/personality-test/fixture.c', source / 'fixture.c')
for relative in ['user/fsd/c/adapter.c', 'netstack3/Cargo.lock', 'netstack3/engine/Cargo.toml']:
    destination = source / relative
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(ROOT / relative, destination)
shutil.copytree(extra / 'test', a.out / 'guest-tests', dirs_exist_ok=True)
inputs = [esp / 'dross.elf', *[f for f in modules.iterdir() if f.is_file()], runtime_archive]
(a.out / 'hashes.json').write_text(json.dumps({str(f.relative_to(ROOT)) if f.is_relative_to(ROOT) else str(f): hashlib.sha256(f.read_bytes()).hexdigest() for f in inputs}, indent=2) + '\n')
if r.returncode:
    raise SystemExit(f'guest failed; see {a.out / 'serial.log'}')
assert 'init: all checks passed' in log
if a.script:
    print('PASS ' + a.script)
    raise SystemExit(0)
if a.startup:
    assert 'DROSS-STARTUP PASS' in log
else:
    assert 'DROSS-PI-RPC PASS' in log
assert 'DROSS-WEBB-PI PASS' in log
assert 'DROSS-WEBB-OWNED PASS' in log
assert 'DROSS-UNIX-IPC PASS' in log
assert 'keepalive-check: PASS' in log
print('PASS real Node/pi on Dross')
