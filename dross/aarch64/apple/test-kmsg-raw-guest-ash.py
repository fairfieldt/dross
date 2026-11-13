#!/usr/bin/env python3
"""Actual donor BusyBox ASH/raw-kmsg CPU qualification; no network or hardware."""
import argparse
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import platform
import re
import selectors
import shutil
import struct
import subprocess
import sys
import tarfile
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REPO = ROOT.parent
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack

PACKET_SOURCE = '4b2715d3a742fd97d9ead49db8ec3a6a03a4d208'
IMAGE_SHA = '4bb61df689f2482fcc782e71d48ba949b1ff75ee9104b6264711a6122cbdf637'
BUNDLE_SHA = '4a2191bfa283f49302efd53f9af3e525194838aa74e18e0d9d561720260f12a1'
HELPER = '/usr/bin/kmsg || exit 73\n'


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as stream:
        while data := stream.read(1 << 20):
            h.update(data)
    return h.hexdigest()


def prefix(nonce):
    return f'DROSS_KMSG_RAW_{nonce} '.encode()


def frame(nonce, payload):
    p = prefix(nonce)
    return p+b'EXEC\n'+p+b'RAW\n'+payload+p+b'KMSG_DONE\n'+p+b'END\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--donor', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--accel', default='hvf' if platform.system() == 'Darwin' else 'kvm')
    parser.add_argument('--cpus', default='1,4')
    parser.add_argument('--timeout', type=float, default=45)
    args = parser.parse_args()
    donor, out, evidence = args.donor.resolve(), args.out.resolve(), args.evidence.resolve()
    if not donor.is_relative_to(REPO/'target') or not out.is_relative_to(REPO/'target'):
        parser.error('donor and output must be this checkout task-owned target paths')
    if donor == out or donor.is_relative_to(out) or out.is_relative_to(donor):
        parser.error('donor and output must be disjoint')
    cpus = [int(n) for n in args.cpus.split(',')]
    if not cpus or any(n not in (1, 4) for n in cpus):
        parser.error('CPU qualification supports1 and4 CPUs')
    assert Path.cwd().resolve() == REPO
    assert subprocess.check_output(['git','branch','--show-current'],cwd=REPO,text=True).strip() == 'webb3/29de41b819'
    out.mkdir(parents=True, exist_ok=True); evidence.mkdir(parents=True, exist_ok=True)
    module_path = HERE/'kmsg_raw_snapshot.py'
    spec = importlib.util.spec_from_file_location('raw_snapshot_guest_ash', module_path)
    raw = importlib.util.module_from_spec(spec);spec.loader.exec_module(raw)
    image, donor_bundle = donor/'kernel.Image', donor/'wifi-passive1-progress.bundle'
    assert digest(image) == IMAGE_SHA and digest(donor_bundle) == BUNDLE_SHA
    with donor_bundle.open('rb') as stream:
        header = stream.read(4096); assert header[:8] == b'DROSSRV1'
        count = struct.unpack_from('<Q', header, 8)[0]; entries = {}
        for i in range(count):
            at = 16+i*80; name = header[at:at+64].split(b'\0', 1)[0].decode()
            entries[name] = struct.unpack_from('<QQ', header, at+64)
        for name in ['init', 'unixd', 'rootfs.tar']:
            offset, size = entries[name];stream.seek(offset)
            with (out/name).open('wb') as target:
                remaining = size
                while remaining:
                    data = stream.read(min(1 << 20, remaining));assert data
                    target.write(data);remaining -= len(data)
    shutil.copyfile(image, out/'kernel.Image')
    with tarfile.open(out/'rootfs.tar', 'r:') as archive:
        binaries = {}
        for name in ['bin/busybox', 'usr/bin/kmsg']:
            member = next(m for m in archive.getmembers() if m.name.lstrip('./') == name)
            data = archive.extractfile(member).read()
            binaries[name] = {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
    scripts, fixtures, checks = {}, {}, []
    cases = []
    def case(name, nonce, payload=None, expected=0, inject=False):
        script=raw.remote_script(nonce);assert script.count(HELPER)==1
        line=HELPER
        if payload is not None:
            fixtures[f'{name}.fixture']=payload
            line=f'/bin/busybox cat /test/{name}.fixture || exit 73\n'
        line+='PATH=/unavailable\n'
        if inject:line+='forbidden_post_snapshot_command || exit 87\n'
        script=f'exec > /tmp/{name}.frame\n'+script.replace(HELPER,line)
        scripts[f'{name}.sh']=script.encode()
        checks.append(f'check /bin/busybox {expected} sh /test/{name}.sh')
        item={'name':name,'nonce':nonce,'expected_exit':expected,'actual_kmsg':payload is None,
              'entire_stdout_redirected_to_RAM':True,'PATH_disabled_after_helper':True,
              'script_sha256':hashlib.sha256(script.encode()).hexdigest()}
        if payload is not None:
            expected_frame=prefix(nonce)+b'EXEC\n'+prefix(nonce)+b'RAW\n'+payload if inject else frame(nonce,payload)
            fixtures[f'{name}.expected']=expected_frame
            checks.append(f'check /bin/busybox 0 cmp /tmp/{name}.frame /test/{name}.expected')
            plain,decoded=raw.decode(expected_frame,nonce)
            expected_framing=not inject and b'\0' not in payload and (not payload or payload.endswith(b'\n'))
            assert decoded['framing_passed']==expected_framing
            if expected_framing:assert plain==payload
            item.update(payload_sha256=hashlib.sha256(payload).hexdigest(),expected_frame_sha256=hashlib.sha256(expected_frame).hexdigest(),host_decode=decoded)
        cases.append(item)
    case('raw','82'*16)
    case('nonutf8','84'*16,b'\xff\xfe leading\t\\backslash\r\n\n')
    case('empty','85'*16,b'')
    case('nul','86'*16,b'a\x00b\n')
    case('partial','87'*16,b'complete\npartial')
    case('external','88'*16,b'complete\n',expected=87,inject=True)
    scripts['verify-raw.sh']=b'''exec 3< /tmp/raw.frame
IFS= read -r first <&3 || exit 91
IFS= read -r second <&3 || exit 92
[ "$first" = 'DROSS_KMSG_RAW_82828282828282828282828282828282 EXEC' ] || exit 93
[ "$second" = 'DROSS_KMSG_RAW_82828282828282828282828282828282 RAW' ] || exit 94
previous=
last=
records=0
while IFS= read -r line <&3; do previous=$last; last=$line; records=$((records+1)); done
[ "$previous" = 'DROSS_KMSG_RAW_82828282828282828282828282828282 KMSG_DONE' ] || exit 95
[ "$last" = 'DROSS_KMSG_RAW_82828282828282828282828282828282 END' ] || exit 96
[ "$records" -gt 2 ] || exit 97
printf '%s\\n%s\\n%s\\n%s\\nGUEST_ASH_RAW_CHECKED\\n' "$first" "$second" "$previous" "$last"
'''
    checks.insert(1,'check /bin/busybox 0 sh /test/verify-raw.sh')
    scripts['legacy-postfail.sh'] = b'''file=/tmp/legacy-stdout
printf 'GUEST_LEGACY_EXEC\\n'
/usr/bin/kmsg > "$file" || exit 73
printf 'GUEST_LEGACY_KMSG_DONE\\n'
/bin/busybox false || exit 88
printf 'GUEST_LEGACY_FILE_UNREACHED\\n'
'''
    checks.append('check /bin/busybox 88 sh /test/legacy-postfail.sh')
    conf = 'check-timeout 12000\n'+'\n'.join(checks)+'\nreboot\n'
    (out/'init.conf').write_text(conf)
    script_dir=out/'test-scripts'
    if script_dir.exists():shutil.rmtree(script_dir)
    script_dir.mkdir()
    for name,data in scripts.items():(script_dir/name).write_bytes(data)
    modified = out/'rootfs-cpu.tar';shutil.copyfile(out/'rootfs.tar', modified)
    with tarfile.open(modified, 'a:') as archive:
        for name, data in {**scripts, **fixtures}.items():
            member = tarfile.TarInfo('test/'+name);member.size=len(data);member.mode=0o644;member.mtime=0
            archive.addfile(member, io.BytesIO(data))
    bundle = out/'guest-ash.modules'
    pack(bundle, [('init', out/'init'), ('unixd', out/'unixd'), ('rootfs.tar', modified), ('init.conf', out/'init.conf')])
    manifest = {'packet_source': PACKET_SOURCE,
        'test_source': subprocess.check_output(['git','rev-parse','HEAD'],cwd=REPO,text=True).strip(),
        'source_sha256': {str(p.relative_to(REPO)): digest(p) for p in [Path(__file__),module_path,ROOT/'unix/probe/kmsg.c',ROOT/'kernel/src/log_ring.rs',ROOT/'kernel/src/syscall/task.rs',ROOT/'user/unixd/src/compat/log.rs',ROOT/'user/unixd/src/compat/linux/fs.rs']},
        'donor_image': {'sha256': IMAGE_SHA, 'bytes': image.stat().st_size},
        'donor_bundle': {'sha256': BUNDLE_SHA, 'bytes': donor_bundle.stat().st_size},
        'modules': {name: {'bytes': (out/name).stat().st_size, 'sha256': digest(out/name)} for name in ['init','unixd','rootfs.tar']},
        'donor_rootfs_binaries': binaries, 'cpu_rootfs_sha256': digest(modified), 'cpu_bundle_sha256': digest(bundle),
        'init_conf': conf, 'cases': cases, 'commands': [], 'runs': [],
        'scope': 'CPU-only donor ASH/kmsg/Unixd LOG_READ semantics and exact RAM-file frames. No SSH timing, network, pre-core readiness, activation, hardware, guest-file hash or compression qualification. PATH blocks unqualified externals; exact-source static checks cover absolute paths/substitutions.'}
    def save():(evidence/'manifest.json').write_text(json.dumps(manifest,indent=2,sort_keys=True)+'\n')
    save()
    required = [b'GUEST_ASH_RAW_CHECKED',b'DROSS_KMSG_RAW_82828282828282828282828282828282 EXEC',b'DROSS_KMSG_RAW_82828282828282828282828282828282 RAW',b'DROSS_KMSG_RAW_82828282828282828282828282828282 KMSG_DONE',b'DROSS_KMSG_RAW_82828282828282828282828282828282 END',b'GUEST_LEGACY_KMSG_DONE',b'all checks passed',b'aarch64: shutdown (success)']
    for case_item in cases:
        name=case_item['name'];code=case_item['expected_exit'];required.append(f'/bin/busybox sh /test/{name}.sh exited with Ok({code})'.encode())
        if 'expected_frame_sha256' in case_item:required.append(f'/bin/busybox cmp /tmp/{name}.frame /test/{name}.expected exited with Ok(0)'.encode())
    required.append(b'/bin/busybox sh /test/legacy-postfail.sh exited with Ok(88)')
    required.append(b'/bin/busybox sh /test/verify-raw.sh exited with Ok(0)')
    for count in cpus:
        command = ['qemu-system-aarch64','-machine','virt,gic-version=3','-accel',args.accel,'-cpu','max' if args.accel=='tcg' else 'host','-smp',str(count),'-m','768M','-kernel',str(out/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
        manifest['commands'].append({'cwd':str(ROOT),'argv':command});save();output=bytearray()
        with (evidence/f'qemu-{count}cpu.log').open('wb') as log, subprocess.Popen(command,cwd=ROOT,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as child:
            sel=selectors.DefaultSelector();sel.register(child.stdout,selectors.EVENT_READ);until=time.monotonic()+args.timeout
            try:
                while child.poll() is None:
                    if time.monotonic()>=until:raise RuntimeError(f'{count}cpu guest timeout')
                    if sel.select(.1):
                        chunk=os.read(child.stdout.fileno(),65536);output.extend(chunk);log.write(chunk);log.flush()
                chunk=child.stdout.read();output.extend(chunk);log.write(chunk)
            finally:
                if child.poll() is None:child.kill();child.wait()
                sel.close()
        missing=[m.decode() for m in required if m not in output]
        failures=[m.decode() for m in [b'panic on cpu',b'panicked at',b'checks FAILED',b'aarch64: shutdown (failure)',b'GUEST_LEGACY_FILE_UNREACHED'] if m in output]
        manifest['runs'].append({'cpus':count,'returncode':child.returncode,'missing':missing,'failures':failures,'log_sha256':hashlib.sha256(output).hexdigest()});save()
        if child.returncode or missing or failures:raise RuntimeError(f'{count}cpu failed: status={child.returncode}, missing={missing}, failures={failures}')
        print(f'PASS: donor ASH/LOG_READ raw export and negative controls, {args.accel}, {count}CPUs; {evidence}',flush=True)

if __name__=='__main__':main()
