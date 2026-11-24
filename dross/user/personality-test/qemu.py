#!/usr/bin/env python3
"""Build locally, stage a private ESP on a test host, and check QEMU's result."""
import argparse
import hashlib
import urllib.request
import os
import pathlib
import shlex
import shutil
import subprocess
import tarfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
p = argparse.ArgumentParser()
p.add_argument('--host', default='voyage.tdf.sh')
p.add_argument('--smp', type=int, default=4)
p.add_argument('--audit', action='store_true', help='Enable kernel allocation and ownership audits')
a = p.parse_args()

def run(args, **kw):
    return subprocess.run(args, cwd=ROOT, check=True, **kw)

run(['cargo', 'build', '-p', 'dross-boot', '--target', 'x86_64-unknown-uefi'])
run(['cargo', 'build', '-p', 'dross', '-p', 'init', '-p', 'pcid', '-p', 'dross-unixd', '-p', 'personality-test', '--features', 'dross/audit-test' if a.audit else 'dross/unix', '--target', 'x86_64-unknown-none'])
run(['sh', 'user/personality-test/build-fixture.sh'])
run(['zig', 'cc', '-target', 'x86_64-linux-musl', '-O2', '-shared', '-fPIC', 'linux/dyntest/lib.c', '-o', 'target/personality/libdrosstest.so'])
run(['zig', 'build-exe', '-target', 'x86_64-linux-musl', '-dynamic', '-lc', '-O', 'ReleaseSmall', 'linux/dyntest/main.c', '-femit-bin=target/personality/dyntest'])
env = dict(os.environ, CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER='rust-lld', CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C link-self-contained=yes')
run(['cargo', 'build', '--manifest-path', 'linux/posixtest/Cargo.toml', '--release', '--target', 'x86_64-unknown-linux-musl'], env=env)
out = ROOT / 'target/personality'
esp = out / 'esp'
shutil.rmtree(esp, ignore_errors=True)
(esp / 'EFI/BOOT').mkdir(parents=True)
(esp / 'modules').mkdir()
shutil.copy(ROOT / 'target/x86_64-unknown-uefi/debug/dross-boot.efi', esp / 'EFI/BOOT/BOOTX64.EFI')
shutil.copy(ROOT / 'target/x86_64-unknown-none/debug/dross', esp / 'dross.elf')
for name in ['init', 'pcid', 'unixd', 'personality-test']:
    shutil.copy(ROOT / 'target/x86_64-unknown-none/debug' / name, esp / 'modules' / name)
shutil.copy(out / 'personality-fixture', esp / 'modules')
shutil.copy(out / 'dyntest', esp / 'modules')
shutil.copy(ROOT / 'linux/posixtest/target/x86_64-unknown-linux-musl/release/posixtest', esp / 'modules')
(esp / 'modules/entropy.seed').write_bytes(os.urandom(32))
conf = (ROOT / 'user/personality-test/qemu-init.conf').read_text()
(esp / 'modules/init.conf').write_text(conf)
alpine = ROOT / 'target/alpine/alpine-minirootfs-3.24.3-x86_64.tar.gz'
if not alpine.exists():
    alpine.parent.mkdir(parents=True, exist_ok=True)
    with urllib.request.urlopen('https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64/' + alpine.name) as response:
        alpine.write_bytes(response.read())
assert hashlib.sha256(alpine.read_bytes()).hexdigest() == 'f8e1cafba9b1b283b5d30d06f9885c8d2bc161ffe9083ade8e2e157813a53407'
with tarfile.open(alpine, 'r:gz') as image:
    linker = image.extractfile('./lib/ld-musl-x86_64.so.1').read()
(out / 'ld-musl-x86_64.so.1').write_bytes(linker)
with tarfile.open(esp / 'modules/rootfs.tar', 'w', format=tarfile.USTAR_FORMAT) as archive:
    archive.add(out / 'ld-musl-x86_64.so.1', arcname='lib/ld-musl-x86_64.so.1')
    archive.add(out / 'libdrosstest.so', arcname='usr/lib/libdrosstest.so')
    archive.add(out / 'personality-fixture', arcname='fixture')
    archive.add(ROOT / 'linux/rootfs/etc', arcname='etc')
# This path belongs solely to this harness; other Voyage checkouts are untouched.
remote = 'claude-work/userspace-unix-qemu'
run(['ssh', a.host, 'mkdir -p ' + shlex.quote(remote)])
run(['rsync', '-a', '--delete', str(esp) + '/', f'{a.host}:{remote}/esp/'])
script = '''import pathlib, shutil, subprocess, sys
p = pathlib.Path.home() / 'claude-work/userspace-unix-qemu'
shutil.copy('/usr/share/OVMF/OVMF_VARS_4M.fd', p / 'vars.fd')
args = ['nice', '-n', '19', 'ionice', '-c', '3', 'qemu-system-x86_64', '-machine', 'q35,i8042=off', '-accel', 'kvm', '-cpu', 'IvyBridge,+x2apic', '-smp', sys.argv[1], '-m', '2G', '-device', 'intel-iommu,intremap=off', '-drive', 'if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd', '-drive', 'if=pflash,format=raw,file=vars.fd', '-drive', 'format=raw,file=fat:rw:esp', '-device', 'isa-debug-exit,iobase=0xf4,iosize=4', '-serial', 'file:qemu.log', '-display', 'none', '-no-reboot', '-net', 'none']
try:
    result = subprocess.run(args, cwd=p, timeout=90)
except subprocess.TimeoutExpired:
    sys.exit(1)
log = (p / 'qemu.log').read_text(errors='replace')
print(log)
assert result.returncode == 33, result.returncode
assert 'checks passed' in log
assert 'personality: concurrent calls' in log
assert 'personality: overlapping syscall and native fault reached the generic supervisor' in log
assert 'personality: server death' in log
assert 'personality: calls served without waking' in log
'''
result = subprocess.run(['ssh', a.host, 'python3 -c ' + shlex.quote(script) + ' ' + str(a.smp)], cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
(out / 'qemu.log').write_bytes(result.stdout)
print(result.stdout.decode(errors='replace'))
result.check_returncode()
print('PASS userspace personality QEMU checks')
