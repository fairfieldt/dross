#!/usr/bin/env python3
"""Source-stable native scratch/fsd artifacts; never packs or runs a phone."""
import argparse,pathlib,json,hashlib,subprocess,os,shlex,shutil,time
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--image',type=pathlib.Path,required=True);p.add_argument('--record',type=pathlib.Path,required=True);a=p.parse_args()
root=pathlib.Path(__file__).resolve().parents[4];out=a.out.resolve();record=a.record.resolve();image=a.image.resolve();fsd=root/'dross/user/fsd'
if out.exists()or record.exists():raise SystemExit('Fresh immutable capture required')
sha=lambda f:hashlib.sha256(f.read_bytes()).hexdigest()
def info(f):
 try:name=str(f.relative_to(root))
 except ValueError:name=str(f)
 return {'path':name,'bytes':f.stat().st_size,'sha256':sha(f)}
def deps(directory):
 result=set()
 for f in directory.rglob('*.d'):
  for line in f.read_text().replace('\\\n','').splitlines():
   if ': 'not in line or line.startswith('#'):continue
   for token in shlex.split(line.split(': ',1)[1]):
    path=pathlib.Path(token)
    if not path.is_absolute():path=(fsd if f.name.endswith('.source.d')else root/'dross')/path
    if path.is_file()and not path.resolve().is_relative_to(out):result.add(path.resolve())
 return result
zig_env=json.loads(subprocess.check_output(['zig','env'],text=True));zig=pathlib.Path(zig_env['zig_exe'])
possible=set()
for directory,dirs,names in os.walk(root):
 dirs[:]=[d for d in dirs if d not in ['target','.git','vendor','node_modules']]
 for name in names:
  f=pathlib.Path(directory)/name
  if f.suffix in ['.rs','.toml','.lock','.ld','.c','.h','.py']:possible.add(f.resolve())
possible.update(f.resolve()for f in (fsd/'vendor').rglob('*')if f.is_file()and f.suffix in ['.c','.h'])
possible.update(f.resolve()for f in pathlib.Path(zig_env['lib_dir']).rglob('*.h'))
possible.update(deps(root/'dross/target/phone-storage-scratch/native-check'))
possible.add(root/'dross/.cargo/config.toml');possible.add(zig.resolve());possible.add(image)
metadata={f for f in possible if f.name in ['Cargo.toml','Cargo.lock','config.toml']}
before={f:info(f)for f in possible};assert image.is_file()and image.stat().st_size==8388608
assert sha(image)=='6e68d6f228c497331f02ecc065a2726d2b4e3d8edd3b4c55f3d806efea594c17'
out.mkdir(parents=True);(out/'tools').mkdir();wrapper=out/'tools/zig'
wrapper.write_text('#!/usr/bin/env python3\nimport os,sys\na=sys.argv[1:]\nif a and a[0]=="cc" and "-c"in a and "-o"in a:\n o=a[a.index("-o")+1];a+=["-MD","-MF",o+".source.d"]\nos.execv('+repr(str(zig))+',['+repr(str(zig))+']+a)\n');wrapper.chmod(0o755)
env=dict(os.environ,PATH=str(out/'tools')+os.pathsep+os.environ['PATH'],CARGO_TARGET_DIR=str(out/'cargo'),CARGO_NET_OFFLINE='true',ZIG_GLOBAL_CACHE_DIR=str(out/'zig-global'),ZIG_LOCAL_CACHE_DIR=str(out/'zig-local'))
names={'provision':'ufsd-sdm845-scratch-provision','scratch':'ufsd-sdm845-scratch','filewrite':'ufsd-sdm845-scratch-file-check','fileverify':'ufsd-sdm845-scratch-file-verify'}
commands=[['cargo','build','--locked','--offline','--release','--target','aarch64-unknown-none','-p','ufsd','--features','native']+sum((['--bin',n]for n in names.values()),[]),['cargo','build','--locked','--offline','--release','--target','aarch64-unknown-none','-p','fsd']]
started=time.time_ns()
with(out/'build.log').open('w')as log:
 for cmd in commands:subprocess.run(cmd,cwd=root/'dross',env=env,stdout=log,stderr=subprocess.STDOUT,check=True)
names['fsd']='fsd'
for alias,name in names.items():
 binary=out/'cargo/aarch64-unknown-none/release'/name
 shutil.copyfile(binary,out/(alias+'-unstripped.elf'))
 subprocess.run(['python3',str(root/'dross/rv64/module.py'),str(binary),str(out/(alias+'.elf'))],check=True)
shutil.copyfile(image,out/'scratch.img')
grants='@resource/qcom-ufs-power=resource/qcom-ufs-power @resource/qcom-ufs-regs=resource/qcom-ufs-regs @resource/qcom-ufs-dma=resource/qcom-ufs-dma %qcom-ufs-dma-group=$qcom-ufs-dma-group %qcom-ufs-dma-granule=$qcom-ufs-dma-granule'
(out/'provision.conf').write_text('native-check provision 0 '+grants+' @module/scratchfs=filesystem\n')
for mode,client,writable in [('write','filewrite','1'),('verify','fileverify','0')]:
 (out/(mode+'.conf')).write_text('channel disk\nchannel files\nchannel fs-stop\nchannel ufs-stop\nnative scratch @disk=block @ufs-stop=stopped '+grants+'\nnative fsd @disk=block @files=files @fs-stop=service %writable='+writable+'\nnative-check '+client+' 0 @files=files @fs-stop=shutdown @ufs-stop=stopped\n')
linked=deps(out/'cargo');unknown=[info(f)for f in sorted(linked)if f not in before];changed=[info(f)for f in sorted(linked|metadata|{image})if f in before and info(f)!=before[f]]
artifacts={str(f.relative_to(out)):info(f)for f in out.iterdir()if f.is_file()}
d={'pass':not(unknown or changed),'started_ns':started,'finished_ns':time.time_ns(),'commands':commands,'rustc':subprocess.check_output(['rustc','-vV'],text=True),'zig':zig_env,'zig_exe':before[zig.resolve()],'C_depinfo_wrapper':info(wrapper),'C_flags_delta':'Only -MD/-MF dep-info side effects; actual fsd build.rs source/target/code-generation flags unchanged. Zig toolchain headers are prehashed actual dependencies.','linked':[before[f]for f in sorted(linked)if f in before],'metadata':[before[f]for f in sorted(metadata)],'unknown':unknown,'changed':changed,'artifacts':artifacts,'image_input':before[image],'scope':'User artifacts only; no kernel/sharedABI change or device operation. Root reviews destructive fixedinactiveodm_a policy before ANY media write and fresh-packs against qualified kernel/init/DTB with finite watchdog.','modules':{'provision':['provision.elf','scratch.img as scratchfs'],'write':['scratch.elf','fsd.elf','filewrite.elf'],'verify':['scratch.elf','fsd.elf','fileverify.elf']},'lifecycle':'File checker requires fsd op19 clean-unmount reply THEN private soleUFS owner known-empty-list stop reply before success. Verify fsd mount is read-only/no replay; ordinary PhoneDisk unchanged.'}
record.write_text(json.dumps(d,indent=2)+'\n');print(json.dumps({'pass':d['pass'],'linked_inputs':len(linked),'unknown':len(unknown),'changed':len(changed),'artifacts':artifacts},indent=2))
if unknown or changed:raise SystemExit('Refuse unstable/unknown source capture')
