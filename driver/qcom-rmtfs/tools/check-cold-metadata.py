#!/usr/bin/env python3
"""Test exact observed runtime board8/0 admission on derived metadata fixtures."""
import argparse,hashlib,json,subprocess,sys
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--dtb',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();r=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
path='dross/kernel/src/platform/aarch64/qcom_rmtfs.rs';old=subprocess.check_output(['git','-C',str(r),'show','125b5c17:'+path],text=True);new=(r/path).read_text()
def function(text,marker):
 start=text.index(marker);at=text.index('{',start);end=at+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
s='''#![allow(dead_code)]
#[macro_export]macro_rules! println{($($t:tt)*)=>{crate::LINES.lock().unwrap().push(format!($($t)*))};}
static LINES:std::sync::Mutex<Vec<String>>=std::sync::Mutex::new(Vec::new());
'''
for version,text in [('old',old),('new',new)]:
 s+='mod '+version+'{use core::sync::atomic::{AtomicBool,Ordering};use dross_abi::Error;static ADMITTED:AtomicBool=AtomicBool::new(false);\n'
 for marker in ['fn cells(']+(['fn admission_mask(','fn diagnostic_property(','pub(super) fn metadata_diagnostic(']if version=='new'else[])+['pub(super) fn register(']:s+=function(text,marker)+'\n'
 s+='pub fn run(b:&[u8])->(Result<(),Error>,bool){ADMITTED.store(false,Ordering::Release);let t=fdt::Fdt::new(b).unwrap();let result=register(&t);(result,ADMITTED.load(Ordering::Acquire))}\n'
 if version=='new':s+='pub fn diagnostic(b:&[u8]){metadata_diagnostic(&fdt::Fdt::new(b).unwrap())}\n'
 s+='}\n'
s+='''#[test]fn exact_predicates_and_bounded_metadata(){let root=std::path::PathBuf::from(std::env::var("META_CASES").unwrap());let specs=std::fs::read_to_string(root.join("cases.tsv")).unwrap();for row in specs.lines(){let fields:Vec<_>=row.split('\\t').collect();let p=root.join(fields[0]);let b=std::fs::read(&p).unwrap();for (result,expected) in [(old::run(&b),fields[1]),(new::run(&b),fields[2])]{let pass=expected=="1";assert_eq!(result,if pass{(Ok(()),true)}else{(Err(dross_abi::Error::NotSupported),false)},"{}",p.display());}LINES.lock().unwrap().clear();new::diagnostic(&b);let lines=LINES.lock().unwrap();assert!(lines.len()<=13);assert!(lines.iter().all(|l|l.len()<120));}assert_eq!(specs.lines().count(),CASE_COUNT);}
'''
(out/'lib.rs').write_text(s);(out/'Cargo.toml').write_text('[package]\nname="rmtfs-cold-metadata-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nfdt="0.1.5"\ndross-abi={path='+json.dumps(str(r/'dross/abi'))+'}\n[lib]\npath="lib.rs"\n')
sys.path.insert(0,str(r/'dross/phone'));import fdt
cases=out/'cases';cases.mkdir(exist_ok=True);source=a.dtb.read_bytes()
# Only board-id is changed from the retained preloader DTB. This is a typed
# runtime-board fixture, not a reconstruction of all ABL runtime properties.
variants=[('runtime-board8',None,None,None,False,True),('preloader-board0','/','qcom,board-id',bytes(8),True,False)]
for key in ['compatible','qcom,msm-id','qcom,board-id']:
 for label,value in [('missing',None),('empty',b''),('short',b'\0'*4),('wrong',b'\x55'*8),('extra',b'\0'*24),('long',b'\x55'*4096)]:variants.append((key+'-'+label,'/',key,value,False,False))
for key in ['compatible','reg']:
 for label,value in [('missing',None),('empty',b''),('short',b'\0'*4),('wrong',b'\x55'*8)]:variants.append(('ufs-'+key+'-'+label,'/soc/ufshc@1d84000',key,value,False,False))
variants.append(('root-multi','/','compatible',b'other\0qcom,sdm845\0',False,True));variants.append(('ufs-missing','missing',None,None,False,False))
for board in [(1,0),(7,0),(9,0),(8,1),(0,8),(0xffffffff,0),(0,0,8,0),(8,0,18801,41)]:
 variants.append(('board-'+('-'.join(map(str,board))),'/','qcom,board-id',b''.join(v.to_bytes(4,'big')for v in board),False,False))
# The unchanged source fixture itself must be exact preloader0/0.
assert fdt.parse(source).find('/').props['qcom,board-id']==bytes(8)
rows=[]
for name,path,key,value,old_ok,new_ok in variants:
 t=fdt.parse(source);t.find('/').set('qcom,board-id',b'\0\0\0\x08'+bytes(4))
 if path=='missing':n=t.find('/soc/ufshc@1d84000');t.find('/soc').children.remove(n)
 elif path:
  n=t.find(path)
  if value is None:n.props.pop(key,None)
  else:n.set(key,value)
 name=name.replace(',','-')+'.dtb';(cases/name).write_bytes(t.pack());rows.append(f'{name}\t{int(old_ok)}\t{int(new_ok)}')
(cases/'cases.tsv').write_text('\n'.join(rows)+'\n')
(out/'lib.rs').write_text(s.replace('CASE_COUNT',str(len(variants))))
import os
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],env=dict(os.environ,META_CASES=str(cases)),check=True)
print(json.dumps({'cases':len(variants),'fixture_scope':'Only runtime board8/0 is derived from cold-metadata-1; all other properties retain the input DTB; original board0/0 refuses','scope':__doc__,'baseline_commit':'125b5c17','baseline_sha256':hashlib.sha256(old.encode()).hexdigest(),'current_sha256':hashlib.sha256(new.encode()).hexdigest(),'dtb_sha256':hashlib.sha256(source).hexdigest()},indent=2))
