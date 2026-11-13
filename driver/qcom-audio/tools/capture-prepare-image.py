#!/usr/bin/env python3
"""Build a source-stable fixed cold PAS1 initialization-only image. Never runs a phone command."""
import argparse,hashlib,json,os,pathlib,shlex,shutil,subprocess,time
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--record',type=pathlib.Path,required=True);a=p.parse_args()
root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();record=a.record.resolve()
if out.exists() or record.exists():raise SystemExit('Capture output/record must be fresh; never replace a consumed artifact')
sha=lambda f:hashlib.sha256(f.read_bytes()).hexdigest()

def dependencies(directory):
 result=set()
 for path in directory.rglob('*.d'):
  for line in path.read_text().replace('\\\n','').splitlines():
   if ': 'not in line or line.startswith('#'):continue
   for token in shlex.split(line.split(': ',1)[1]):
    f=pathlib.Path(token)
    if not f.is_absolute():f=root/'dross'/f
    if f.is_file():result.add(f.resolve())
 return result

def source_file(f):
 return not any(f.is_relative_to(root/directory) for directory in ['dross/target','driver/target'])

def described(f):
 try:name=str(f.relative_to(root))
 except ValueError:name=str(f)
 return {'path':name,'bytes':f.stat().st_size,'sha256':sha(f)}

# Capture all possible local source inputs before compilation, then select only
# actual dep-info paths. Registry inputs already compiled by qualification are
# included before this fresh build; newly discovered unknown inputs refuse.
possible=set()
for base in [root/'dross',root/'driver']:
 for directory,dirs,names in os.walk(base):
  dirs[:]=[d for d in dirs if d not in ['target','.git','node_modules','vendor']]
  for name in names:
   f=pathlib.Path(directory)/name
   if f.suffix in ['.rs','.S','.s','.ld','.toml','.lock','.py','.c','.h','.json','.txt','.conf']:
    possible.add(f.resolve())
for qualified in [root/'dross/target/phone-graphics/audio/cold-native/cargo',root/'dross/target/phone-graphics/audio/cold-checker',root/'dross/target/phone-graphics/audio/stop-capture4/cargo']:
 possible.update(f for f in dependencies(qualified)if source_file(f))
metadata=set()
for f in list(possible):
 for directory in f.parents:
  cargo=directory/'Cargo.toml'
  if cargo.is_file():metadata.add(cargo.resolve());break
for f in [root/'dross/Cargo.lock',root/'driver/Cargo.lock',root/'dross/.cargo/config.toml',root/'.cargo/config.toml',pathlib.Path.home()/'.cargo/config.toml']:
 if f.is_file():metadata.add(f.resolve())
build_helpers={root/p for p in ['dross/phone/build_enchilada.py','dross/phone/enchilada_dtb.py','dross/phone/fdt.py','dross/phone/mkboot.py','dross/phone/abl_sim.py','dross/aarch64/image.py','dross/rv64/module.py','dross/rv64/pack.py']}
metadata.update(build_helpers);metadata.add(pathlib.Path(__file__).resolve());possible.update(metadata)
before={f:described(f)for f in possible}
inputs={'stock':root/'dross/target/phone-bringup/stock-boot/appended-02.dtb','mainline':root/'dross/target/phone-bringup/enchilada.dtb','module':root/'dross/target/phone-graphics/audio/phone-adsp-initcheck.elf','config':root/'dross/target/phone-graphics/audio/adsp-initcheck.conf','metadata':root/'dross/target/phone-graphics/audio/cold-input/adsp.mdt'}
# Init take_ends resolves @SOURCE=DESTINATION; a wrong alias otherwise silently
# omits the metadata handle before the checker can admit the fixed call.
config_text=inputs['config'].read_text()
if '@module/adsp-mdt=mdt' not in config_text or '@mdt=module/adsp-mdt' in config_text:
 raise SystemExit('Use @module/adsp-mdt=mdt so init forwards the immutable module as mdt')
input_before={k:described(f)for k,f in inputs.items()};out.mkdir(parents=True)
for key,name in [('stock','stock-input.dtb'),('mainline','mainline-input.dtb'),('module','phone-adsp-initcheck.elf'),('config','cold-input.conf'),('metadata','adsp.mdt')]:shutil.copyfile(inputs[key],out/name)
command=['python3','phone/build_enchilada.py','--stock-dtb',str(out/'stock-input.dtb'),'--mainline-dtb',str(out/'mainline-input.dtb'),'--out',str(out),'--config',str(out/'cold-input.conf'),'--module','phone-adsp-initcheck='+str(out/'phone-adsp-initcheck.elf'),'--module','adsp-mdt='+str(out/'adsp.mdt'),'--probe-watchdog']
env=dict(os.environ,CARGO_NET_OFFLINE='true');started=time.time_ns()
with (out/'build.log').open('w')as log:result=subprocess.run(command,cwd=root/'dross',env=env,stdout=log,stderr=subprocess.STDOUT)
if result.returncode:raise SystemExit(f'Build failed; preserve {out}/build.log for diagnosis')
shutil.copyfile(out/'cargo/aarch64-unknown-none-softfloat/release/dross',out/'kernel.elf')
graphs={};unknown=[];changed=[]
for kind,directory in [('kernel',out/'cargo/aarch64-unknown-none-softfloat'),('init',out/'cargo/aarch64-unknown-none'),('build',out/'cargo/release')]:
 rows=[]
 for f in sorted(dependencies(directory)):
  if not source_file(f):continue
  row=described(f);rows.append(row)
  if f not in before:unknown.append(row)
  elif row!=before[f]:changed.append(row)
 graphs[kind]=rows
for f in sorted(metadata):
 if described(f)!=before[f]:changed.append(described(f))
for key,f in inputs.items():
 if described(f)!=input_before[key]:changed.append(described(f))
artifacts={n:described(out/n)for n in ['kernel.elf','dross.Image','init.elf','dross-enchilada.dtb','init.conf','phone-adsp-initcheck.elf','native.bundle','dross-enchilada.img','stock-input.dtb','mainline-input.dtb','cold-input.conf','adsp.mdt','build.log']}
data={'pass_all_linked_inputs_unchanged':not(unknown or changed),'started_ns':started,'finished_ns':time.time_ns(),'source_state':'Fixed128 initialization-only source may be uncommitted; exact linked hashes are authoritative, not the base commit. Source includes126/127 but this config calls only120+128 and supplies only exact immutable MDT, no DSP LOAD/Auth/SMEM/IRQ/START inputs.','base_commit':subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),'command':command,'cwd':'dross','tool_sha256':sha(pathlib.Path(__file__)),'toolchain':subprocess.check_output(['rustc','-vV'],text=True),'cargo':subprocess.check_output(['cargo','-V'],text=True).strip(),'graphs':graphs,'metadata':[before[f]for f in sorted(metadata)],'input_artifacts':input_before,'unknown_source_inputs':unknown,'changed_source_inputs':changed,'artifacts':artifacts,'embedded_init':'Exact own init.elf above is the DROSS_A64_INIT dependency in the kernel graph; generated target inputs are artifacts, not claimed source.','scope':'Fresh kernel/init/rawImage/DTB/module/config/bundle; build script includes ABL simulator check; no phone commands. Registry source is checksum-pinned by Cargo.lock and hashed here; standard library identity is pinned by rustc version.'}
record.parent.mkdir(parents=True,exist_ok=True);record.write_text(json.dumps(data,indent=2)+'\n')
print(json.dumps({'record':str(record),'pass':data['pass_all_linked_inputs_unchanged'],'graph_counts':{k:len(v)for k,v in graphs.items()},'unknown':len(unknown),'changed':len(changed),'kernel':artifacts['kernel.elf'],'rawImage':artifacts['dross.Image']},indent=2))
if unknown or changed:raise SystemExit('Source proof refused: preserve diagnostic receipt/artifacts; do not pack')
