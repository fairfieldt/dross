// SPDX-License-Identifier: GPL-2.0-or-later
//! Private CPU fixture. The production observer and raw native SVC are used;
//! the kernel fixture supplies ordinary RAM registers, never Apple MMIO.
#![no_std]
#![no_main]
extern crate alloc;
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use dross_abi::{Error,pcie_cold_deny as abi,sys as number};
use dross_rt::{Handle,sys,println,bootstrap::{self,Bootstrap,Builder}};
use pcid::apple::link::cold_progress::{self,ObserverIo,Stage,USER};
dross_rt::main!(main);
static READY:AtomicBool=AtomicBool::new(false);
static STOP:AtomicBool=AtomicBool::new(false);
static SEEN:AtomicU64=AtomicU64::new(0);
static BUSY_QUERY:AtomicU64=AtomicU64::new(0);
static BUSY_LOG:AtomicU64=AtomicU64::new(0);
static SAME:AtomicU64=AtomicU64::new(0);
fn tls()->u64{let value;unsafe{core::arch::asm!("mrs {}, tpidr_el0",out(reg)value,options(nomem,nostack,preserves_flags));}value}
fn indexed(h:Handle,op:u64,epoch:u64,arg:u64,index:u64,floor:u64)->Result<u64,Error>{
 let before=tls();let result=sys::raw(number::PCIE_COLD_DENY,abi::arguments(h.0 as u64,op,epoch,arg,index,floor));
 assert_eq!(tls(),before,"SVC changed user TLS");result
}
fn call(h:Handle,op:u64,epoch:u64,arg:u64,floor:u64)->Result<u64,Error>{indexed(h,op,epoch,arg,0,floor)}
fn info(h:Handle,index:u64)->Result<u64,Error>{indexed(h,abi::INFO,1,0,index,0)}
fn topology_word(h:Handle,index:u64)->Result<u64,Error>{indexed(h,abi::TOPOLOGY_WORD,1,0,index,0)}
fn passive_word(h:Handle,index:u64)->Result<u64,Error>{indexed(h,abi::PASSIVE_WORD,1,0,index,0)}
fn passive_complete(h:Handle,deadline:u64,attempts:u64)->Result<(),Error>{
 assert_eq!(info(h,4),Ok(abi::PHASE_PASSIVE1));assert_eq!(info(h,2),Ok(1));assert_eq!(info(h,3),Ok(deadline));assert_eq!(info(h,5),Ok(49));
 assert_eq!(passive_word(h,0),Ok(1));assert_eq!(passive_word(h,3),Ok(attempts));assert_eq!(passive_word(h,4),Ok(deadline));assert_eq!(passive_word(h,6),Ok(0));assert_eq!(passive_word(h,16),Ok(255));
 for(index,value)in[0x21,0,7,1,7,1,7,1].into_iter().enumerate(){assert_eq!(passive_word(h,8+index as u64),Ok(value));}
 assert!(passive_word(h,1)?<=512);assert_eq!(passive_word(h,2),Ok(190));Ok(())
}
fn prepared(h:Handle)->Result<(u64,u64),Error>{
 let deadline=sys::clock()+abi::MAX_RUN_NS;let floor=call(h,abi::BEGIN,0,deadline,0)?;let floor=call(h,abi::TOPOLOGY,1,0,floor)?;
 assert_eq!(info(h,4),Ok(abi::PHASE_TOPOLOGY_QUALIFIED));Ok((deadline,floor))
}
fn failed_passive(h:Handle,attempts:u64)->Result<(),Error>{
 let(deadline,floor)=prepared(h)?;assert_eq!(call(h,abi::PASSIVE1,1,0,floor),Err(Error::AccessDenied));
 assert_eq!(info(h,4),Ok(abi::PHASE_CLOSED));assert_eq!(info(h,3),Ok(deadline));assert_eq!(info(h,5),Ok(49));
 assert_eq!(passive_word(h,0),Ok(0));assert_eq!(passive_word(h,3),Ok(attempts));assert_eq!(passive_word(h,4),Ok(deadline));assert_eq!(passive_word(h,6),Ok(Error::TimedOut as i64 as u64));
 let events=passive_word(h,1)?;assert!(events>0&&events<=512);let last=passive_word(h,32+events-1)?;
 assert_eq!((last>>48)&0xf,2);assert_ne!(last&(1<<63),0);assert!(((last>>32)as u16 as i16)<0);
 let clock=passive_word(h,0x2000+events-1)?;
 assert_eq!(call(h,abi::PASSIVE1,1,0,floor),Err(Error::AccessDenied));
 assert_eq!(passive_word(h,1),Ok(events));assert_eq!(passive_word(h,3),Ok(attempts));assert_eq!(passive_word(h,32+events-1),Ok(last));assert_eq!(passive_word(h,0x2000+events-1),Ok(clock));Ok(())
}
struct Observer{slot:Handle}
impl ObserverIo for Observer{
 fn now(&mut self)->u64{if STOP.load(Ordering::Acquire){u64::MAX}else{sys::clock()}}
 fn user(&mut self)->u64{USER.snapshot()}
 fn kernel(&mut self)->Result<u64,Error>{
  let result=call(self.slot,abi::PROGRESS,1,0,0);
  match result{
   Ok(word)=>{
    let stage=word as u8;let op=(word>>8)as u8;
    if (stage==abi::PROGRESS_CLAIM_ENTRY && op==abi::BEGIN as u8)
      ||(stage==abi::PROGRESS_CONTROLLER_ENTRY&&matches!(op,x if x==abi::CHECK as u8||x==abi::TOPOLOGY as u8||x==abi::PASSIVE1 as u8)){
     // The owner is paused until publication. A second real SVC must return
     // the same revision/fields; reading cannot advance the cached snapshot.
     assert_eq!(call(self.slot,abi::PROGRESS,1,0,0),Ok(word));SAME.fetch_add(1,Ordering::Relaxed);
     SEEN.fetch_or(if op==abi::BEGIN as u8{1}else if op==abi::CHECK as u8{2}else if op==abi::TOPOLOGY as u8{4}else{8},Ordering::Release);
    }
   },
   Err(Error::Busy)=>{BUSY_QUERY.fetch_add(1,Ordering::Release);},
   Err(error)=>panic!("observer auth error {error:?}"),
  }
  result
 }
 fn publish(&mut self,user:u64)->Result<u64,Error>{
  let result=call(self.slot,abi::PROGRESS_LOG,1,user,0);
  if result==Err(Error::Busy){BUSY_LOG.fetch_add(1,Ordering::Release);}result
 }
 fn ready(&mut self){READY.store(true,Ordering::Release)}
 fn wait_until(&mut self,wake:u64){cold_progress::cooperative_wait_until(wake,||if STOP.load(Ordering::Acquire){u64::MAX}else{sys::clock()},sys::yield_now)}
}
fn wait_ready(){let until=sys::clock()+1_000_000_000;for _ in 0..100_000{if READY.load(Ordering::Acquire){return}assert!(sys::clock()<until,"observer startup timeout");sys::yield_now();}panic!("observer startup cap")}
fn run(boot:Handle)->Result<(),Error>{
 let b=Bootstrap::read(boot)?;
 if b.value("child")==Some("1"){
  assert_eq!(call(b.handle("factory").ok_or(Error::BadHandle)?,abi::PROGRESS,1,0,0),Err(Error::AccessDenied));
  println!("COLD FULL SVC: foreign process denied PASS");return Ok(())
 }
 if b.value("child")==Some("exit"){
  let factory=b.handle("factory").ok_or(Error::BadHandle)?;
  let deadline=sys::clock()+abi::MAX_RUN_NS;
  assert!(call(factory,abi::BEGIN,0,deadline,0)?<deadline);
  assert_eq!(info(factory,4),Ok(abi::PHASE_DENY_ONLY));
  sys::thread_exit();
 }
 let descriptor=b.handle("fixture").ok_or(Error::BadHandle)?;
 let mut text=[0;256];let mut handles=[Handle(0);9];
 let(n,count)=sys::channel_read(descriptor,&mut text,&mut handles,sys::after_ms(1000))?;
 assert_eq!(count,9);assert!(text[..n].starts_with(b"DROSS_COLD_PROGRESS_CPU_FIXTURE_V1\n"));
 let[factory,alias,foreign,writeonly,floor_case,live_case,operation_failure,clock_failure,exit_case]=handles;
 assert_eq!(call(factory,abi::PROGRESS,0,0,0),Ok(0));
 assert_eq!(call(factory,abi::TOPOLOGY,1,0,0),Err(Error::AccessDenied));
 assert_eq!(call(factory,abi::PROGRESS,0,0,0),Ok(0));
 assert_eq!(call(writeonly,abi::PROGRESS,0,0,0),Err(Error::AccessDenied));
 assert_eq!(call(factory,abi::PROGRESS,0,1,0),Err(Error::InvalidArgs));
 assert_eq!(call(factory,abi::PROGRESS,0,0,1),Err(Error::InvalidArgs));
 USER.enable();let observer=dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU,move||cold_progress::observe(&mut Observer{slot:factory}))?;
 wait_ready();
 let deadline=sys::clock()+abi::MAX_RUN_NS;
 USER.note(Stage::SyscallRequest,abi::BEGIN,0);
 let watermark=call(factory,abi::BEGIN,0,deadline,0)?;
 USER.note(Stage::SyscallReturn,abi::BEGIN,1);
 assert!(watermark<deadline);assert_eq!(SEEN.load(Ordering::Acquire)&1,1);
 println!("COLD FULL SVC: BEGIN engine held, observer query/publish returned PASS");
 USER.note(Stage::SyscallRequest,abi::CHECK,0);
 let watermark=call(factory,abi::CHECK,1,0,0)?;
 USER.note(Stage::SyscallReturn,abi::CHECK,1);
 assert!(watermark<deadline);assert_eq!(SEEN.load(Ordering::Acquire)&2,2);
 println!("COLD FULL SVC: CHECK view/engine held, observer query/publish returned PASS");
 let before=call(factory,abi::PROGRESS,1,0,0)?;
 for bad in [alias,foreign,writeonly]{assert_eq!(call(bad,abi::PROGRESS,1,0,0),Err(Error::AccessDenied));}
 assert_eq!(call(factory,abi::PROGRESS,0,0,0),Err(Error::AccessDenied));
 sys::close(alias)?;
 assert_eq!(call(factory,abi::PROGRESS,1,0,0),Ok(before));
 println!("COLD FULL SVC: exact slot/resource/READ/epoch denied, unchanged revision PASS");
 let image=b.handle("image").ok_or(Error::BadHandle)?;
 let child=bootstrap::spawn(image,"cold-progress-foreign",Builder::default().value("child","1").handle("factory",foreign),u64::MAX)?;
 assert_eq!(sys::process_wait(child,sys::after_ms(2000)),Ok(0));sys::close(child)?;
 // Reserved/epoch failures cannot promote the initial deny phase.
 assert_eq!(info(factory,4),Ok(abi::PHASE_DENY_ONLY));
 assert_eq!(call(factory,abi::TOPOLOGY,0,0,watermark),Err(Error::AccessDenied));
 assert_eq!(call(factory,abi::TOPOLOGY,1,1,watermark),Err(Error::InvalidArgs));
 assert_eq!(indexed(factory,abi::TOPOLOGY,1,0,1,watermark),Err(Error::InvalidArgs));
 assert_eq!(info(factory,4),Ok(abi::PHASE_DENY_ONLY));assert_eq!(info(factory,5),Ok(49));
 USER.note(Stage::SyscallRequest,abi::TOPOLOGY,0);
 let topology_watermark=call(factory,abi::TOPOLOGY,1,0,watermark)?;
 USER.note(Stage::SyscallReturn,abi::TOPOLOGY,1);
 assert!(topology_watermark>=watermark && topology_watermark<deadline);
 assert_eq!(SEEN.load(Ordering::Acquire)&4,4);
 assert_eq!(info(factory,2),Ok(1));assert_eq!(info(factory,3),Ok(deadline));
 assert_eq!(info(factory,4),Ok(abi::PHASE_TOPOLOGY_QUALIFIED));assert_eq!(info(factory,5),Ok(49));
 assert_eq!(topology_word(factory,0),Ok(0x10074387));assert_eq!(topology_word(factory,1),Ok(0x18105000));
 let words=topology_word(factory,2)?;assert!(words>0&&words<=1024);
 assert_eq!(topology_word(factory,3),Ok(words));assert_eq!(topology_word(factory,4),Ok(255));assert_eq!(topology_word(factory,5),Ok(1));
 for i in 0..words{assert_eq!(topology_word(factory,14+i),topology_word(factory,14+words+i));}
 println!("COLD FULL SVC: TOPOLOGY view/engine held, phase4, original epoch/deadline, bounded reread PASS");
 // Existing reserved fields/epoch rules must not consume the Passive1 attempt.
 assert_eq!(call(factory,abi::PASSIVE1,0,0,topology_watermark),Err(Error::AccessDenied));
 assert_eq!(call(factory,abi::PASSIVE1,1,1,topology_watermark),Err(Error::InvalidArgs));
 assert_eq!(indexed(factory,abi::PASSIVE1,1,0,1,topology_watermark),Err(Error::InvalidArgs));
 assert_eq!(info(factory,4),Ok(abi::PHASE_TOPOLOGY_QUALIFIED));
 USER.note(Stage::SyscallRequest,abi::PASSIVE1,0);
 let passive_watermark=call(factory,abi::PASSIVE1,1,0,topology_watermark)?;
 USER.note(Stage::SyscallReturn,abi::PASSIVE1,1);
 assert!(passive_watermark>=topology_watermark&&passive_watermark<deadline);assert_eq!(SEEN.load(Ordering::Acquire)&8,8);
 passive_complete(factory,deadline,8)?;
 println!("COLD FULL SVC: PASSIVE1 view/engine held, phase5, original epoch/deadline, coherent observer PASS");
 // Repeating the one-use continuation seals custody and retains complete evidence.
 assert_eq!(call(factory,abi::PASSIVE1,1,0,passive_watermark),Err(Error::AccessDenied));
 assert_eq!(info(factory,4),Ok(abi::PHASE_CLOSED));assert_eq!(info(factory,5),Ok(49));assert_eq!(passive_word(factory,0),Ok(1));assert_eq!(passive_word(factory,3),Ok(8));
 println!("COLD FULL SVC: PASSIVE1 one attempt, sealed retry, cached evidence retained PASS");
 let(live_deadline,live_floor)=prepared(live_case)?;let live_watermark=call(live_case,abi::PASSIVE1,1,0,live_floor)?;
 assert!(live_watermark>=live_floor&&live_watermark<live_deadline);passive_complete(live_case,live_deadline,14)?;
 println!("COLD FULL SVC: PASSIVE1 all three initially live D11s reach reset without release PASS");
 failed_passive(operation_failure,3)?;failed_passive(clock_failure,1)?;
 println!("COLD FULL SVC: PASSIVE1 operation/clock failures retain uncertain stores and stop, no retry PASS");
 // Independent RAM owner reaches deny, then a regressed-clock floor seals it
 // before its topology callback. It cannot borrow the primary owner's state.
 let floor_deadline=sys::clock()+abi::MAX_RUN_NS;
 let floor_watermark=call(floor_case,abi::BEGIN,0,floor_deadline,0)?;
 assert!(floor_watermark<floor_deadline);assert_eq!(info(floor_case,4),Ok(abi::PHASE_DENY_ONLY));
 // The public Group wrapper reports AccessDenied after sealing the lease;
 // the kernel fixture separately checks its retained first Clock refusal.
 assert_eq!(call(floor_case,abi::TOPOLOGY,1,0,u64::MAX),Err(Error::AccessDenied));
 assert_eq!(info(floor_case,3),Ok(floor_deadline));assert_eq!(info(floor_case,4),Ok(abi::PHASE_CLOSED));
 assert_eq!(info(floor_case,5),Ok(49));assert_eq!(topology_word(floor_case,0),Err(Error::NotFound));
 assert_eq!(call(floor_case,abi::TOPOLOGY,1,0,0),Err(Error::AccessDenied));
 println!("COLD FULL SVC: TOPOLOGY clock floor refusal before callback, no retry PASS");
 USER.note(Stage::SyscallRequest,0x100,0);assert_eq!(call(factory,0x100,1,0,0),Ok(1));
 assert!(BUSY_QUERY.load(Ordering::Acquire)>0);
 println!("COLD FULL SVC: held handle table returned Busy PASS");
 USER.note(Stage::SyscallRequest,0x101,0);assert_eq!(call(factory,0x101,1,0,0),Ok(1));
 assert!(BUSY_LOG.load(Ordering::Acquire)>0);
 println!("COLD FULL SVC: held kernel ring returned Busy PASS");
 assert!(SAME.load(Ordering::Acquire)>=4);
 STOP.store(true,Ordering::Release);observer.join()?;
 sys::close(live_case)?;
 let child=bootstrap::spawn(image,"cold-progress-exit",Builder::default().value("child","exit").handle("factory",exit_case),u64::MAX)?;
 assert_eq!(sys::process_wait(child,sys::after_ms(2000)),Ok(0));
 sys::close(child)?;
 assert_eq!(call(factory,0x102,1,0,0),Ok(1));
 println!("COLD FULL SVC: actual observer finished; coherent cached snapshots, TLS preserved PASS");
 println!("apple-pcie-progress-cpu: PASS");Ok(())
}
fn main(boot:Handle)->i32{match run(boot){Ok(())=>0,Err(error)=>{println!("apple-pcie-progress-cpu: FAIL {error:?}");1}}}
