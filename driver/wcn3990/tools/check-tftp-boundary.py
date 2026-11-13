#!/usr/bin/env python3
"""Execute actual registered mandatory-input helper."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
helper=(root/'dross/kernel/src/syscall/wlfw.rs').read_text()
macro=(root/'dross/kernel/src/object.rs').read_text().split('macro_rules! get_obj {',1)[1].split('pub(crate) use get_obj;',1)[0]
(out/'Cargo.toml').write_text('[package]\nname="tftp123-boundary"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\ndross-abi={path='+json.dumps(str(root/'dross/abi'))+'}\n[lib]\npath="lib.rs"\n')
s=r'''extern crate alloc;use alloc::sync::Arc;use dross_abi::{Error,rights};
mod resource{#[derive(Clone,Copy,PartialEq)]pub enum Kind{WlfwDiscovery,Other}pub struct Resource{pub kind:Kind,pub base:u64,pub size:u64}}
mod memory{pub struct Memory{pub n:u64,pub immutable:bool,pub write:bool}impl Memory{pub fn size(&self)->u64{self.n}pub fn is_immutable(&self)->bool{self.immutable}pub fn writable(&self)->bool{self.write}}}
mod object{use super::*;#[derive(Clone)]pub enum Object{Resource(Arc<resource::Resource>),Memory(Arc<memory::Memory>),Other}pub struct Entry{pub object:Object,pub rights:u32}pub struct Handles(pub Vec<Entry>);impl Handles{pub fn get(&self,h:u32)->Result<&Entry,Error>{if h==0{return Err(Error::BadHandle)}self.0.get(h as usize-1).ok_or(Error::BadHandle)}}
'''
s+='macro_rules! get_obj {'+macro+'pub(crate) use get_obj;}\nmod process{pub struct Process{pub handles:spin::Mutex<super::object::Handles>}}\nmod wlfw{\n'+helper+'\n}\n'
s+=r'''
#[cfg(test)]mod tests{
 use super::*;use object::{Entry,Object};use resource::{Kind,Resource};use memory::Memory;
 fn fixture()->Arc<process::Process>{Arc::new(process::Process{handles:spin::Mutex::new(object::Handles(vec![Entry{object:Object::Resource(Arc::new(Resource{kind:Kind::WlfwDiscovery,base:1,size:1})),rights:rights::WRITE},Entry{object:Object::Memory(Arc::new(Memory{n:3039232,immutable:true,write:false})),rights:rights::READ}]))})}
 fn run(p:&Arc<process::Process>,args:[u64;6])->(Result<(),Error>,usize){let mut calls=0;let result=wlfw::inputs(p,args).map(|inputs|{assert!(p.handles.try_lock().is_some());assert!(inputs.authority.kind==Kind::WlfwDiscovery);let h=p.handles.lock();let Object::Memory(original)=&h.0[1].object else{panic!()};assert!(Arc::ptr_eq(original,&inputs.wlan));calls+=1;});(result,calls)}
 #[test]fn mandatory_exact_logical_or_zero_padding_extent_metadata(){for n in[3035876,3039232]{let p=fixture();p.handles.lock().0[1].object=Object::Memory(Arc::new(Memory{n,immutable:true,write:false}));assert_eq!(run(&p,[1,2,0,0,0,0]),(Ok(()),1));}for n in[0,52,3035875,3035877,3039231,3039233,3043328]{let p=fixture();p.handles.lock().0[1].object=Object::Memory(Arc::new(Memory{n,immutable:true,write:false}));assert_eq!(run(&p,[1,2,0,0,0,0]),(Err(Error::InvalidArgs),0));}}
 #[test]fn missing_widened_operands_and_reserved_words_never_reach_backend(){for i in 0..2{for bad in[0,3,u32::MAX as u64+1,u64::MAX]{let mut a=[1,2,0,0,0,0];a[i]=bad;assert_eq!(run(&fixture(),a),(Err(Error::BadHandle),0));}}for i in 2..6{let mut a=[1,2,0,0,0,0];a[i]=1;assert_eq!(run(&fixture(),a),(Err(Error::InvalidArgs),0));}}
 #[test]fn exact_authority_and_write_rights_are_required(){for(kind,base,size,error)in[(Kind::Other,1,1,Error::WrongType),(Kind::WlfwDiscovery,0,1,Error::AccessDenied),(Kind::WlfwDiscovery,1,2,Error::AccessDenied)]{let p=fixture();p.handles.lock().0[0].object=Object::Resource(Arc::new(Resource{kind,base,size}));assert_eq!(run(&p,[1,2,0,0,0,0]),(Err(error),0));}let p=fixture();p.handles.lock().0[0].rights=rights::READ;assert_eq!(run(&p,[1,2,0,0,0,0]),(Err(Error::AccessDenied),0));}
 #[test]fn immutable_read_no_write_input_precedes_all_effects(){for(r,immutable,write)in[(0,true,false),(rights::READ|rights::WRITE,true,false),(rights::READ,false,false),(rights::READ,true,true)]{let p=fixture();p.handles.lock().0[1]=Entry{object:Object::Memory(Arc::new(Memory{n:3039232,immutable,write})),rights:r};assert_eq!(run(&p,[1,2,0,0,0,0]),(Err(Error::AccessDenied),0));}let p=fixture();p.handles.lock().0[1].object=Object::Other;assert_eq!(run(&p,[1,2,0,0,0,0]),(Err(Error::WrongType),0));}
}
'''
(out/'lib.rs').write_text(s);subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True)
print(json.dumps({'helper_sha256':hashlib.sha256(helper.encode()).hexdigest(),'tests':4,'boundary':'Actual registered helper and actual get_obj macro execute; Process/handle entries/Memory metadata are instrumented. Actual SHA/Memory adapter and transport/receipt tests run separately. No physical operations.'},indent=2))
