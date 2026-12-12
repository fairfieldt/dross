#!/usr/bin/env python3
"""Generate a source-bound host custody fixture; kernel integration is separate."""
import argparse
from pathlib import Path

LIB = r'''
extern crate alloc;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, AtomicPtr, Ordering};
use std::alloc::{GlobalAlloc, Layout, System};
static FAIL: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static DEALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static CLOCK: AtomicU64 = AtomicU64::new(1);
static WINDOWS: AtomicU64 = AtomicU64::new(0);
static WATCH: AtomicPtr<account::Account> = AtomicPtr::new(core::ptr::null_mut());
static WATCH_COUNT: AtomicUsize = AtomicUsize::new(0);
static FIRST_CREDIT: AtomicU64 = AtomicU64::new(0);
struct Tracking;
unsafe impl GlobalAlloc for Tracking {
 unsafe fn alloc(&self,l:Layout)->*mut u8{ALLOCATIONS.fetch_add(1,Ordering::Relaxed);if FAIL.load(Ordering::Relaxed){core::ptr::null_mut()}else{unsafe{System.alloc(l)}}}
 unsafe fn dealloc(&self,p:*mut u8,l:Layout){
  DEALLOCATIONS.fetch_add(1,Ordering::Relaxed);CLOCK.fetch_add(37,Ordering::Relaxed);
  let account=WATCH.load(Ordering::Acquire);
  if !account.is_null() && WATCH_COUNT.fetch_add(1,Ordering::Relaxed)==0 {
   FIRST_CREDIT.store(unsafe{(*account).stats()[0]},Ordering::Relaxed);
  }
  unsafe{System.dealloc(p,l)}
 }
}
#[global_allocator]static TRACKING:Tracking=Tracking;
mod time{pub fn now_ns()->u64{super::CLOCK.load(super::Ordering::Relaxed)}}
mod sched{
 pub struct Process{pub account:alloc::sync::Arc<crate::account::Account>}
 pub fn try_current_process()->Option<alloc::sync::Arc<Process>>{None}
 pub static HOOK:spin::Mutex<Option<alloc::boxed::Box<dyn FnOnce()+Send>>>=spin::Mutex::new(None);
 pub fn preemption_window(){crate::WINDOWS.fetch_add(1,crate::Ordering::Relaxed);let hook=HOOK.lock().take();if let Some(h)=hook{h()}}
}
mod mem{
 use super::*;
 const N:usize=8192;
 static LIVE:[AtomicBool;N]=[const{AtomicBool::new(false)};N];
 pub fn frames(n:usize)->Vec<u64>{(1..N).filter_map(|i|(!LIVE[i].swap(true,Ordering::Relaxed)).then_some(i as u64*4096)).take(n).collect()}
 pub fn free_phys(p:u64,n:usize){assert_eq!(n,1);assert!(LIVE[p as usize/4096].swap(false,Ordering::Relaxed),"duplicate/foreign release");CLOCK.fetch_add(100,Ordering::Relaxed);}
 pub fn live(p:u64)->bool{LIVE[p as usize/4096].load(Ordering::Relaxed)}
 pub fn own_zero(){assert!(!LIVE[0].swap(true,Ordering::Relaxed))}
 static FAIL_AFTER:core::sync::atomic::AtomicI64=core::sync::atomic::AtomicI64::new(-1);
 pub fn fail_after(n:i64){FAIL_AFTER.store(n,Ordering::Relaxed)}
 pub fn count_live()->u64{LIVE.iter().filter(|p|p.load(Ordering::Relaxed)).count()as u64}
 pub fn free_bytes()->u64{(N as u64-count_live())*4096}
 pub fn alloc_phys(pages:usize,_align:u64,_ceiling:u64)->Option<u64>{assert_eq!(pages,1);if FAIL_AFTER.load(Ordering::Relaxed)>=0&&FAIL_AFTER.fetch_sub(1,Ordering::Relaxed)==0{return None}for i in 1..N{if !LIVE[i].swap(true,Ordering::Relaxed){return Some(i as u64*4096)}}None}
 pub fn zero_phys(_:u64,_:usize){}

}
@MODULES@
use account::{Account,Charge};
use alloc::sync::Arc;
use dross_abi::Error;
const PAGE:u64=4096;
const WINDOW_PAGES:usize=512;
struct Channel;
impl Channel{fn release(&self){}}
struct Paged{frames:Vec<AtomicU64>,pager:Arc<Channel>}
enum Kind{Pages(Vec<AtomicU64>),Sealed(Vec<AtomicU64>),Contiguous(u64),ScanoutRam(u64),DmaNoncached(u64),FirmwareNoncached(u64),Paged(Paged),Slice(Arc<Memory>,u64),SharedPages(()),Module(u64),Borrowed(u64),Device(u64),Display(u64),View(Vec<Arc<Memory>>)}
// The Normal-NC pool is never created by this model; reaching its release fails loudly.
mod dma_noncached{pub fn release(_:u64,_:u64){unreachable!("Normal-NC memory in the retirement model")}}
struct Memory{paged:bool,reclaimed:AtomicBool,depth:u8,_metadata:Option<Charge>,retirement:Option<retirement::Reserve>,_lease:Option<Arc<Channel>>,size:u64,kind:Kind,writable:bool,_charge:Option<Charge>}
mod heap{pub fn drain_classes(){}}
// Reclaim never stores a page in this model: a page's state is its frame.
mod reclaim{pub fn reserve(_:u64){}pub fn release(state:u64){assert_eq!(state%4096,0,"a stored page in the retirement model");crate::mem::free_phys(state,1)}}
fn states(frames:Vec<u64>)->Vec<AtomicU64>{frames.into_iter().map(AtomicU64::new).collect()}
mod ipc{pub fn collect_cycles()->usize{0}}
@ACTUAL_MEMORY_FRAGMENTS@

#[test]
fn scanout_ram_keeps_its_frame_and_charge_until_the_last_reference_drops() {
    let account = Account::new(PAGE);
    let mut memory = Memory::allocate_in(PAGE, true, false, account.clone(), false).unwrap();
    memory.mark_scanout_ram();
    let Kind::ScanoutRam(frame) = memory.kind else { panic!("expected scanout RAM") };
    let owner = Arc::new(memory);
    let alias = owner.clone();

    drop(owner);
    assert!(mem::live(frame));
    assert_eq!(account.stats()[0], PAGE);
    drop(alias);
    assert!(!mem::live(frame));
    assert_eq!(account.stats()[0], 0);
}

#[test]
fn partial_native_allocation_failure_retains_full_reservation_and_exact_backing(){
 retirement::start_runtime();retirement::finish();let a=Account::new(4<<20);let live=mem::count_live();let before=retirement::stats();
 mem::fail_after(300);let failed=Memory::allocate_in(4<<20,false,false,a.clone(),false);mem::fail_after(-1);assert!(matches!(failed,Err(Error::NoMemory)));
 assert_eq!(mem::count_live(),live+300);assert_eq!(a.stats()[0],4<<20);assert_eq!(retirement::stats().pending_slots,300);
 retirement::finish();assert_eq!(mem::count_live(),live);assert_eq!(a.stats()[0],0);assert_eq!(retirement::stats().freed-before.freed,300);
 let replacement=Memory::allocate_in(4<<20,false,false,a.clone(),false).unwrap();drop(replacement);retirement::finish();assert_eq!(a.stats()[0],0);assert_eq!(mem::count_live(),live);
}

#[test]
fn a_boot_cleanup_preserves_synchronous_credit_before_first_user_phase(){
 let a=account::Account::new(4096);let f=mem::frames(1);let p=f[0];let r=retirement::Reserve::new().unwrap();r.retire(states(f),Some(a.reserve(4096).unwrap()),None);
 assert_eq!(a.stats()[0],0);assert!(!mem::live(p));assert_eq!(retirement::stats().pending_nodes,0);
}
#[test]
fn header_allocation_failure_returns_no_memory_without_acquiring_frames(){
 retirement::start_runtime();retirement::finish();FAIL.store(true,Ordering::Release);let result=retirement::Reserve::new();FAIL.store(false,Ordering::Release);assert!(result.is_err());assert_eq!(retirement::stats().pending_nodes,0);
}
#[test]
fn zero_owned_physical_frame_is_not_an_absent_pager_slot(){
 retirement::start_runtime();retirement::finish();mem::own_zero();let a=account::Account::new(4096);retirement::Reserve::new().unwrap().retire(states(vec![0]),Some(a.reserve(4096).unwrap()),None);retirement::finish();assert!(!mem::live(0));assert_eq!(a.stats()[0],0);
}
#[test]
fn publication_and_drain_survive_allocator_oom_without_new_allocations(){
 retirement::start_runtime();retirement::finish();
 let a=account::Account::new(4<<20);let frames=mem::frames(1024);assert_eq!(frames.len(),1024);
 let reserve=retirement::Reserve::new().unwrap();let charge=a.reserve(4<<20).unwrap();
 let before=ALLOCATIONS.load(Ordering::Relaxed);FAIL.store(true,Ordering::Release);
 reserve.retire(states(frames),Some(charge),None);let published=ALLOCATIONS.load(Ordering::Relaxed);
 FAIL.store(false,Ordering::Release);assert_eq!(before,published);assert_eq!(a.stats()[0],4<<20);
 let before=ALLOCATIONS.load(Ordering::Relaxed);retirement::finish();assert_eq!(ALLOCATIONS.load(Ordering::Relaxed),before);assert_eq!(a.stats()[0],0);
}
#[test]
fn fixed_watermark_preserves_later_backing_and_concurrent_producer_progress(){
 retirement::start_runtime();retirement::finish();
 let a=account::Account::new(8<<20);let retained=mem::frames(32);let first=mem::frames(512);let second=mem::frames(1024);
 let r1=retirement::Reserve::new().unwrap();let r2=retirement::Reserve::new().unwrap();let c1=a.reserve(2<<20).unwrap();let c2=a.reserve(4<<20).unwrap();
 let before=retirement::stats();r1.retire(states(first),Some(c1),None);
 *sched::HOOK.lock()=Some(Box::new(move||r2.retire(states(second),Some(c2),None)));
 retirement::finish();let s=retirement::stats();
 assert_eq!(s.completed,before.completed+1);assert_eq!(s.pending_nodes,1);assert_eq!(s.pending_slots,1024);assert_eq!(a.stats()[0],4<<20);
 assert!(retained.iter().all(|&p|mem::live(p)));retirement::finish();assert_eq!(a.stats()[0],0);assert_eq!(retirement::stats().freed,before.freed+1536);
 for p in retained{assert!(mem::live(p));mem::free_phys(p,1)}
}
#[test]
fn charge_survives_actual_frame_vector_destruction_and_pressure_reuse_is_exact(){
 retirement::start_runtime();retirement::finish();let a=account::Account::new(2<<20);let f=mem::frames(512);let r=retirement::Reserve::new().unwrap();let c=a.reserve(2<<20).unwrap();
 let before=retirement::stats();r.retire(states(f),Some(c),None);assert!(a.reserve(1).is_err());
 WATCH_COUNT.store(0,Ordering::Relaxed);WATCH.store(alloc::sync::Arc::as_ptr(&a)as*mut _,Ordering::Release);
 let windows=WINDOWS.load(Ordering::Relaxed);retirement::pressure_finish();WATCH.store(core::ptr::null_mut(),Ordering::Release);
 assert_eq!(WINDOWS.load(Ordering::Relaxed),windows);assert_eq!(FIRST_CREDIT.load(Ordering::Relaxed),2<<20,"full credit must remain at vector deallocation");
 assert!(WATCH_COUNT.load(Ordering::Relaxed)>=2);assert_eq!(a.stats()[0],0);let c=a.reserve(2<<20).unwrap();drop(c);
 let s=retirement::stats();assert_eq!(s.freed-before.freed,512);assert_eq!(s.pending_charge,0);assert!(s.max_finalize_ns>0);
}
#[test]
fn each_safe_point_bounds_physical_work_and_empty_nodes_make_progress(){
 retirement::start_runtime();retirement::finish();let a=account::Account::new(4<<20);let f=mem::frames(1024);let r=retirement::Reserve::new().unwrap();r.retire(states(f),Some(a.reserve(4<<20).unwrap()),None);
 let s=retirement::stats();retirement::safe_point();let t=retirement::stats();assert_eq!(t.scanned-s.scanned,256);assert_eq!(t.freed-s.freed,256);assert_eq!(t.pending_slots,768);assert_eq!(a.stats()[0],4<<20);
 retirement::finish();assert_eq!(a.stats()[0],0);
 for _ in 0..4{retirement::Reserve::new().unwrap().retire(Vec::new(),None,None)}
 let s=retirement::stats();retirement::safe_point();let t=retirement::stats();assert_eq!(t.completed-s.completed,1);assert_eq!(t.pending_nodes,3);retirement::finish();assert_eq!(retirement::stats().pending_nodes,0);
}
'''

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out',type=Path,required=True)
    a=p.parse_args();out=a.out.resolve();root=Path(__file__).resolve().parents[3]
    if out.exists() or 'target' not in out.parts:p.error('out must be NEW generated target directory')
    (out/'src').mkdir(parents=True)
    (out/'Cargo.toml').write_text('[workspace]\n[package]\nname="memory-retirement-custody"\nversion="0.1.0"\nedition="2024"\n[dependencies]\nspin={version="0.10.0",default-features=false,features=["mutex","spin_mutex"]}\ndross-abi={path="'+str(root/'abi')+'"}\n')
    modules='#[path="'+str(root/'kernel/src/account.rs')+'"]mod account;\n#[path="'+str(root/'kernel/src/memory/retirement.rs')+'"]mod retirement;'
    memory=(root/'kernel/src/memory.rs').read_text()
    def fragment(marker):
        start=memory.index(marker);a=memory.index('{',start);level=1;i=a+1
        while level:
            if memory[i]=='{':level+=1
            elif memory[i]=='}':level-=1
            i+=1
        return memory[start:i]
    parts={name:fragment(marker)for name,marker in [('allocate','fn allocate(pages:'),('reclaim_memory','fn reclaim_memory()'),('ensure_free','fn ensure_free(bytes:'),('allocate_in','    fn allocate_in('),('mark_scanout_ram','    pub fn mark_scanout_ram('),('drop','impl Drop for Memory {')]}
    body='\n'.join(parts[k]for k in ['allocate','reclaim_memory','ensure_free'])+'\nimpl Memory {\n'+parts['allocate_in']+'\n'+parts['mark_scanout_ram']+'\n}\n'+parts['drop']
    (out/'src/lib.rs').write_text(LIB.replace('@MODULES@',modules).replace('@ACTUAL_MEMORY_FRAGMENTS@',body))
    import hashlib,json
    (out/'source-fragments.json').write_text(json.dumps({'source':str(root/'kernel/src/memory.rs'),'source_sha256':hashlib.sha256(memory.encode()).hexdigest(),'fragments':{k:hashlib.sha256(v.encode()).hexdigest()for k,v in parts.items()},'scope':'Exact allocation/helper/Drop bodies; host ownership and frame-allocator/IPC/heap stubs supply linkage only, not native timing or complete kernel semantics.'},indent=2)+'\n')
if __name__=='__main__':main()
