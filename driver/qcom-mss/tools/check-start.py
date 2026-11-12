#!/usr/bin/env python3
"""Execute the actual syscall boundary and build the registered native checker."""
import argparse,hashlib,json,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
macro=(root/'dross/kernel/src/object.rs').read_text().split('macro_rules! get_obj {',1)[1].split('pub(crate) use get_obj;',1)[0]
(out/'Cargo.toml').write_text('[package]\nname="mss-start-boundary"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\ndross-abi={path='+json.dumps(str(root/'dross/abi'))+'}\n[lib]\npath="lib.rs"\n')
source=r'''#![allow(dead_code)]
extern crate alloc;
#[macro_export]macro_rules! println{($($a:tt)*)=>{{let _=core::hint::black_box(format_args!($($a)*));}}}
use alloc::sync::Arc;
use dross_abi::{Error,rights};
mod resource{#[derive(Clone,Copy,PartialEq)]pub enum Kind{MssStart,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
mod memory{pub struct Memory{pub immutable:bool,pub writable:bool}impl Memory{pub fn is_immutable(&self)->bool{self.immutable}pub fn writable(&self)->bool{self.writable}}}
mod object{
 use super::*;
 #[derive(Clone)]pub enum Object{Resource(Arc<resource::Resource>),Memory(Arc<memory::Memory>),Other}
 pub struct Entry{pub object:Object,pub rights:u32}
 pub struct Handles(pub alloc::vec::Vec<Entry>);
 impl Handles{pub fn get(&self,h:u32)->Result<&Entry,Error>{if h==0{return Err(Error::BadHandle)}self.0.get(h as usize-1).ok_or(Error::BadHandle)}}
'''
source+='macro_rules! get_obj {'+macro+'pub(crate) use get_obj;\n}\n'
source+='mod process{pub struct Process{pub handles:spin::Mutex<super::object::Handles>}}\n'
source+='#[path='+json.dumps(str(root/'dross/kernel/src/syscall/mss.rs'))+'] mod mss;\n'
source+=r'''
#[cfg(test)]mod tests{
 use super::*;use object::{Entry,Object};use resource::{Kind,Resource};use memory::Memory;
 fn fixture()->Arc<process::Process>{Arc::new(process::Process{handles:spin::Mutex::new(object::Handles(alloc::vec![
  Entry{object:Object::Resource(Arc::new(Resource{kind:Kind::MssStart,base:1,size:1})),rights:rights::WRITE},
  Entry{object:Object::Memory(Arc::new(Memory{immutable:true,writable:false})),rights:rights::READ},
  Entry{object:Object::Memory(Arc::new(Memory{immutable:true,writable:false})),rights:rights::READ}]))})}
 fn run(p:&Arc<process::Process>,args:[u64;6])->(Result<u64,Error>,usize){let calls=core::cell::Cell::new(0);let result=mss::start(p,args,|actual,a,m,b|{
  assert!(Arc::ptr_eq(actual,p));assert_eq!((a.base,a.size),(1,1));assert!(m.is_immutable()&&!m.writable()&&b.is_immutable()&&!b.writable());
  // Callback must run without the handle table lock held.
  assert!(p.handles.try_lock().is_some());calls.set(calls.get()+1);Ok(())});(result,calls.get())}
 #[test]fn exact_status_only_success_calls_once_after_unlock(){assert_eq!(run(&fixture(),[1,2,3,0,0,0]),(Ok(0),1));}
 #[test]fn reserved_and_widened_handle_operands_never_call_backend(){
  for index in 3..6{let mut a=[1,2,3,0,0,0];a[index]=1;assert_eq!(run(&fixture(),a),(Err(Error::InvalidArgs),0));}
  for index in 0..3{for bad in [0,4,u32::MAX as u64+1,u64::MAX]{let mut a=[1,2,3,0,0,0];a[index]=bad;assert_eq!(run(&fixture(),a),(Err(Error::BadHandle),0));}}
 }
 #[test]fn exact_resource_and_write_rights_are_required(){
  for (kind,base,size,error) in [(Kind::Other,1,1,Error::WrongType),(Kind::MssStart,0,1,Error::AccessDenied),(Kind::MssStart,1,2,Error::AccessDenied),(Kind::MssStart,2,1,Error::AccessDenied)]{
   let p=fixture();p.handles.lock().0[0].object=Object::Resource(Arc::new(Resource{kind,base,size}));assert_eq!(run(&p,[1,2,3,0,0,0]),(Err(error),0));
  }
  let p=fixture();p.handles.lock().0[0].rights=rights::READ;assert_eq!(run(&p,[1,2,3,0,0,0]),(Err(Error::AccessDenied),0));
  let p=fixture();p.handles.lock().0[0].object=Object::Other;assert_eq!(run(&p,[1,2,3,0,0,0]),(Err(Error::WrongType),0));
 }
 #[test]fn both_firmware_operands_require_immutable_read_without_write(){
  for index in 1..3{
   for (r,immutable,writable) in [(0,true,false),(rights::READ|rights::WRITE,true,false),(rights::READ,false,false),(rights::READ,true,true)]{
    let p=fixture();p.handles.lock().0[index]=Entry{object:Object::Memory(Arc::new(Memory{immutable,writable})),rights:r};
    assert_eq!(run(&p,[1,2,3,0,0,0]),(Err(Error::AccessDenied),0));
   }
   let p=fixture();p.handles.lock().0[index].object=Object::Other;assert_eq!(run(&p,[1,2,3,0,0,0]),(Err(Error::WrongType),0));
  }
 }
 #[test]fn backend_failure_never_becomes_success_or_output_handle(){let p=fixture();assert_eq!(mss::start(&p,[1,2,3,0,0,0],|_,_,_,_|Err(Error::TimedOut)),Err(Error::TimedOut));}
}
'''
(out/'lib.rs').write_text(source)
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,cwd=root)
# Build the actual integrated runtime/ABI and registered checker. No copied
# production source, synthetic provider, alternate ABI or activation is used.
subprocess.run(['cargo','build','--locked','--release','-p','qcom-platform','--features','native',
 '--bin','qcom-mss-start-check','--target','aarch64-unknown-none','--target-dir',str(out/'native-cargo')],check=True,cwd=root/'dross')
manifest={'actual_source_boundary':str(root/'dross/kernel/src/syscall/mss.rs'),
 'boundary_sha256':hashlib.sha256((root/'dross/kernel/src/syscall/mss.rs').read_bytes()).hexdigest(),
 'validation':'5 boundary tests, exact get_obj source macro; actual integrated ABI/runtime+native checker AArch64 build',
 'scope':'Object/handle table are instrumented models; registered native checker built without source copies; zero hardware calls.'}
print(json.dumps(manifest,indent=2));(out/'manifest.json').write_text(json.dumps(manifest,indent=2)+'\n')
