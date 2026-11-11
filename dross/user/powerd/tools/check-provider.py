#!/usr/bin/env python3
"""Actual native Directory/powerd/app isolation; imports verified CPU kernel/init."""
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


parser = argparse.ArgumentParser()
parser.add_argument('--base', type=Path, required=True, help='same-worktree qualified desktop manifest/kernel/init')
parser.add_argument('--work', type=Path, required=True)
parser.add_argument('--evidence', type=Path, required=True)
args = parser.parse_args()
root = Path(__file__).resolve().parents[4]
crate = root / 'dross/user/powerd'
base, work, evidence = args.base.resolve(), args.work.resolve(), args.evidence.resolve()
if not base.is_relative_to(root) or not work.is_relative_to(root / 'target'):
    raise SystemExit('base must be in this checkout; work must be in this checkout target/')
evidence.mkdir(parents=True, exist_ok=False)
inputs = work / 'inputs'
inputs.mkdir(parents=True, exist_ok=True)
base_manifest = json.loads((base / 'manifest.json').read_text())
imported = {}
for source, destination, expected in [(base/'kernel.Image', inputs/'kernel.Image', base_manifest['files']['kernel.Image']['sha256']),
                                      (base/'modules/init', inputs/'init', base_manifest['modules']['init']['sha256'])]:
    if sha(source) != expected:
        raise SystemExit('import identity mismatch: ' + str(source))
    shutil.copyfile(source, destination)
    assert sha(destination) == expected
    imported[str(destination.relative_to(work))] = {'source': str(source), 'sha256': expected, 'bytes': destination.stat().st_size}
sources = sorted({p for directory in ['user/powerd', 'user/rt', 'user/serviced', 'abi']
                  for p in (root/'dross'/directory).rglob('*') if p.is_file()
                  and 'target' not in p.parts and (p.suffix in ['.rs','.py','.ld'] or p.name in ['Cargo.toml','Cargo.lock','POWER.md'])}
                 | {root/'dross/Cargo.lock', root/'dross/Cargo.toml', root/'dross/user/user.ld'})
manifest = {'head': subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),
            'source_hashes': {str(p.relative_to(root)): sha(p) for p in sources}, 'commands': [],
            'imported': imported, 'base_manifest_sha256': sha(base/'manifest.json'),
            'kernel_builds': 0, 'sdk_builds': 0, 'physical_power_calls': 0,
            'scope': 'actual native broker/powerd/clients with fixed SMC test peer; no physical acceptance'}


def save():
    (evidence/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')


def run(name, command, env=None):
    env = env or {}
    with (evidence/(name+'.log')).open('w') as log:
        result = subprocess.run(command,cwd=root/'dross',env={**os.environ,**env},stdout=log,stderr=subprocess.STDOUT)
    manifest['commands'].append({'name':name,'command':command,'environment':env,'status':result.returncode})
    save()
    print(name,result.returncode,flush=True)
    if result.returncode:
        print((evidence/(name+'.log')).read_text()[-16000:],flush=True)
        raise SystemExit(result.returncode)


common = ['--locked','--offline','--target-dir',str(work/'cargo')]
run('host', ['cargo','test',*common,'-p','powerd','--lib','--no-default-features'])
run('native', ['cargo','build',*common,'--release','--config','profile.release.debug=0','--target','aarch64-unknown-none','-p','powerd','-p','dross-serviced'])
run('rv64', ['cargo','check',*common,'--target','riscv64gc-unknown-none-elf','-p','powerd'])
run('x86', ['cargo','check',*common,'--target','x86_64-unknown-none','-p','powerd'])
statecheck = crate/'tools/statecheck/Cargo.toml'
run('statecheck-host', ['cargo','test',*common,'--manifest-path',str(statecheck),'--lib'])
run('statecheck-native', ['cargo','build',*common,'--manifest-path',str(statecheck),'--release','--target','aarch64-unknown-none','--features','native','--bin','power-statecheck'])
harness = work/'harness'
harness.mkdir(exist_ok=True)
(harness/'Cargo.toml').write_text(f'''[package]
name="power-provider-check"
version="0.1.0"
edition="2024"
autobins=false
[workspace]
[dependencies]
powerd={{path="{crate}",default-features=false}}
dross-rt={{path="{root/'dross/user/rt'}"}}
dross-abi={{path="{root/'dross/abi'}"}}
[[bin]]
name="power-provider-fixture"
path="{crate/'fixtures/provider_native.rs'}"
test=false
bench=false
[profile.release]
panic="abort"
debug=0
''')
(harness/'build.rs').write_text(f'''fn main(){{println!("cargo:rustc-link-arg-bins=-T{root/'dross/user/user.ld'}");}}''')
run('fixture-lock', ['cargo','generate-lockfile','--offline','--manifest-path',str(harness/'Cargo.toml')])
run('fixture-native', ['cargo','build',*common,'--manifest-path',str(harness/'Cargo.toml'),'--release','--target','aarch64-unknown-none'])
modules = {'init': inputs/'init'}
for name in ['powerd','serviced','power-statecheck','power-provider-fixture']:
    target = inputs/name
    run(name+'-module', ['python3',str(root/'dross/rv64/module.py'),str(work/'cargo/aarch64-unknown-none/release'/name),str(target)])
    modules[name] = target
conf = inputs/'init.conf'
conf.write_text('native-check power-provider-fixture 0 @module/powerd=module/powerd @module/serviced=module/serviced @module/power-provider-fixture=module/self @module/power-statecheck=module/statecheck\nreboot\n')
(evidence/'init.conf').write_text(conf.read_text())
sys.dont_write_bytecode = True
sys.path.insert(0,str(root/'dross/rv64'))
from pack import pack
bundle = inputs/'desktop.bundle'
pack(bundle,[*modules.items(),('init.conf',conf)],include_entropy=False)
manifest['artifacts'] = {str(p.relative_to(work)):{'sha256':sha(p),'bytes':p.stat().st_size} for p in inputs.iterdir() if p.is_file()}
manifest['sources_after_build'] = {str(p.relative_to(root)):sha(p) for p in sources}
manifest['changed_sources'] = [p for p,h in manifest['source_hashes'].items() if manifest['sources_after_build'][p]!=h]
command = ['qemu-system-aarch64','-machine','virt,gic-version=3','-accel','hvf','-cpu','host','-smp','8','-m','2G','-kernel',str(inputs/'kernel.Image'),'-initrd',str(bundle),'-nographic','-monitor','none','-no-reboot','-nic','none']
manifest['guest_command'] = command
save()
started = time.monotonic()
output = bytearray()
with subprocess.Popen(command,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as guest,(evidence/'serial.log').open('wb') as log:
    select = selectors.DefaultSelector()
    select.register(guest.stdout,selectors.EVENT_READ)
    try:
        while time.monotonic()-started < 40:
            if select.select(.1):
                chunk = os.read(guest.stdout.fileno(),65536)
                if chunk:
                    output.extend(chunk);log.write(chunk);log.flush()
                elif guest.poll() is not None: break
            if any(x in output for x in [b'panicked at',b'panic on cpu']):break
            if guest.poll() is not None:break
    finally:
        if guest.poll() is None:guest.terminate()
        try:status=guest.wait(timeout=3)
        except subprocess.TimeoutExpired:guest.kill();status=guest.wait()
        select.close()
text=output.decode(errors='replace')
markers=['committed standalone statecheck/direct-status two-generation compatibility PASS',
         'real Directory/powerd/two restricted app processes; concurrent independent replies and denied control/admin PASS',
         'exact client loss/correlation/type checks poison without replay PASS',
         'bad-peer isolation, explicit reconnect, bounded16 admission and slot reuse PASS',
         'delayed SMC cannot block clients; timeout and late reply stay unavailable without source retry PASS',
         'broker/app disconnect leaves owner/control retained; no sleep or hardware drain claim PASS',
         'multi-process provider acceptance PASS; fixed test source only']
checks={m:m in text for m in markers}
checks.update({'guest_exit0':status==0,'shutdown_success':'aarch64: shutdown (success)' in text,
               'no_panic':not any(x in text for x in ['panicked at','panic on cpu']),
               'source_inputs_stable':not manifest['changed_sources']})
result={'passed':all(checks.values()),'checks':checks,'status':status,'seconds':time.monotonic()-started,'physical_power_calls':0,'kernel_builds':0,'sdk_builds':0}
(evidence/'result.json').write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps(result,indent=2),flush=True)
raise SystemExit(0 if result['passed'] else 1)
