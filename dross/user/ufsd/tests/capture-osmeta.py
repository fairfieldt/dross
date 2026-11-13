#!/usr/bin/env python3
"""Capture fixed LUN0 OS metadata checker only; never operates the phone."""
import argparse,hashlib,json,os,pathlib,shlex,subprocess,time
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--record',type=pathlib.Path,required=True);a=p.parse_args()
root=pathlib.Path(__file__).resolve().parents[4];out=a.out.resolve();record=a.record.resolve()
if out.exists()or record.exists():raise SystemExit('Fresh output/receipt required')
sha=lambda f:hashlib.sha256(f.read_bytes()).hexdigest()
def info(f):
 try:name=str(f.relative_to(root))
 except ValueError:name=str(f)
 return {'path':name,'bytes':f.stat().st_size,'sha256':sha(f)}
possible=set()
for directory,dirs,names in os.walk(root):
 dirs[:]=[d for d in dirs if d not in ['target','.git','vendor','node_modules']]
 for name in names:
  f=pathlib.Path(directory)/name
  if f.suffix in ['.rs','.toml','.lock','.ld']:possible.add(f.resolve())
# This accepted full native graph supplies known registry source before this
# standalone module build; unknown newly consumed dependencies refuse capture.
prior=pathlib.Path('/Users/fairfieldt/dev/dross/results/oneplus-6/port-20261111/touch/ownership/f01-raz-linked-capture-2.json')
for rows in json.loads(prior.read_text())['graphs'].values():
 for row in rows:
  f=pathlib.Path(row['path']);f=f if f.is_absolute()else root/f
  if f.is_file():possible.add(f.resolve())
possible.add(pathlib.Path(__file__).resolve());possible.add(root/'dross/rv64/module.py');possible.add(root/'dross/.cargo/config.toml')
metadata={f for f in possible if f.name in ['Cargo.toml','Cargo.lock','config.toml']}
before={f:info(f)for f in possible};out.mkdir(parents=True)
command=['cargo','build','--locked','--offline','--release','--target','aarch64-unknown-none','-p','ufsd','--features','native','--bin','ufsd-sdm845-os-inventory','--target-dir',str(out/'cargo')]
started=time.time_ns()
with(out/'build.log').open('w')as log:subprocess.run(command,cwd=root/'dross',stdout=log,stderr=subprocess.STDOUT,check=True)
linked=set()
for path in (out/'cargo').rglob('*.d'):
 for line in path.read_text().replace('\\\n','').splitlines():
  if ': 'not in line or line.startswith('#'):continue
  for token in shlex.split(line.split(': ',1)[1]):
   f=pathlib.Path(token);f=f if f.is_absolute()else root/'dross'/f
   if f.is_file()and not f.is_relative_to(out):linked.add(f.resolve())
unknown=[info(f)for f in sorted(linked)if f not in before]
changed=[info(f)for f in sorted(linked|metadata)if f in before and info(f)!=before[f]]
module=out/'osmeta.elf'
subprocess.run(['python3',str(root/'dross/rv64/module.py'),str(out/'cargo/aarch64-unknown-none/release/ufsd-sdm845-os-inventory'),str(module)],check=True)
conf=out/'init.conf';conf.write_text('native-check osmeta 0 @resource/qcom-ufs-power=resource/qcom-ufs-power @resource/qcom-ufs-regs=resource/qcom-ufs-regs @resource/qcom-ufs-dma=resource/qcom-ufs-dma %qcom-ufs-dma-group=$qcom-ufs-dma-group %qcom-ufs-dma-granule=$qcom-ufs-dma-granule\n')
d={'pass':not(unknown or changed),'command':command,'started_ns':started,'finished_ns':time.time_ns(),'rustc':subprocess.check_output(['rustc','-vV'],text=True),'linked':[before[f]for f in sorted(linked)if f in before],'metadata':[before[f]for f in sorted(metadata)],'tool':before[pathlib.Path(__file__).resolve()],'module_tool':before[root/'dross/rv64/module.py'],'unknown':unknown,'changed':changed,'artifacts':{n:info(out/n)for n in ['osmeta.elf','init.conf','build.log']},'scope':'Fixed LUN0 identity checker compiled only; INQUIRY/CAPACITY plus both GPT metadata copies and exact system_a/odm_a identity output. No payload, WRITE, cache command, generic LUN API or kernel change. Root alone packs/runs against immutable qualified UFS kernel/init/DTB; ABI/RT128 definitions may be present but unused.'}
record.write_text(json.dumps(d,indent=2)+'\n');print(json.dumps({'pass':d['pass'],'linked_inputs':len(linked),'unknown':len(unknown),'changed':len(changed),'artifacts':d['artifacts']},indent=2))
if unknown or changed:raise SystemExit('Refuse source-drift/unknown-input capture')
