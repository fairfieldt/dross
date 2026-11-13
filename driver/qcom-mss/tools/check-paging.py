#!/usr/bin/env python3
"""AArch64 codegen of the actual fixed paging helper; no mapping is executed."""
from pathlib import Path
import argparse,re,json,subprocess,hashlib
p=argparse.ArgumentParser();p.add_argument('--build',type=Path,required=True);a=p.parse_args();out=a.build.resolve();repo=Path(__file__).resolve().parents[3];paging=repo/'dross/kernel/src/arch/aarch64/paging.rs';source=repo/'dross/kernel/src/arch/aarch64/paging_mss.rs';text=paging.read_text();deps=out/'aarch64/aarch64-unknown-none/debug/deps'
s='''#![no_std]
extern crate spin;extern crate dross_abi;extern crate fdt;
use dross_abi::Error;
pub mod cpu{pub fn minimum_data_cache_line()->Option<u64>{Some(64)}}
pub mod mem{use super::Error;pub fn allocator_reserved(_:u64,_:u64)->Result<bool,Error>{Ok(true)}pub fn virt(p:u64)->u64{p}pub fn try_alloc_phys_zeroed(_:usize)->Result<u64,Error>{Err(Error::NoMemory)}}
pub mod paging{use super::*;use core::arch::asm;
'''
for name in ['VALID','TABLE','ACCESSED','SHAREABLE','ATTR_NONCACHED','PXN','UXN','DEVICE_MAP']:s+=re.search(r'^(?:pub )?const '+name+r': u64 = .*?;',text,re.M).group()+'\n'
s+='''static MMIO_LOCK:spin::Mutex<()>=spin::Mutex::new(());
static READY:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);
fn ready()->bool{READY.load(core::sync::atomic::Ordering::Acquire)}
fn kernel_map_root()->u64{0}
fn leaf_slot(_:u64,_:u64,_:impl FnMut()->Result<u64,Error>)->Result<*mut u64,Error>{Err(Error::NoMemory)}
fn after_install(_:u64,_:bool){}
'''
s+='#[path='+json.dumps(str(source))+']pub mod mss;}\n'
s+='#[unsafe(no_mangle)]pub unsafe fn source_compile_only(tree:&fdt::Fdt)->u64{let proof=paging::mss::admit(tree).unwrap();unsafe{paging::mss::map_mss(paging::mss::MssRange::Smem,&proof)}.unwrap_or(0)}\n'
(out/'paging.rs').write_text(s);command=['rustc','--edition=2024','--crate-type=lib','--target=aarch64-unknown-none','--emit=obj','-L','dependency='+str(deps),str(out/'paging.rs'),'-o',str(out/'paging.o')]
for name in ['spin','dross_abi','fdt']:command+=['--extern',name+'='+str(next(deps.glob('lib'+name+'-*.rlib')))]
subprocess.run(command,check=True);print(json.dumps({'source_sha256':hashlib.sha256(source.read_bytes()).hexdigest(),'aarch64_codegen':'passed','physical_mappings':0,'boundary':'Actual helper compiled with parent constants; table allocation/physical exclusion functions are compile-context stubs. No mapping/timing claim.'}))
