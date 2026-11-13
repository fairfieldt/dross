#!/usr/bin/env python3
"""Capture native touch/CPU supervisor/compositor. No handset operation."""
import argparse, hashlib, json, os, shlex, subprocess, sys
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--sdk-root',type=Path,required=True);p.add_argument('--build-record',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--record',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];dross=root/'dross';sdk=a.sdk_root.resolve();out=a.out.resolve();record=a.record.resolve()
if out.exists() or record.exists(): raise SystemExit('Fresh capture paths required')
sha=lambda f:hashlib.sha256(f.read_bytes()).hexdigest()
def info(f):
    try: name=str(f.relative_to(root))
    except ValueError: name=str(f)
    return {'path':name,'sha256':sha(f),'bytes':f.stat().st_size}
files=set()
for directory,dirs,names in os.walk(root):
    dirs[:]=[n for n in dirs if n not in ['target','.git','node_modules','vendor']]
    for n in names:
        f=Path(directory)/n
        if f.suffix in ['.rs','.toml','.lock','.ld','.c','.h','.py','.map']:files.add(f.resolve())
prior=Path('/Users/fairfieldt/dev/dross/results/oneplus-6/port-20261111/graphics/windowipc1-native-acceptance.json')
for n in json.loads(prior.read_text())['source_sha256']:
    f=Path(n);f=f if f.is_absolute() else root/f
    if f.is_file():files.add(f.resolve())
files.update(f.resolve() for f in (sdk/'sdk/rust/library').rglob('*') if f.is_file())
# Native-turnip's actual plan validates these against the separately completed
# archive record, including thin members and aggregate driver object equality.
# They are build artifacts, not previously unseen Rust source.
for directory in ['build-turnip','cxx','native-io','stage/usr/lib','runtime']:
    for suffix in ['*.a','*.o']:
        files.update(f.resolve() for f in (sdk/directory).rglob(suffix) if f.is_file())
files.update([a.build_record.resolve(),sdk/'turnip-symbols.map',sdk/'sdk/aarch64-unknown-dross.json'])
# Actual host model dep-info supplies additional registry inputs before build.
for dep in (dross/'target/phone-touch-ipc').rglob('*.d'):
    for line in dep.read_text().replace('\\\n','').splitlines():
        if ': ' not in line or line.startswith('#'):continue
        for n in shlex.split(line.split(': ',1)[1]):
            f=Path(n);f=f if f.is_absolute() else dross/f
            if f.is_file() and not f.resolve().is_relative_to(dross/'target'):files.add(f.resolve())
before={f:info(f) for f in files};out.mkdir(parents=True)
env=dict(os.environ,RUSTC_BOOTSTRAP='1',__CARGO_TESTS_ONLY_SRC_ROOT=str(sdk/'sdk/rust/library'),RUSTFLAGS='-C link-arg=-T'+str(dross/'user/user.ld'),DROSS_TURNIP_ROOT=str(sdk),DROSS_TURNIP_RECORD=str(a.build_record.resolve()))
target=sdk/'sdk/aarch64-unknown-dross.json'
commands=[('worker',['cargo','build','--locked','--offline','--release','-p','qcom-platform','--features','native','--bin','qcom-touchd','--target','aarch64-unknown-none','--target-dir',str(out/'worker')]),('controller',['cargo','build','--locked','--offline','--release','--manifest-path',str(dross/'phone/windowcheck/Cargo.toml'),'--target',str(target),'-Zjson-target-spec','-Zbuild-std=std,panic_abort','-Zbuild-std-features=compiler-builtins-mem','--target-dir',str(out/'controller')]),('gpu',['cargo','build','--locked','--offline','--release','--manifest-path',str(dross/'desktop/Cargo.toml'),'-p','oscar-desktop-gpu','--no-default-features','--features','turnip','--bin','oscar-windowd-gpu','--target',str(target),'-Zjson-target-spec','-Zbuild-std=std,panic_abort','-Zbuild-std-features=compiler-builtins-mem','--target-dir',str(out/'gpu')])]
for name,cmd in commands:
    with (out/(name+'.log')).open('w') as log:subprocess.run(cmd,cwd=dross,env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
linked=set()
for dep in out.rglob('*.d'):
    for line in dep.read_text().replace('\\\n','').splitlines():
        if ': ' not in line or line.startswith('#'):continue
        for n in shlex.split(line.split(': ',1)[1]):
            f=Path(n);f=f if f.is_absolute() else dross/f
            if f.is_file() and not f.resolve().is_relative_to(out):linked.add(f.resolve())
# crates.io sources are pinned by the Cargo.lock checksums recorded under metadata.
registry=Path(os.environ.get('CARGO_HOME',Path.home()/'.cargo')).resolve()/'registry'
unknown=[info(f) for f in sorted(linked) if f not in before and not f.is_relative_to(registry)]
changed=[info(f) for f in sorted(linked) if f in before and info(f)!=before[f]]
for name,binary in [('touchd',out/'worker/aarch64-unknown-none/release/qcom-touchd'),('controller',out/'controller/aarch64-unknown-dross/release/phone-windowcheck'),('windowd',out/'gpu/aarch64-unknown-dross/release/oscar-windowd-gpu')]:
    subprocess.run([sys.executable,str(dross/'rv64/module.py'),str(binary),str(out/(name+'.elf'))],check=True)
r={'pass':not(unknown or changed),'commands':commands,'env':{n:env[n] for n in ['RUSTC_BOOTSTRAP','__CARGO_TESTS_ONLY_SRC_ROOT','RUSTFLAGS','DROSS_TURNIP_ROOT','DROSS_TURNIP_RECORD']},'source_commit':subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),'linked':[before[f] for f in sorted(linked) if f in before],'metadata':[before[f] for f in sorted(files) if f.name in ['Cargo.toml','Cargo.lock','config.toml','aarch64-unknown-dross.json']],'tool':before[Path(__file__).resolve()],'unknown':unknown,'changed':changed,'artifacts':{n:info(out/n) for n in ['touchd.elf','controller.elf','windowd.elf','worker.log','controller.log','gpu.log']},'archive_qualification':info(a.build_record.resolve()),'scope':'Source/native build only. GPU archive validated by actual native-turnip plan; no physical hardware claim.'}
record.write_text(json.dumps(r,indent=2)+'\n');print(json.dumps({'pass':r['pass'],'linked':len(linked),'unknown':len(unknown),'changed':len(changed),'artifacts':r['artifacts']}))
if unknown or changed:raise SystemExit('Refuse source-drift/unknown inputs')
