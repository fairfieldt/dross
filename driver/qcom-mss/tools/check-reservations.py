#!/usr/bin/env python3
"""Run actual FDT allocator setup/reservation query and instrument only AT/PTEs."""
import argparse,hashlib,json,re,subprocess,sys,copy
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--out',type=Path,required=True);p.add_argument('--dtb',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
physical=root/'dross/kernel/src/mem/physical.rs';paging=root/'dross/kernel/src/arch/aarch64/paging_mss.rs';parent=root/'dross/kernel/src/arch/aarch64/paging.rs'
def function(text,name):
 start=text.index('fn '+name+'(');start=text.rfind('\n',0,start)+1;at=text.index('{',start);end=at+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
text=physical.read_text();body='use super::*;use spin::Mutex;use pmm::{Frames,FRAME};\nconst EFI_CONVENTIONAL:u32=7;\n'
for name in ['FRAMES','RAM','FIRMWARE_RAM','ALLOCATOR_LAYOUT']:
 body+=re.search(r'static '+name+r':.*?;',text,re.S).group()+'\n'
body+='fn virt(_:u64)->u64{let words=pmm::Frames::words_for(1<<36);Box::leak(vec![0u64;words].into_boxed_slice()).as_mut_ptr()as u64}\n'
for name in ['init','record_ram','firmware_ram','allocator_reserved']:body+=function(text,name)+'\n'
body+='pub fn try_alloc_phys_zeroed(_:usize)->Result<u64,Error>{Err(Error::NoMemory)}\n'
body+='pub fn empty(){RAM.lock().clear();FIRMWARE_RAM.lock().clear();ALLOCATOR_LAYOUT.lock().clear();}\n'
body+='pub fn can_allocate(s:u64,e:u64)->bool{FRAMES.lock().as_mut().unwrap().alloc_from(1,4096,s,e).is_some()}\n'
(out/'physical.rs').write_text(body)
model=paging.read_text();model,n=re.subn(r'unsafe\s*\{\s*asm!\("at s1e1r.*?\)\s*\}', 'par=crate::translation(page);',model,flags=re.S);assert n==1
(out/'paging_mss.rs').write_text(model)
(out/'Cargo.toml').write_text('[package]\nname="mss-reservations-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\nfdt="=0.1.5"\ndross-abi={path='+json.dumps(str(root/'dross/abi'))+'}\nbootinfo={path='+json.dumps(str(root/'dross/bootinfo'))+'}\npmm={path='+json.dumps(str(root/'dross/pmm'))+'}\n[lib]\npath="lib.rs"\n')
source=r'''#![allow(dead_code)]
extern crate alloc;
use dross_abi::Error;use bootinfo::{MemoryMap,RegionKind};use std::{collections::BTreeMap,sync::{Mutex,OnceLock},sync::atomic::{AtomicBool,AtomicUsize,Ordering::*}};
#[macro_export]macro_rules! println{($($a:tt)*)=>{{let _=core::hint::black_box(format_args!($($a)*));}}}
pub mod heap{pub fn init(){}}
pub mod dma_noncached{pub fn reservation()->Option<(u64,u64)>{None}}
#[path="physical.rs"]mod mem;
'''
source+='#[path='+json.dumps(str(root/'dross/kernel/src/platform/fdt/memory.rs'))+']mod fdt_memory;\n'
source+=r'''
static ALIAS:AtomicBool=AtomicBool::new(false);static PROBES:AtomicUsize=AtomicUsize::new(0);
fn translation(_:u64)->u64{PROBES.fetch_add(1,AcqRel);if ALIAS.load(Acquire){0}else{1}}
static LEAVES:OnceLock<Mutex<BTreeMap<u64,Box<u64>>>>=OnceLock::new();fn leaves()->&'static Mutex<BTreeMap<u64,Box<u64>>>{LEAVES.get_or_init(||Mutex::new(BTreeMap::new()))}
mod paging{use super::*;
'''
text=parent.read_text()
for name in ['VALID','TABLE','ACCESSED','SHAREABLE','ATTR_NONCACHED','PXN','UXN','DEVICE_MAP']:
 source+=re.search(r'^(?:pub )?const '+name+r': u64 = .*?;',text,re.M).group()+'\n'
source+=r'''
static MMIO_LOCK:spin::Mutex<()>=spin::Mutex::new(());
fn ready()->bool{true}fn kernel_map_root()->u64{0}fn after_install(_:u64,_:bool){}
fn leaf_slot(_:u64,va:u64,_:impl FnMut()->Result<u64,Error>)->Result<*mut u64,Error>{Ok(&mut **crate::leaves().lock().unwrap().entry(va).or_insert_with(||Box::new(0)))}
#[path="paging_mss.rs"]pub mod mss;
}
#[cfg(test)]mod tests{use super::*;use paging::mss::{self,MssRange};
 #[test]fn actual_fdt_allocator_proof_and_alias_gates(){
  let tree=fdt::Fdt::new(include_bytes!("current.dtb")).unwrap();
  fdt_memory::init(&tree,0xa4000000,(0xa0000000,0xa0200000),1<<39);
  let proof=mss::admit(&tree).unwrap();
  for(s,n)in[(0x96600000,0x200000),(0x8e000000,0x7800000),(0x86000000,0x200000)]{
   // Actual FDT setup plus actual record_ram/query: the old ACPI gate fails,
   // while Kernel coverage and the real physical allocator exclude this range.
   assert!(!mem::firmware_ram(s,n).unwrap());assert!(mem::allocator_reserved(s,n).unwrap());assert!(!mem::can_allocate(s,s+n));
  }
  for bad in [include_bytes!("missing.dtb").as_slice(),include_bytes!("duplicate.dtb").as_slice(),include_bytes!("short.dtb").as_slice()]{assert!(mss::admit(&fdt::Fdt::new(bad).unwrap()).is_err());}
  assert_eq!(PROBES.load(Acquire),0);assert!(leaves().lock().unwrap().is_empty());
  ALIAS.store(true,Release);assert_eq!(unsafe{mss::map_mss(MssRange::Mba,&proof)},Err(Error::AccessDenied));assert_eq!(PROBES.load(Acquire),1);assert!(leaves().lock().unwrap().is_empty());
  ALIAS.store(false,Release);let mapped=unsafe{mss::map_mss(MssRange::Smem,&proof)}.unwrap();assert_eq!(mapped,paging::DEVICE_MAP+0x86000000);assert_eq!(leaves().lock().unwrap().len(),512);
  // A conflicting existing PTE must remain intact; no payload operation exists.
  leaves().lock().unwrap().insert(paging::DEVICE_MAP+0x96600000,Box::new(0x123));assert_eq!(unsafe{mss::map_mss(MssRange::Mba,&proof)},Err(Error::Busy));assert_eq!(**leaves().lock().unwrap().get(&(paging::DEVICE_MAP+0x96600000)).unwrap(),0x123);
  mem::empty();let before=PROBES.load(Acquire);assert_eq!(unsafe{mss::map_mss(MssRange::Mba,&proof)},Err(Error::AccessDenied));assert_eq!(PROBES.load(Acquire),before);
  let r=|s,pages,kind,efi_type|bootinfo::Region{start:s,pages,kind,efi_type};
  // Kernel coverage cannot conceal any initially/later releasable overlap.
  for overlap in [r(0x2000,1,RegionKind::Usable,7),r(0x2000,1,RegionKind::Kernel,7),r(0x2000,1,RegionKind::Usable,4)]{
   mem::empty();let ranges=[r(0x1000,4,RegionKind::Kernel,0),overlap];mem::record_ram(&MemoryMap{entries:&ranges,phys_limit:0x5000});assert!(!mem::allocator_reserved(0x1000,0x4000).unwrap());
  }
  mem::empty();let ranges=[r(0x1000,1,RegionKind::Kernel,0),r(0x3000,2,RegionKind::Kernel,0)];mem::record_ram(&MemoryMap{entries:&ranges,phys_limit:0x5000});assert!(!mem::allocator_reserved(0x1000,0x4000).unwrap());assert!(mem::allocator_reserved(0x3000,0x2000).unwrap());assert!(mem::allocator_reserved(u64::MAX,4096).is_err());
 }
}
'''
source=source.replace('#[path="paging_mss.rs"]', '#[path='+json.dumps(str(out/'paging_mss.rs'))+']')
(out/'lib.rs').write_text(source)
sys.path.insert(0,str(root/'dross/phone'));import fdt
raw=a.dtb.read_bytes();fixture=fdt.parse(raw)
# ABL supplies RAM banks at runtime; the pre-ABL captured input contains a zero
# memory placeholder. Supply one explicitly modeled bank for allocator tests.
node=next(n for n in fixture.root.children if n.props.get('device_type')==b'memory\0')
node.set('reg',(0x80000000).to_bytes(8,'big')+(0x20000000).to_bytes(8,'big'));node.set('status',b'okay\0')
data=fixture.pack();(out/'current.dtb').write_bytes(data)
for case in ['missing','duplicate','short']:
 tree=fdt.parse(data);parent=tree.find('/reserved-memory');node=next(n for n in parent.children if n.props.get('reg')==(0x96600000).to_bytes(8,'big')+(0x200000).to_bytes(8,'big'))
 if case=='missing':del node.props['no-map']
 elif case=='duplicate':dup=copy.deepcopy(node);dup.name+='-duplicate';parent.children.append(dup)
 else:node.props['reg']=(0x96600000).to_bytes(8,'big')+(0x100000).to_bytes(8,'big')
 (out/(case+'.dtb')).write_bytes(tree.pack())
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True,cwd=root)
print(json.dumps({'actual_source_sha256':{str(p.relative_to(root)):hashlib.sha256(p.read_bytes()).hexdigest()for p in [physical,paging,root/'dross/kernel/src/platform/fdt/memory.rs']},'input_dtb_sha256':hashlib.sha256(raw).hexdigest(),'fixture_dtb_sha256':hashlib.sha256(data).hexdigest(),'RAM_fixture':'Explicit modeled bank80000000+20000000; pre-ABL input has zero memory placeholder, not handset RAM-bank capture','boundary':'Actual FDT memory setup, physical init/record/query and real pmm allocator execute. AT results and page-table backing are instrumented, never physical. No target payload read/write occurs.'},indent=2))
