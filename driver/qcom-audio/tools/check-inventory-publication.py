#!/usr/bin/env python3
"""Exercise actual Pending/guarded handle cleanup on CPU models.

No physical mapping, watchdog or SMEM access executes. Only the guard decisions,
Memory owner and table scaffolding are synthetic; transaction methods and Drop
bodies are copied unchanged from the current kernel source.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
kernel = root / 'dross/kernel/src'
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
def block(text, pattern):
    m = re.search(pattern, text, re.M)
    if not m: raise ValueError(pattern)
    end, depth = m.end(), 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]
def function(text, name):
    return block(text, r'^\s*(?:pub(?:\([^)]*\))?\s+)?fn\s+' + name + r'\b[^\{]*\{')
syscall = (kernel / 'syscall.rs').read_text()
service = (kernel / 'platform/aarch64/qcom_adsp_inventory.rs').read_text()
objects = (kernel / 'object.rs').read_text()
parts = {
    'PENDING': service[service.index('pub(crate) struct Pending'):service.index('pub(super) fn acquire')],
    'FAULT': function(service, 'fault'), 'VERIFY': function(service, 'verify'),
    'RESERVED': function(objects, 'reserved'), 'FINISH': function(objects, 'finish_transfer'),
    'REMOVE': function(objects, 'remove'), 'ONE_GUARDED': function(syscall, 'one_guarded'),
    'INCOMING_DROP': block(syscall, r'^impl Drop for IncomingHandles \{'),
}
source = r'''#![allow(dead_code)]
extern crate alloc;
use alloc::sync::Arc;
use core::{mem::ManuallyDrop,sync::atomic::{AtomicUsize,Ordering}};
use dross_abi::Error;
use spin::Mutex;
type R=Result<u64,Error>;
const MSG_HANDLES:usize=1;
mod time{pub fn now_ns()->u64{0}}
struct Memory;
#[derive(Clone,Copy,PartialEq,Debug)]enum State{Running,Complete,Faulted}
struct Registry{state:State,page:Option<Arc<Memory>>}
static REGISTRY:Mutex<Registry>=Mutex::new(Registry{state:State::Running,page:None});
struct FiniteGuard{verify_error:bool,complete_error:bool,completed:bool,drops:Arc<AtomicUsize>}
impl FiniteGuard {
 fn deadline(&self)->u64{1_000_000_000}
 fn verify_deadline(&self,_:u64,_:u64)->Result<(),Error>{if self.verify_error{Err(Error::TimedOut)}else{Ok(())}}
 fn complete_after_healthy_operation(&mut self)->Result<(),Error>{assert!(REGISTRY.try_lock().is_none());if self.complete_error{Err(Error::TimedOut)}else{self.completed=true;Ok(())}}
}
impl Drop for FiniteGuard{fn drop(&mut self){self.drops.fetch_add(1,Ordering::SeqCst);}}
__FAULT____VERIFY____PENDING__
struct Entry{page:Arc<Memory>}
enum Slot{Empty,Reserved(u64),Occupied(Entry)}
struct Handles{slots:alloc::vec::Vec<Slot>,first_free:usize}
impl Handles {
__RESERVED____FINISH____REMOVE__
 fn compact(&mut self){}
}
struct Process{handles:Mutex<Handles>}
struct IncomingHandles{process:Arc<Process>,token:u64,ids:[u32;MSG_HANDLES]}
impl IncomingHandles{
__ONE_GUARDED__
}
__INCOMING_DROP__
#[test]fn actual_pending_and_incoming_cleanup_healthy_failed_expired_and_canceled(){
 for case in 0..5{
  let page=Arc::new(Memory);let drops=Arc::new(AtomicUsize::new(0));
  *REGISTRY.lock()=Registry{state:if case==3{State::Complete}else{State::Running},page:Some(page.clone())};
  let pending=Pending{page:page.clone(),guard:ManuallyDrop::new(FiniteGuard{verify_error:case==1,complete_error:case==2,completed:false,drops:drops.clone()}),complete:false};
  let slot=if case==4{Slot::Empty}else{Slot::Reserved(9)};
  let process=Arc::new(Process{handles:Mutex::new(Handles{slots:alloc::vec![Slot::Empty,slot],first_free:2})});
  let mut incoming=IncomingHandles{process:process.clone(),token:9,ids:[1]};
  let completed=Arc::new(AtomicUsize::new(0));let witness=completed.clone();let p=process.clone();
  let result=incoming.one_guarded(Entry{page:page.clone()},move||{witness.fetch_add(1,Ordering::SeqCst);assert!(p.handles.try_lock().is_none());pending.complete_after_install()});
  assert_eq!(result,match case{0=>Ok(1),1|2=>Err(Error::TimedOut),3=>Err(Error::Busy),_=>Err(Error::PeerClosed)});
  // Drop includes canceled reservations: actual finish_transfer(None) must be
  // harmless even when process exit already removed that reservation.
  drop(incoming);
  assert_eq!(completed.load(Ordering::SeqCst),usize::from(case!=4));
  let t=process.handles.lock();assert_eq!(matches!(t.slots[1],Slot::Occupied(_)),case==0);drop(t);
  assert_eq!(REGISTRY.lock().state,if case==0{State::Complete}else{State::Faulted});
  assert_eq!(drops.load(Ordering::SeqCst),usize::from(case==0),"uncertain actualPending keeps its guard pinned");
  assert!(Arc::ptr_eq(REGISTRY.lock().page.as_ref().unwrap(),&page));
 }
}
'''
for name, body in parts.items():
    source = source.replace('__' + name + '__', body)
(out / 'src').mkdir(exist_ok=True)
(out / 'src/lib.rs').write_text(source)
(out / 'Cargo.toml').write_text('[package]\nname="adsp-publication-review"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nspin="0.10"\ndross-abi={path=' + json.dumps(str(root / 'dross/abi')) + '}\n')
subprocess.run(['cargo', 'test', '--manifest-path', str(out / 'Cargo.toml'), '--target-dir', str(out / 'cargo'), '--', '--test-threads=1'], check=True, timeout=45)
record = {'pass': True, 'cases': ['healthy publication', 'guard verify expiry', 'guard completion failure', 'registry state mismatch', 'process-canceled reservation'],
          'scope': 'Actual Pending impl/Drop, IncomingHandles::one_guarded/Drop and HandleTable reserved/remove/finish_transfer bodies; synthetic Memory/guard decisions/table scaffolding, no native hardware',
          'source_sha256': {str(path.relative_to(root)): hashlib.sha256(path.read_bytes()).hexdigest() for path in [kernel / 'syscall.rs', kernel / 'object.rs', kernel / 'platform/aarch64/qcom_adsp_inventory.rs']},
          'extracted_sha256': {name: hashlib.sha256(body.encode()).hexdigest() for name, body in parts.items()}}
(out / 'validation.json').write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps(record, indent=2))
