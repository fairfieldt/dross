//! QEMU-only RAM observations, never a hardware/latency authority or public ABI.
use alloc::{string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use crate::{object::{Entry,Object}, ipc::{ChannelEnd,Message}, memory::Memory};
use dross_abi::rights;
static PAGE: spin::Once<Arc<Memory>> = spin::Once::new();
static ADDRESS: AtomicU64 = AtomicU64::new(0);
static NEXT: AtomicU64 = AtomicU64::new(0);
static CONTROL:spin::Once<Arc<Memory>>=spin::Once::new();
static CONTROL_ADDRESS:AtomicU64=AtomicU64::new(0);
static BACKLOG:spin::Mutex<Option<Memory>>=spin::Mutex::new(None);
static ACCOUNT:spin::Once<Arc<crate::account::Account>>=spin::Once::new();
static DROPPED:AtomicU64=AtomicU64::new(0);
fn word(index:usize)->Option<&'static AtomicU64>{
 let base=ADDRESS.load(Ordering::Acquire);if base==0{return None}
 assert!(index<512);
 // Only this fixed boot-owned ordinary RAM page, never a physical operand.
 Some(unsafe{&*((base as*const AtomicU64).add(index))})
}
pub(crate) fn resources(fdt:&fdt::Fdt<'_>,text:&mut String,handles:&mut Vec<Entry>){
 let root=fdt.find_node("/").expect("fixture root");
 let qemu=root.compatible().is_some_and(|c|c.all().any(|s|s=="linux,dummy-virt"));
 let apple=root.compatible().is_some_and(|c|c.all().any(|s|s.starts_with("apple,")));
 assert!(qemu&&!apple,"memory retirement fixture is QEMU RAM only");
 let memory=PAGE.call_once(||Arc::new(Memory::anonymous(4096,false,false).unwrap()));
 ADDRESS.store(crate::mem::virt(memory.page_phys(0)),Ordering::Release);
 let control=CONTROL.call_once(||Arc::new(Memory::anonymous(4096,false,false).unwrap()));
 CONTROL_ADDRESS.store(crate::mem::virt(control.page_phys(0)),Ordering::Release);
 let account=ACCOUNT.call_once(||crate::account::Account::new(64<<20));
 *BACKLOG.lock()=Some(Memory::anonymous_in(64<<20,false,false,account.clone()).unwrap());
 let(producer,consumer)=ChannelEnd::pair();
 producer.write(Message::new(b"profile memory-retirement-cpu-v1\n@stats\n@control\n".to_vec(),alloc::vec![Entry::with_rights(Object::Memory(memory.clone()),rights::READ|rights::MAP|rights::TRANSFER),Entry::with_rights(Object::Memory(control.clone()),rights::READ|rights::WRITE|rights::MAP|rights::TRANSFER)])).unwrap_or_else(|_|panic!("retirement descriptor"));
 text.push_str("@hardware/memory-retirement-fixture\n");
 handles.push(Entry::with_rights(Object::Channel(consumer),rights::READ|rights::WAIT|rights::TRANSFER|rights::DUPLICATE));
 publish();
}
pub(super) fn publish(){
 let s=super::retirement_stats();
 let values=[s.pending_nodes,s.pending_slots,s.pending_charge,s.enqueued,s.completed,s.freed,s.scanned,s.batches,s.max_batch_ns,s.max_finalize_ns,s.large_start_ns,s.large_end_ns,s.large_slots,s.large_sequence,s.pressure_calls,s.max_pressure_ns];
 if let Some(w)=word(17){w.store(s.large_freed,Ordering::Release)}
 if let Some(w)=word(18){w.store(s.idle_freed,Ordering::Release)}
 if let Some(w)=word(19){w.store(DROPPED.load(Ordering::Acquire),Ordering::Release)}
 if let Some(w)=word(20){w.store(ACCOUNT.get().map_or(0,|a|a.stats()[0]),Ordering::Release)}
 for(i,v)in values.into_iter().enumerate(){if let Some(w)=word(i){w.store(v,Ordering::Release)}}
}
/// Same captured entry passed to audio's static cutoff immediately before this
/// observer. CPU0 alone writes the ring; a release sequence publishes each row.
pub(crate) fn timer_irq(entry_ns:u64){
 if crate::cpu::index()!=0||ADDRESS.load(Ordering::Acquire)==0{return}
 let control=CONTROL_ADDRESS.load(Ordering::Acquire);
 if control!=0 && unsafe{(&*(control as*const AtomicU64)).compare_exchange(1,0,Ordering::AcqRel,Ordering::Acquire)}.is_ok(){
  let memory=BACKLOG.lock().take();
  if let Some(memory)=memory{drop(memory);DROPPED.store(entry_ns,Ordering::Release)}
 }
 let s=super::retirement_stats();let sequence=NEXT.fetch_add(1,Ordering::Relaxed);
 let row=32+(sequence as usize%64)*6;
 for(i,v)in[entry_ns,s.pending_nodes,s.pending_slots,s.large_sequence,s.large_freed,s.completed].into_iter().enumerate(){word(row+i).unwrap().store(v,Ordering::Relaxed)}
 word(16).unwrap().store(sequence+1,Ordering::Release);publish();
}
