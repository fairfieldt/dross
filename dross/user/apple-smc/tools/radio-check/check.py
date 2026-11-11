#!/usr/bin/env python3
"""Qualify fixed radio engine/native channel boundary; no physical SMC access."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import time


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


p = argparse.ArgumentParser()
p.add_argument('--base', type=Path, required=True)
p.add_argument('--work', type=Path, required=True)
p.add_argument('--evidence', type=Path, required=True)
args = p.parse_args()
root = Path(__file__).resolve().parents[5]
crate = root / 'dross/user/apple-smc'
base, work, evidence = args.base.resolve(), args.work.resolve(), args.evidence.resolve()
if not base.is_relative_to(root) or not work.is_relative_to(root/'target'):
    raise SystemExit('base must belong to this checkout; work must be in its target/')
evidence.mkdir(parents=True, exist_ok=False)
inputs = work/'inputs'
inputs.mkdir(parents=True, exist_ok=True)
base_manifest = json.loads((base/'manifest.json').read_text())
imported = {}
for source, destination, expected in [(base/'kernel.Image',inputs/'kernel.Image',base_manifest['files']['kernel.Image']['sha256']),
                                      (base/'modules/init',inputs/'init',base_manifest['modules']['init']['sha256'])]:
    assert sha(source) == expected, source
    shutil.copyfile(source,destination)
    assert sha(destination) == expected
    imported[str(destination.relative_to(work))] = {'source':str(source),'sha256':expected,'bytes':destination.stat().st_size}
sources = sorted({x for directory in ['user/apple-smc','user/apple-rtkit','user/powerd','user/rt','abi']
                  for x in (root/'dross'/directory).rglob('*') if x.is_file() and 'target' not in x.parts
                  and (x.suffix in ['.rs','.py','.md'] or x.name in ['Cargo.toml','Cargo.lock'])}
                 | {root/'dross/Cargo.toml',root/'dross/Cargo.lock',root/'dross/.cargo/config.toml',root/'dross/user/user.ld'})
manifest = {'scope':'host production module + actual native Client/Service with explicitly synthetic Source; no hardware or rail/PERST acceptance',
            'head':subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),
            'sources_before':{str(x.relative_to(root)):sha(x) for x in sources},'commands':[],
            'imported':imported,'base_manifest_sha256':sha(base/'manifest.json'),
            'kernel_builds':0,'sdk_builds':0,'physical_hardware_calls':0}


def save():
    (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')


def run(name, command):
    with (evidence/(name+'.log')).open('w') as log:
        result = subprocess.run(command,cwd=root/'dross',stdout=log,stderr=subprocess.STDOUT)
    manifest['commands'].append({'name':name,'command':command,'status':result.returncode})
    save()
    print(name,result.returncode,flush=True)
    if result.returncode:
        print((evidence/(name+'.log')).read_text()[-18000:],flush=True)
        raise SystemExit(result.returncode)


common = ['--locked','--offline','--target-dir',str(work/'cargo')]
harness = crate/'tools/radio-check/Cargo.toml'
run('checked-transport-host',['cargo','test',*common,'-p','apple-rtkit','--lib'])
run('host',['cargo','test',*common,'--manifest-path',str(harness),'--lib'])
run('reusable-host',['cargo','check',*common,'-p','apple-smc','--no-default-features','--lib'])
run('native-owner',['cargo','build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none','-p','apple-smc','--bin','apple-smc'])
run('native-fixture',['cargo','build',*common,'--release','--target','aarch64-unknown-none','--manifest-path',str(harness),'--features','native','--bins'])
modules = {'init':inputs/'init'}
for name in ['apple-smc','smc-radio-cpu-check','smc-radio-statecheck']:
    destination = inputs/name
    run(name+'-module',['python3',str(root/'dross/rv64/module.py'),str(work/'cargo/aarch64-unknown-none/release'/name),str(destination)])
    if name != 'apple-smc':modules[name]=destination
conf = inputs/'init.conf'
conf.write_text('native-check smc-radio-cpu-check 0 @module/smc-radio-statecheck=module/reporter\nreboot\n')
(evidence/'init.conf').write_text(conf.read_text())
sys.dont_write_bytecode = True
sys.path.insert(0,str(root/'dross/rv64'))
from pack import pack
bundle = inputs/'radio-cpu.bundle'
pack(bundle,[*modules.items(),('init.conf',conf)],include_entropy=False)
manifest['artifacts'] = {str(x.relative_to(work)):{'sha256':sha(x),'bytes':x.stat().st_size} for x in inputs.iterdir() if x.is_file()}
manifest['sources_after']={str(x.relative_to(root)):sha(x) for x in sources}
manifest['source_changes']=[p for p,h in manifest['sources_before'].items() if manifest['sources_after'][p]!=h]
command=['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','8','-m','512M','-kernel',str(inputs/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
manifest['guest_command']=command
save()
start=time.monotonic();output=bytearray()
with subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as guest,(evidence/'serial.log').open('wb') as log:
    select=selectors.DefaultSelector();select.register(guest.stdout,selectors.EVENT_READ)
    try:
        while time.monotonic()-start<20:
            if select.select(.1):
                chunk=os.read(guest.stdout.fileno(),65536)
                if chunk:output.extend(chunk);log.write(chunk);log.flush()
                elif guest.poll() is not None:break
            if any(x in output for x in [b'panicked at',b'panic on cpu']):break
            if guest.poll() is not None:break
    finally:
        if guest.poll() is None:guest.terminate()
        try:status=guest.wait(timeout=3)
        except subprocess.TimeoutExpired:guest.kill();status=guest.wait()
        select.close()
text=output.decode(errors='replace')
checks={marker:marker in text for marker in [
    'actual read-only reporter handles state and classified metadata unavailability without high write PASS',
    'actual native Client/Service fresh state, one synthetic high write and fresh verified idempotence PASS',
    'malformed attached peer isolated; client close cannot lower rail or stop sole source PASS',
    'actual type, correlation and accepted-send timeout poison without stale replay PASS',
    'PASS synthetic source only; no physical rail/PERST/PCIe/radio acceptance']}
checks.update({'guest_exit0':status==0,'shutdown_success':'aarch64: shutdown (success)' in text,
               'no_panic':not any(x in text for x in ['panicked at','panic on cpu']),
               'sources_stable':not manifest['source_changes']})
result={'passed':all(checks.values()),'checks':checks,'status':status,'seconds':time.monotonic()-start,
        'kernel_builds':0,'sdk_builds':0,'physical_hardware_calls':0}
(evidence/'result.json').write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps(result,indent=2),flush=True)
raise SystemExit(0 if result['passed'] else 1)
