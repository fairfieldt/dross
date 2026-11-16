#!/usr/bin/env python3
"""Native collection/actual-init CPU gate. Imports a same-checkout verified kernel with --base, or with --build builds
the kernel itself around the new init (no SDK, no desktop):

    python3 dross/user/init/tools/platform-check/check.py --build --work target/platform-check --evidence results/...
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import subprocess
import sys
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


p=argparse.ArgumentParser()
p.add_argument('--base',type=Path,help='a same-checkout build with manifest.json, kernel.Image and modules/init')
p.add_argument('--build',action='store_true',help='build the kernel here instead, around the new init')
p.add_argument('--work',type=Path,required=True)
p.add_argument('--evidence',type=Path,required=True)
args=p.parse_args()
root=Path(__file__).resolve().parents[5]
crate=root/'dross/user/init'
if bool(args.base)==args.build:
    p.error('give --base or --build')
base,work,evidence=(args.base.resolve() if args.base else None),args.work.resolve(),args.evidence.resolve()
if (base and not base.is_relative_to(root)) or not work.is_relative_to(root/'target'):
    raise SystemExit('base must be in this checkout; work must be in its target/')
evidence.mkdir(parents=True,exist_ok=False)
inputs=work/'inputs';inputs.mkdir(parents=True,exist_ok=True)
imports={}
if base:
    base_manifest=json.loads((base/'manifest.json').read_text())
    for source,dest,expected in [(base/'kernel.Image',inputs/'kernel.Image',base_manifest['files']['kernel.Image']['sha256']),
                                 (base/'modules/init',inputs/'base-init',base_manifest['modules']['init']['sha256'])]:
        assert sha(source)==expected,source
        shutil.copyfile(source,dest);assert sha(dest)==expected
        imports[str(dest.relative_to(work))]={'source':str(source),'sha256':expected,'bytes':dest.stat().st_size}
sources=sorted({x for directory in ['user/init','user/rt','abi','acpi'] for x in (root/'dross'/directory).rglob('*')
                if x.is_file() and 'target' not in x.parts and (x.suffix in ['.rs','.py','.md'] or x.name in ['Cargo.toml','Cargo.lock'])}
               |{root/'dross/Cargo.toml',root/'dross/Cargo.lock',root/'dross/.cargo/config.toml',root/'dross/user/user.ld',root/'dross/kernel/src/platform/aarch64/devices.rs'})
manifest={'scope':'CPU/actual init collection admission, ordinary RAM/Channels only; fake child System handle; no device/DMA or physical shutdown proof',
          'head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),
          'sources_before':{str(x.relative_to(root)):sha(x) for x in sources},'imports':imports,
          'commands':[],'kernel_builds':0,'sdk_builds':0,'hardware_calls':0}


def save():
    (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')


def run(name,command):
    with (evidence/(name+'.log')).open('w') as log:
        result=subprocess.run(command,cwd=root/'dross',stdout=log,stderr=subprocess.STDOUT)
    manifest['commands'].append({'name':name,'command':command,'status':result.returncode});save()
    print(name,result.returncode,flush=True)
    if result.returncode:
        print((evidence/(name+'.log')).read_text()[-20000:],flush=True)
        raise SystemExit(result.returncode)


common=['--locked','--offline','--target-dir',str(work/'cargo')]
tool=crate/'tools/platform-check/Cargo.toml'
run('host',['cargo','test',*common,'--manifest-path',str(tool),'--lib'])
run('new-init',['cargo','build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none','-p','init','--bin','init'])
run('native-fixture',['cargo','build',*common,'--release','--target','aarch64-unknown-none','--manifest-path',str(tool),'--features','native','--bin','platform-cpu-check'])
for name,dest in [('init','new-init'),('platform-cpu-check','platform-cpu-check')]:
    run(name+'-module',['python3',str(root/'dross/rv64/module.py'),str(work/'cargo/aarch64-unknown-none/release'/name),str(inputs/dest)])
if args.build:
    # The new init is the kernel's own too; the kernel is an ordinary audit-test build, as check-transfer.py makes.
    shutil.copyfile(inputs/'new-init',inputs/'base-init')
    os.environ['DROSS_A64_INIT']=str(inputs/'base-init')
    run('kernel',['cargo','build','--locked','--offline','--release','--config','profile.release.debug=0','--target-dir',str(work/'kernel-cargo'),
                  '-p','dross','--features','audit-test','--target','aarch64-unknown-none-softfloat'])
    run('kernel-image',['python3',str(root/'dross/aarch64/image.py'),str(work/'kernel-cargo/aarch64-unknown-none-softfloat/release/dross'),str(inputs/'kernel.Image')])
    manifest['kernel_builds']=1
conf=inputs/'init.conf'
conf.write_text('native-check platform-cpu-check 0 @module/new-init=module/init-under-test @module/platform-cpu-check=module/self\nreboot\n')
(evidence/'init.conf').write_text(conf.read_text())
sys.dont_write_bytecode=True;sys.path.insert(0,str(root/'dross/rv64'))
from pack import pack
bundle=inputs/'platform-cpu.bundle'
pack(bundle,[('init',inputs/'base-init'),('new-init',inputs/'new-init'),('platform-cpu-check',inputs/'platform-cpu-check'),('init.conf',conf)],include_entropy=False)
manifest['artifacts']={str(x.relative_to(work)):{'sha256':sha(x),'bytes':x.stat().st_size} for x in inputs.iterdir() if x.is_file()}
manifest['sources_after']={str(x.relative_to(root)):sha(x) for x in sources}
manifest['source_changes']=[p for p,h in manifest['sources_before'].items() if manifest['sources_after'][p]!=h]
command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','8','-m','512M','-kernel',str(inputs/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
manifest['guest_command']=command;save();start=time.monotonic();output=bytearray()
with subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as guest,(evidence/'serial.log').open('wb') as log:
    select=selectors.DefaultSelector();select.register(guest.stdout,selectors.EVENT_READ)
    try:
        while time.monotonic()-start<20:
            if select.select(.1):
                chunk=os.read(guest.stdout.fileno(),65536)
                if chunk:output.extend(chunk);log.write(chunk);log.flush()
                elif guest.poll() is not None:break
            if b'panic on cpu' in output:break
            if guest.poll() is not None:break
    finally:
        if guest.poll() is None:guest.terminate()
        try:status=guest.wait(timeout=3)
        except subprocess.TimeoutExpired:guest.kill();status=guest.wait()
        select.close()
text=output.decode(errors='replace')
markers=[
    'actual READ|WAIT|TRANSFER collection and no-DUP child expand without rights widening PASS',
    'malformed/duplicate/version/recursive/collision messages close all attachments before caller exit; no partial publication PASS',
    'actual native per-message65-handle transfer rejected without consuming caller handles PASS',
    'a 100-grant collection over two messages expands whole; one short of its count is refused with every attachment closed PASS',
    'actual new init49outer+32inner=80local, all32 forwarded rights/types/data and last outer module verified PASS',
    'actual init duplicate/version/recursion/parent collision/duplicate collection rejection closes attachments including queued descendants PASS',
    'PASS; bounded ordinary RAM/channels only, no hardware/DMA or physical owner drain claim']
checks={marker:marker in text for marker in markers}
started=re.search(r'platform-init-good: started with ([^\r\n]+)',text)
names=started.group(1).split() if started else []
manifest['actual_child_init_names']=names;manifest['actual_child_init_handle_count']=len(names)
checks.update({'actual_child_local_count80':len(names)==80,'collection_consumed':'hardware/apple-platform' not in names,
               'expected_child_rejections':all(f'platform-init-bad-{i}: panic:' in text for i in range(5)),
               'no_fixture_panic':'platform-cpu-check: panic:' not in text,'no_kernel_panic':'panic on cpu' not in text,
               'guest_exit0':status==0,'shutdown_success':'aarch64: shutdown (success)' in text,'sources_stable':not manifest['source_changes']})
save();result={'passed':all(checks.values()),'checks':checks,'status':status,'seconds':time.monotonic()-start,
               'kernel_builds':manifest['kernel_builds'],'sdk_builds':0,'hardware_calls':0,'child_system_authority':'fake Channel only; no System resource','physical_owner_stop_claim':False}
(evidence/'result.json').write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result,indent=2),flush=True)
raise SystemExit(0 if result['passed'] else 1)
