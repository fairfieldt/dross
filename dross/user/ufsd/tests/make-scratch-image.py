#!/usr/bin/env python3
"""Reproducible disposable 8MiB journaled ext4 image; never opens a device."""
import argparse,pathlib,subprocess,json,hashlib,os,struct
p=argparse.ArgumentParser();p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--record',type=pathlib.Path,required=True);a=p.parse_args()
out=a.out.resolve();record=a.record.resolve()
if out.exists()or record.exists():raise SystemExit('Fresh directory and immutable record required')
out.mkdir(parents=True);sha=lambda f:hashlib.sha256(f.read_bytes()).hexdigest();sbin=pathlib.Path('/opt/homebrew/opt/e2fsprogs/sbin')
config=out/'mke2fs.conf';config.write_text('''[defaults]
base_features = sparse_super,large_file,filetype,resize_inode,dir_index,ext_attr
blocksize = 4096
inode_size = 256
inode_ratio = 4096
[fs_types]
ext4 = {
features = has_journal,extent,64bit,flex_bg,metadata_csum,dir_nlink,extra_isize
}
''')
env=dict(os.environ,MKE2FS_CONFIG=str(config),E2FSPROGS_FAKE_TIME='1794441600',LC_ALL='C')
commands=[]
for name in ['scratch.img','repeat.img']:
    args=[str(sbin/'mkfs.ext4'),'-q','-F','-t','ext4','-b','4096','-I','256','-N','2048','-m','0','-U','11111111-2222-3333-4444-555555555555','-L','DROSS_SCRATCH','-E','lazy_itable_init=0,lazy_journal_init=0,hash_seed=66666666-7777-8888-9999-aaaaaaaaaaaa',str(out/name),'8M'];commands.append(args);subprocess.run(args,env=env,check=True)
assert (out/'scratch.img').read_bytes()==(out/'repeat.img').read_bytes(),'Unproven reproducibility; do not provision'
image=out/'scratch.img';data=image.read_bytes();assert len(data)==8388608
sb=data[1024:2048];u32=lambda o:struct.unpack_from('<I',sb,o)[0]
assert u32(4)==2048 and u32(24)==2 and u32(92)&4
# Independent read-only check must leave the exact provisioned image unchanged.
digest=sha(image);args=[str(sbin/'e2fsck'),'-fn',str(image)];commands.append(args);subprocess.run(args,check=True,env=env);assert sha(image)==digest
d={'pass':True,'bit_identical_two_independent_mkfs_runs':True,'image':{'path':str(image),'bytes':len(data),'sha256':digest},'commands':commands,'environment':{k:env[k]for k in ['MKE2FS_CONFIG','E2FSPROGS_FAKE_TIME','LC_ALL']},'config':{'sha256':sha(config),'text':config.read_text()},'tools':{str(f):sha(f)for f in [sbin/'mkfs.ext4',sbin/'e2fsck']},'recipe_sha256':sha(pathlib.Path(__file__)),'features':{'compatible':u32(92),'incompatible':u32(96),'readonly_compatible':u32(100)},'sources':['https://android.googlesource.com/platform/external/e2fsprogs.git/+/51663e0d2aa2958b5ef590299b2018a2ae01d256','https://android.googlesource.com/platform/system/extras/+/master/ext4_utils/mkuserimg_mke2fs.py'],'scope':'Regular disposable images only. Exact immutable image hash is input policy; no phone operation.'}
record.write_text(json.dumps(d,indent=2)+'\n');(out/'repeat.img').unlink();print(json.dumps(d,indent=2))
