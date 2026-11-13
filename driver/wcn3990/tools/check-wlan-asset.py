#!/usr/bin/env python3
"""Test actual immutable OEM bytes, padding and read bounds; no live source edits."""
import argparse,json,subprocess,hashlib,os
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--asset',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
asset=a.asset.resolve();b=asset.read_bytes();assert len(b)==3035876 and hashlib.sha256(b).hexdigest() in ('6c1490cd0af190f61622ffba6a74060fb81b7dafbe022d87e0fc3bb30a506265','0f81800262f534dc9ef7e9d28232ce3e9619d8424f8e4747d818cabbe03dc63a')
(out/'Cargo.toml').write_text('[package]\nname="wlan-asset-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nprotocol={package="wcn3990",path='+json.dumps(str(root/'driver/wcn3990'))+'}\nsha2={version="=0.10.9",default-features=false}\ndross-abi={path='+json.dumps(str(root/'dross/abi'))+'}\n[lib]\npath="lib.rs"\n')
# The crate's own wlan_asset, not a #[path] copy: the kernel module's board data takes the crate's ImmutableSource,
# and a second copy of the trait is a different trait (E0277 on main at 28a9d7cb).
s='#![no_std]\nextern crate alloc;\nextern crate self as wcn3990;pub use protocol::*;\n'
s+=r'''
#[cfg(test)]extern crate std;
#[cfg(test)]mod tests{
 use super::*;use wlan_asset::*;use alloc::{vec::Vec,sync::Arc};use core::sync::atomic::{AtomicUsize,Ordering::*};
 struct Input{bytes:Vec<u8>,reads:Arc<AtomicUsize>,drops:Arc<AtomicUsize>}
 unsafe impl ImmutableSource for Input{
  fn len(&self)->u64{self.bytes.len()as u64}
  fn read(&self,o:u64,b:&mut[u8])->Result<()>{self.reads.fetch_add(1,AcqRel);let o=o as usize;if o+b.len()>self.bytes.len(){return Err(Error::Range)}b.copy_from_slice(&self.bytes[o..o+b.len()]);Ok(())}
 }
 impl Drop for Input{fn drop(&mut self){self.drops.fetch_add(1,AcqRel);}}
 fn fixture()->Vec<u8>{std::fs::read(std::env::var("OEM_WLANMDSP").unwrap()).unwrap()}
 fn input(bytes:Vec<u8>)->Input{Input{bytes,reads:Arc::new(AtomicUsize::new(0)),drops:Arc::new(AtomicUsize::new(0))}}
 #[test]fn exact_and_zero_page_padded_oem_input_are_verified_without_source_switch(){
  for padded in [false,true]{let mut b=fixture();if padded{b.resize(MODULE_BYTES as usize,0)}let src=input(b);let drops=src.drops.clone();let reads=src.reads.clone();let v=Verified::verify(src).unwrap();assert_eq!(v.len(),LOGICAL_BYTES);assert_eq!(reads.load(Acquire),(if padded{MODULE_BYTES}else{LOGICAL_BYTES}).div_ceil(1024)as usize);assert_eq!(drops.load(Acquire),0);let mut first=[0;7];v.read(0,&mut first).unwrap();assert_eq!(&first,b"\x7fELF\x01\x01\x01");let mut tail=[0;1];v.read(LOGICAL_BYTES-1,&mut tail).unwrap();assert!(v.read(LOGICAL_BYTES,&mut tail).is_err());assert!(v.read(u64::MAX,&mut tail).is_err());assert_eq!(drops.load(Acquire),0);drop(v);assert_eq!(drops.load(Acquire),1);}
 }
 #[test]fn wrong_size_digest_and_hidden_padding_never_produce_a_receipt(){
  let b=fixture();for n in [0,52,LOGICAL_BYTES as usize-1,LOGICAL_BYTES as usize+1,MODULE_BYTES as usize+4096]{let mut bad=b.clone();bad.resize(n,0);let src=input(bad);let reads=src.reads.clone();assert!(Verified::verify(src).is_err());assert_eq!(reads.load(Acquire),0);}
  let mut bad=b.clone();bad[0]^=1;assert!(matches!(Verified::verify(input(bad)),Err(Error::Correlation)));
  let mut padded=b;padded.resize(MODULE_BYTES as usize,0);padded[LOGICAL_BYTES as usize]=1;assert!(matches!(Verified::verify(input(padded)),Err(Error::Malformed)));
 }
}
'''
s+=r'''
pub mod memory{
 use alloc::{vec::Vec,sync::Arc};use core::sync::atomic::{AtomicUsize,Ordering::*};
 pub struct Memory{pub bytes:Vec<u8>,pub immutable:bool,pub write:bool,pub ram:bool,pub reads:Arc<AtomicUsize>}
 impl Memory{pub fn size(&self)->u64{self.bytes.len()as u64}pub fn is_immutable(&self)->bool{self.immutable}pub fn writable(&self)->bool{self.write}pub fn is_ram(&self)->bool{self.ram}pub fn read(&self,o:u64,b:&mut[u8])->Result<(),dross_abi::Error>{self.reads.fetch_add(1,AcqRel);let at=o as usize;b.copy_from_slice(self.bytes.get(at..at+b.len()).ok_or(dross_abi::Error::InvalidArgs)?);Ok(())}}
}
pub mod platform{
'''
s+='#[path='+json.dumps(str(root/'dross/kernel/src/platform/aarch64/qcom_wlan_asset.rs'))+']mod qcom_wlan_asset;\n'
s+=r'''
 #[cfg(test)]mod kernel_module_tests{
  use alloc::sync::Arc;use core::sync::atomic::{AtomicUsize,Ordering::*};use crate::memory::Memory;use super::qcom_wlan_asset;
  #[test]fn actual_memory_adapter_checks_metadata_before_reads_and_retains_exact_module(){
   let bytes=std::fs::read(std::env::var("OEM_WLANMDSP").unwrap()).unwrap();
   for(immutable,write,ram,size)in[(false,false,true,3035876),(true,true,true,3035876),(true,false,false,3035876),(true,false,true,4096)]{
    let mut b=bytes.clone();b.resize(size,0);let reads=Arc::new(AtomicUsize::new(0));let module=Arc::new(Memory{bytes:b,immutable,write,ram,reads:reads.clone()});assert!(qcom_wlan_asset::verify(module).is_err());assert_eq!(reads.load(Acquire),0);
   }
   let module=Arc::new(Memory{bytes,immutable:true,write:false,ram:true,reads:Arc::new(AtomicUsize::new(0))});let verified=qcom_wlan_asset::verify(module.clone()).unwrap();assert_eq!(Arc::strong_count(&module),2);let mut b=[0;4];verified.read(0,&mut b).unwrap();assert_eq!(&b,b"\x7fELF");assert!(verified.read(3035876,&mut b).is_err());drop(verified);assert_eq!(Arc::strong_count(&module),1);
  }
 }
}
'''
(out/'lib.rs').write_text(s);env=dict(os.environ);env['OEM_WLANMDSP']=str(asset)
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,env=env)
subprocess.run(['cargo','check','--manifest-path',str(out/'Cargo.toml'),'--target','aarch64-unknown-none-softfloat','--target-dir',str(out/'a64')],check=True)
print(json.dumps({'asset':str(asset),'logical_bytes':len(b),'padded_bytes':3039232,'padding':3356,'sha256':hashlib.sha256(b).hexdigest(),'validation':'3 actual-input/Memory-adapter custody/negative tests; actual no_std A64 softfloat source compile; SHA2=0.10.9 no std/asm','scope':'Actual private Memory adapter executes with instrumented Memory metadata/read boundaries; asset bytes are real public OEM input. No live transport/hardware claim.'},indent=2))
