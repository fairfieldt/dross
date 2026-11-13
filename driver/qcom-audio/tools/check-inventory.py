#!/usr/bin/env python3
"""Actual kernel read-only capture/lock/access/publication paths on CPU models.

MMIO, physical page-table walks and hardware watchdogs are not executed.
Generated harness/build/fixtures belong in the explicitly supplied task target.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--dtb', type=Path, required=True, help='Actual adapted current-FDT fixture with explicit no-map reservations')
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
kernel = root / 'dross/kernel/src'
def function(text, name):
    m = re.search(r'(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?fn\s+' + re.escape(name) + r'\b[^\{]*\{', text)
    if not m: raise ValueError(name)
    end, depth = m.end(), 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]
dependencies = {'dross-abi': root / 'dross/abi', 'qcom-platform': root / 'dross/user/qcom-platform',
                'qcom-mss': root / 'driver/qcom-mss', 'wcn3990': root / 'driver/wcn3990'}
manifest = '[package]\nname="adsp-inventory-models"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="0.1.5"\n'
manifest += ''.join(f'{name}={{path={json.dumps(str(path))},default-features=false}}\n' for name, path in dependencies.items())
(out / 'Cargo.toml').write_text(manifest)
source = r'''
#![allow(dead_code)]
extern crate alloc;
pub mod time {
 static CLOCK: core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
 pub fn now_ns()->u64 {CLOCK.fetch_add(100_000,core::sync::atomic::Ordering::AcqRel)}
}
pub mod mem {pub fn map_mmio(_:u64,_:u64)->u64 {panic!("physical MMIO prohibited")}}
pub mod paging {
 pub const DEVICE_MAP:u64=0xffff808000000000;
 pub mod smem_readonly {
  pub struct Mapping(u64);
  impl Mapping {pub fn base(&self)->u64{self.0}pub unsafe fn fixture(base:u64)->Self{Self(base)}}
 }
}
'''
for module, name in [('qcom_adsp_inventory_model', 'qcom_adsp_inventory_model.rs'), ('qcom_mss_smem', 'qcom_mss_smem.rs')]:
    source += f'#[path={json.dumps(str(kernel / "platform/aarch64" / name))}]\nmod {module};\n'
syscall = (kernel / 'syscall.rs').read_text()
publication = function(syscall, 'one_guarded')
source += r'''
mod adsp_publication {
 use alloc::sync::Arc;
 use dross_abi::Error;
 type R=Result<u64,Error>;
 struct Entry;
 struct Handles {reserved:bool,published:bool}
 impl Handles {
  fn reserved(&self,id:u32,token:u64)->bool {self.reserved&&id==1&&token==9}
  fn finish_transfer(&mut self,id:u32,token:u64,entry:Option<Entry>)->Option<Entry>{assert!(self.reserved(id,token));self.reserved=false;self.published=entry.is_some();None}
  fn remove(&mut self,id:u32)->Result<Entry,Error>{assert_eq!(id,1);assert!(self.published);self.published=false;Ok(Entry)}
 }
 struct Process {handles:spin::Mutex<Handles>}
 struct IncomingHandles {process:Arc<Process>,ids:[u32;1],token:u64}
 impl IncomingHandles {
'''+publication+r'''
 }
 #[test] fn adsp_publication_is_unobservable_until_healthy_or_rolled_back() {
  for success in [false,true] {
   let p=Arc::new(Process{handles:spin::Mutex::new(Handles{reserved:true,published:false})});
   let mut incoming=IncomingHandles{process:p.clone(),ids:[1],token:9};
   let result=incoming.one_guarded(Entry,||{assert!(p.handles.try_lock().is_none(),"must hold handle table across guard completion");if success{Ok(())}else{Err(Error::TimedOut)}});
   assert_eq!(result,if success{Ok(1)}else{Err(Error::TimedOut)});
   assert_eq!(p.handles.lock().published,success);assert_eq!(incoming.ids,[0]);
  }
  let p=Arc::new(Process{handles:spin::Mutex::new(Handles{reserved:false,published:false})});
  let mut incoming=IncomingHandles{process:p,ids:[1],token:9};
  assert_eq!(incoming.one_guarded(Entry,||panic!("canceled identity must not complete guard")),Err(Error::PeerClosed));
 }
}
'''
prefix = syscall.split('sys::ADSP_INVENTORY => {', 1)[1].split('#[cfg(target_arch', 1)[0]
source += r'''
mod adsp_boundary {
 use alloc::sync::Arc;
 use std::collections::BTreeMap;
 use dross_abi::{rights,Error};
 #[derive(PartialEq)]enum Kind{AdspInventory,Other}
 struct Resource{kind:Kind,base:u64,size:u64}
 struct Cap{r:Arc<Resource>,rights:u32}
 struct Process{handles:spin::Mutex<BTreeMap<u32,Cap>>}
 macro_rules! get_obj {($table:expr,$handle:expr,Resource,$want:expr)=>{{let table=$table;match table.get(&$handle){None=>Err(Error::BadHandle),Some(c)if c.rights&$want!=$want=>Err(Error::AccessDenied),Some(c)=>Ok(c.r.clone())}}};}
 fn inputs(p:&Process,a:[u64;6])->Result<Arc<Resource>,Error>{
'''+prefix+r'''
 Ok(authority)
 }
 #[test]fn adsp_only_exact_read_authority_and_zero_operands_reach_the_backend(){
  for case in 0..8 {
   let mut a=[1,0,0,0,0,0];let mut r=Resource{kind:Kind::AdspInventory,base:1,size:1};let mut permission=rights::READ;
   match case{1=>a[1]=1,2=>a[5]=1,3=>a[0]=1u64<<40,4=>a[0]=2,5=>permission=rights::WRITE,6=>r.kind=Kind::Other,7=>r.base=0,_=>{}}
   let p=Process{handles:spin::Mutex::new([(1,Cap{r:Arc::new(r),rights:permission})].into_iter().collect())};
   assert_eq!(inputs(&p,a).is_ok(),case==0);
  }
 }
}
'''
paging = (kernel / 'arch/aarch64/paging.rs').read_text()
ro = (kernel / 'arch/aarch64/paging_smem_readonly.rs').read_text()
source += '\nmod adsp_leaf_policy {\n'
for name in ['VALID', 'TABLE', 'ACCESSED', 'SHAREABLE', 'ATTR_NONCACHED', 'PXN', 'UXN', 'AP_READ_ONLY', 'ATTR_DEVICE_NONPOSTED']:
    source += re.search(r'(?m)^(?:pub )?const ' + name + r': u64 = [^;]+;', paging)[0] + '\n'
source += function(ro, 'nc_leaf') + '\n' + function(ro, 'compatible_shared_alias') + r'''
 #[test]fn adsp_only_matching_normal_nc_aliases_are_compatible(){
  let page=0x86000000;let nc=nc_leaf(page);let read=nc|AP_READ_ONLY;
  assert_eq!(read&(7<<2),ATTR_NONCACHED);assert_ne!(read&AP_READ_ONLY,0);assert_ne!(read&PXN,0);assert_ne!(read&UXN,0);
  assert!(compatible_shared_alias(page,0));assert!(compatible_shared_alias(page,nc));assert!(compatible_shared_alias(page,read));
  assert!(!compatible_shared_alias(page,(nc&!(7<<2))|ATTR_DEVICE_NONPOSTED));
  assert!(!compatible_shared_alias(page,nc&!(7<<2)));assert!(!compatible_shared_alias(page,nc_leaf(page+4096)));
 }
}
'''
service = (kernel / 'platform/aarch64/qcom_adsp_inventory.rs').read_text()
source += r'''
mod adsp_registration {
 use alloc::sync::Arc;
 use dross_abi::Error;
 struct Memory {bytes:u64,ram:bool}
 impl Memory {fn size(&self)->u64{self.bytes}fn is_ram(&self)->bool{self.ram}}
 mod smem_readonly {
  use dross_abi::Error;
  const PHYSICAL:u64=0x86000000;const BYTES:u64=0x200000;
  pub struct Admission;
'''+function(ro, 'admit').replace('Admission { _private: () }','Admission')+r'''
 }
 struct Platform{admission:smem_readonly::Admission,command_db:Arc<Memory>,command_db_bytes:usize}
 #[derive(PartialEq)]enum State{Empty,Ready}
 struct Slot{platform:Option<Arc<Platform>>,state:State}
 static REGISTRY:spin::Mutex<Slot>=spin::Mutex::new(Slot{platform:None,state:State::Empty});
'''+function(service,'property')+function(service,'cells')+function(service,'register')+r'''
 #[test]fn adsp_actual_board_registration_accepts_only_private_page_rounded_cmddb(){
  let tree=fdt::Fdt::new(include_bytes!(DTB_PATH)).unwrap();
  for (size,ram,expected) in [(3520,true,false),(4096,false,false),(8192,true,false),(4096,true,true)] {
   *REGISTRY.lock()=Slot{platform:None,state:State::Empty};
   let result=register(&tree,Arc::new(Memory{bytes:size,ram}),3520);
   assert_eq!(result.is_ok(),expected,"size {size} RAM {ram}");
  }
  assert_eq!(register(&tree,Arc::new(Memory{bytes:4096,ram:true}),3520),Err(Error::Busy));
 }
}
'''.replace('DTB_PATH',json.dumps(str(a.dtb.resolve())))
(out / 'src').mkdir(exist_ok=True)
(out / 'src/lib.rs').write_text(source)
subprocess.run(['cargo', 'test', '--manifest-path', str(out / 'Cargo.toml'), '--target-dir', str(out / 'cargo'), '--', 'adsp', '--test-threads=1'], check=True)
inputs = ['dross/kernel/src/platform/aarch64/qcom_adsp_inventory.rs', str(a.dtb.resolve().relative_to(root)), 'dross/kernel/src/platform/aarch64/qcom_adsp_inventory_model.rs', 'dross/kernel/src/platform/aarch64/qcom_mss_smem.rs',
          'dross/kernel/src/platform/aarch64/qcom_adsp_inventory_tests.rs', 'dross/kernel/src/arch/aarch64/paging.rs',
          'dross/kernel/src/arch/aarch64/paging_smem_readonly.rs', 'dross/kernel/src/syscall.rs', 'driver/qcom-audio/src/inventory.rs']
record = {'pass': True, 'source_sha256': {name: hashlib.sha256((root / name).read_bytes()).hexdigest() for name in inputs},
          'scope': 'actual shared singleton/acquire/release and readonly adapter/capture with instrumented synthetic CPU memory; actual syscall argument prefix/publication method and PTE policy helpers extracted unchanged',
          'hardware_operations': 0, 'physical_page_table_walks': 0,
          'substitutions': 'lock3 register arbitration/time; readonly mapping fixture; handle table/cap lookup; PTE constants copied from actual paging source. No native provider installed.'}
(out / 'validation.json').write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps(record, indent=2))
