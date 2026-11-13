#!/usr/bin/env python3
"""Actual fsd C adapter on a disposable 8MiB/4KiB journaled image, never a phone."""
import argparse,pathlib,subprocess,json,hashlib,struct,os,shutil
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--record',type=pathlib.Path,required=True);p.add_argument('--image',type=pathlib.Path);a=p.parse_args()
root=pathlib.Path(__file__).resolve().parents[4];fsd=root/'dross/user/fsd';out=a.out.resolve();record=a.record.resolve()
if out.exists()or record.exists():raise SystemExit('Use fresh disposable output and evidence record')
out.mkdir(parents=True);sha=lambda f:hashlib.sha256(f.read_bytes()).hexdigest()
source=fsd/'tests/adapter-test.c';s=source.read_text()
changes=[('count*512','count*4096',1),('at*512','at*4096',2),('oscar_mount(512,st.st_size/512','oscar_mount(4096,st.st_size/4096',1),('oscar_remount(512,st.st_size/512','oscar_remount(4096,st.st_size/4096',1)]
for old,new,n in changes:
 assert s.count(old)==n,(old,s.count(old));s=s.replace(old,new)
test=out/'physical4k-adapter-test.c';test.write_text(s)
sources=sorted(f for f in (fsd/'vendor/lwext4/src').glob('*.c')if f.name not in ['ext4_mkfs.c','ext4_mbr.c','ext4.c'])+[fsd/'c/adapter.c',test]
inputs=sources[:-1]+[source,fsd/'vendor/lwext4/src/ext4.c']+list((fsd/'vendor/lwext4/include').rglob('*.h'))
before={str(f):sha(f)for f in inputs};commands=[]
def run(args):
 commands.append([str(v)for v in args]);subprocess.run(commands[-1],cwd=fsd,check=True)
run(['cc','-O2','-std=gnu11','-DCONFIG_USE_DEFAULT_CFG=1','-DCONFIG_HAVE_OWN_ERRNO=1','-DCONFIG_DEBUG_PRINTF=0','-DCONFIG_DEBUG_ASSERT=0','-DCONFIG_BLOCK_DEV_CACHE_SIZE=8192','-DCONFIG_MAX_TRUNCATE_SIZE=1048576','-I'+str(fsd/'vendor/lwext4/include'),*sources,'-o',out/'adapter-test'])
sbin=pathlib.Path('/opt/homebrew/opt/e2fsprogs/sbin');image=out/'scratch-8m.img'
if a.image:
 assert a.image.is_file()and a.image.stat().st_size==8388608
 before[str(a.image.resolve())]=sha(a.image);shutil.copyfile(a.image,image)
else:run([sbin/'mkfs.ext4','-q','-F','-b','4096','-O','^orphan_file,^metadata_csum_seed','-E','lazy_itable_init=0,lazy_journal_init=0','-U','11111111-2222-3333-4444-555555555555','-L','DROSS_SCRATCH',image,'8M'])
data=image.read_bytes();assert len(data)==8*1024*1024
sb=data[1024:2048];u32=lambda o:struct.unpack_from('<I',sb,o)[0]
features={'compatible':u32(92),'incompatible':u32(96),'readonly_compatible':u32(100)}
assert features['compatible']&4 and u32(24)==2 and u32(4)==2048
initial=sha(image)
run([out/'adapter-test',image,'write']);run([out/'adapter-test',image,'verify']);run([sbin/'e2fsck','-fn',image]);run([out/'adapter-test',image,'readonly'])
assert all(sha(pathlib.Path(f))==h for f,h in before.items())
d={'pass':True,'commands':commands,'actual_source_sha256':before,'harness_physical_block_changes':changes,'generated_harness_sha256':sha(test),'mkfs_version':subprocess.run([sbin/'mkfs.ext4','-V'],capture_output=True,text=True).stderr.strip(),'fs_bytes':len(data),'fs_blocks':u32(4),'block_bytes':4096,'features':features,'initial_image_sha256':initial,'scope':'Actual untouched fsd adapter/lwext4, existing write/verify/readonly harness with explicit physical4KiB geometry. Creates/writes1.2MB/fsync/renames/unmounts then fresh process verifies; independent e2fsck clean. Host disposable file only; no native media/power-cut claim. Image hash pins this build, not a claimed bit-identical rebuild.','retire':'Generated image/C/executable disposable after parent consumes profile evidence; keep this source/commands/logs/hashes.'}
record.write_text(json.dumps(d,indent=2)+'\n');print(json.dumps({k:d[k]for k in ['pass','fs_bytes','fs_blocks','block_bytes','features','scope']},indent=2))
