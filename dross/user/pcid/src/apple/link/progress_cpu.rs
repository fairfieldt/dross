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
      ||(stage==abi::PROGRESS_CONTROLLER_ENTRY&&matches!(op,x if x==abi::CHECK as u8||x==abi::TOPOLOGY as u8)){
     // The owner is paused until publication. A second real SVC must return
     // the same revision/fields; reading cannot advance the cached snapshot.
     assert_eq!(call(self.slot,abi::PROGRESS,1,0,0),Ok(word));SAME.fetch_add(1,Ordering::Relaxed);
     SEEN.fetch_or(if op==abi::BEGIN as u8{1}else if op==abi::CHECK as u8{2}else{4},Ordering::Release);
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
 let descriptor=b.handle("fixture").ok_or(Error::BadHandle)?;
 let mut text=[0;256];let mut handles=[Handle(0);5];
 let(n,count)=sys::channel_read(descriptor,&mut text,&mut handles,sys::after_ms(1000))?;
 assert_eq!(count,5);assert!(text[..n].starts_with(b"DROSS_COLD_PROGRESS_CPU_FIXTURE_V1\n"));
 let[factory,alias,foreign,writeonly,floor_case]=handles;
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
 // Repeating a stateful continuation fails closed before a second callback.
 assert_eq!(call(factory,abi::TOPOLOGY,1,0,topology_watermark),Err(Error::AccessDenied));
 assert_eq!(info(factory,4),Ok(abi::PHASE_CLOSED));assert_eq!(info(factory,5),Ok(49));
 assert_eq!(topology_word(factory,5),Ok(1));
 println!("COLD FULL SVC: TOPOLOGY one attempt, bad phase sealed, cached evidence retained PASS");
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
 assert!(SAME.load(Ordering::Acquire)>=3);
 STOP.store(true,Ordering::Release);observer.join()?;
 assert_eq!(call(factory,0x102,1,0,0),Ok(1));
 println!("COLD FULL SVC: actual observer finished; coherent cached snapshots, TLS preserved PASS");
 println!("apple-pcie-progress-cpu: PASS");Ok(())
}
fn main(boot:Handle)->i32{match run(boot){Ok(())=>0,Err(error)=>{println!("apple-pcie-progress-cpu: FAIL {error:?}");1}}}
