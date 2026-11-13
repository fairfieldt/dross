//! Actual SVC close/process-exit/account recovery under a100ms RAM cutoff.
//! No native audio, physical device, selectable cutoff or hardware authority.
#![no_std]
#![no_main]
extern crate alloc;
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use dross_rt::{Handle,Error,abi::{audio_cutoff as op,rights,vm},bootstrap::{self,Bootstrap,Builder},deadline::Deadline,println,sys,thread};
dross_rt::main!(main);
const BIG:u64=768<<20;
const KEEP:u64=8<<20;
const MARK:u64=0xfee1000000000000;
static STOP:AtomicBool=AtomicBool::new(false);
static BAD:AtomicBool=AtomicBool::new(false);
static READY:AtomicU64=AtomicU64::new(0);
fn until(ns:u64){while sys::clock()<ns{core::hint::spin_loop()}}
fn word(at:u64,index:usize)->u64{unsafe{(&*((at as*const AtomicU64).add(index))).load(Ordering::Acquire)}}
fn values(at:u64)->[u64;18]{core::array::from_fn(|i|word(at,i))}
fn sentinel(at:u64){for i in 0..KEEP/4096{assert_eq!(unsafe{core::ptr::read_volatile((at+i*4096)as*const u64)},MARK|i)}}
fn observe(stats:u64,low:Handle,epoch:u64,deadline:u64,tag:&str,returned:u64)->bool{
 let wait_until=deadline.saturating_add(30_000_000);
 thread::sleep_until(Deadline::at_monotonic_ns(wait_until));
 let receipt=sys::audio_cutoff_query(low,epoch).unwrap();
 assert_eq!(receipt.error,0);assert_eq!(receipt.phase,3);assert_eq!(receipt.high_writes,0);assert_eq!(receipt.armed_deadline_ns,0);
 let s=values(stats);let count=word(stats,16);let mut row=None;
 for n in count.saturating_sub(64)..count{let base=32+(n as usize%64)*6;let found:[u64;6]=core::array::from_fn(|i|word(stats,base+i));if found[0]==receipt.irq_entry_ns{row=Some(found)}}
 let row=row.expect("exact generic-timer observer row");
 let overlap=s[10]<=deadline&&deadline<s[11]&&receipt.low_completed_ns<s[11]&&row[1]>0&&row[2]>0&&row[3]==s[13]&&row[4]>0&&row[4]<s[12];
 println!("MEMRET {tag}: deadline={} irq={} low={} large_start={} large_end={} slots={} large_seq={} row_pending={}/{} row_large_seq={} row_large_freed={} return={} late_ns={} max_batch={} max_finalize={} pressure_calls={} max_pressure={} overlap={}",deadline,receipt.irq_entry_ns,receipt.low_completed_ns,s[10],s[11],s[12],s[13],row[1],row[2],row[3],row[4],returned,receipt.low_completed_ns.saturating_sub(deadline),s[8],s[9],s[14],s[15],overlap);
 overlap
}
fn child(b:Bootstrap)->i32{
 let ready=b.handle("ready").unwrap();let blocker=b.handle("blocker").unwrap();let memory=sys::mem_create(BIG,0).unwrap();
 let at=sys::vm_map(memory,0,BIG,0,vm::READ|vm::WRITE).unwrap();
 unsafe{core::ptr::write_volatile(at as*mut u64,MARK);core::ptr::write_volatile((at+BIG-4096)as*mut u64,MARK|1)};
 sys::channel_write(ready,b"ready",&[]).unwrap();sys::close(ready).unwrap();
 // Actual process termination/last-thread/last-map path owns both this handle
 // and its mapping. No cooperative free or fabricated process-exit callback.
 loop{let _=sys::notify_wait(blocker,u64::MAX);}
}
fn main(boot:Handle)->i32{
 let b=Bootstrap::read(boot).unwrap();sys::close(boot).unwrap();
 if b.value("role")==Some("child"){return child(b)}
 let audio=Bootstrap::read(b.handle("audio").unwrap()).unwrap();
 assert_eq!(audio.value("profile"),Some("qemu-cutoff-ram-v1"));
 let retirement=Bootstrap::read(b.handle("retirement").unwrap()).unwrap();assert_eq!(retirement.value("profile"),Some("memory-retirement-cpu-v1"));
 let sh=retirement.handle("stats").unwrap();assert_eq!(sys::vm_map(sh,0,4096,0,vm::READ|vm::WRITE),Err(Error::AccessDenied));
 let stats=sys::vm_map(sh,0,4096,0,vm::READ).unwrap();
 let low=audio.handle("cutoff-low").unwrap();let epoch=sys::audio_cutoff_claim(low).unwrap();
 let keep=sys::mem_create(KEEP,0).unwrap();let at=sys::vm_map(keep,0,KEEP,0,vm::READ|vm::WRITE).unwrap();
 for i in 0..KEEP/4096{unsafe{core::ptr::write_volatile((at+i*4096)as*mut u64,MARK|i)}}
 // Retain and continuously read every sentinel page on the other CPUs. Their
 // hot user loops do no allocation/syscalls while CPU0 performs the close.
 let mut workers=alloc::vec::Vec::new();
 for cpu in 1..4{workers.push(thread::spawn_joinable(cpu,move||{READY.fetch_add(1,Ordering::Release);while !STOP.load(Ordering::Acquire){for i in 0..KEEP/4096{if unsafe{core::ptr::read_volatile((at+i*4096)as*const u64)}!=MARK|i{BAD.store(true,Ordering::Release)}}}}).unwrap())}
 while READY.load(Ordering::Acquire)!=3{sys::yield_now()}
 let mut passed=true;
 // This private CPU-only RAM control can release one preallocated64MiB object
 // at the next cutoff interrupt. The actor stays asleep beyond that interrupt;
 // actual idle-loop retirement must finish its full credit before waking it.
 let control=retirement.handle("control").unwrap();let control_at=sys::vm_map(control,0,4096,0,vm::READ|vm::WRITE).unwrap();
 let idle_before=word(stats,18);assert_eq!(word(stats,20),64<<20);
 let deadline=sys::audio_cutoff_low_check(low,epoch).unwrap();
 unsafe{(&*(control_at as*const AtomicU64)).store(1,Ordering::Release)};
 thread::sleep_until(Deadline::at_monotonic_ns(deadline+50_000_000));
 let idle_after=word(stats,18);assert!(word(stats,19)>0);assert_eq!(word(stats,20),0);
 let idle=idle_after.saturating_sub(idle_before)>=16384;passed&=idle;
 println!("MEMRET IDLE: dropped={} idle_frames={} exact_credit={} progress={}",word(stats,19),idle_after-idle_before,word(stats,20),idle);
 sys::vm_unmap(control_at,4096).unwrap();sys::close(control).unwrap();
 // Dedicated exact budget proves successful close returns its full credit
 // before an immediate same-budget replacement allocation.
 let fund=sys::account_child(Handle(0),BIG).unwrap();
 let memory=sys::mem_create_in(fund,BIG,0).unwrap();assert_eq!(sys::account_info(fund).unwrap()[0],BIG);
 assert_eq!(sys::mem_create_in(fund,4096,0),Err(Error::NoMemory));
 let deadline=sys::audio_cutoff_low_check(low,epoch).unwrap();until(deadline.saturating_sub(50_000));let start=sys::clock();sys::close(memory).unwrap();let returned=sys::clock();
 assert_eq!(sys::account_info(fund).unwrap()[0],0);sentinel(at);assert!(!BAD.load(Ordering::Acquire));
 let overlap=observe(stats,low,epoch,deadline,"CLOSE",returned);passed&=overlap;
 let recovery_start=sys::clock();let replacement=sys::mem_create_in(fund,BIG,0).unwrap();sys::close(replacement).unwrap();let recovery_end=sys::clock();assert_eq!(sys::account_info(fund).unwrap()[0],0);
 println!("MEMRET CLOSE_RECOVERY: close_start={} close_return={} recovery_start={} recovery_end={} whole_ns={} exact_credit=0 sentinel=OK",start,returned,recovery_start,recovery_end,recovery_end-start);
 sys::close(fund).unwrap();
 // A real child process uses CPU0 too, so its old masked teardown would block
 // that same CPU's cutoff. ProcessExit must not precede final backing credit.
 let fund=sys::account_child(Handle(0),BIG+(64<<20)).unwrap();
 let(read,write)=sys::channel_create().unwrap();let blocker=sys::notify_create().unwrap();let image=b.handle("image").unwrap();
 let process=bootstrap::spawn_in(fund,image,"retirement-child",Builder::default().value("role","child").handle("ready",write).handle("blocker",blocker),0).unwrap();
 let mut bytes=[0;16];let mut handles=[];let(n,h)=sys::channel_read(read,&mut bytes,&mut handles,sys::after_ms(4000)).unwrap();assert_eq!((&bytes[..n],h),(b"ready" as &[u8],0));sys::close(read).unwrap();
 assert!(sys::account_info(fund).unwrap()[0]>=BIG);
 let deadline=sys::audio_cutoff_low_check(low,epoch).unwrap();until(deadline.saturating_sub(500_000));let start=sys::clock();sys::process_terminate(process,77).unwrap();assert_eq!(sys::process_wait(process,sys::after_ms(4000)).unwrap(),77);let returned=sys::clock();
 assert!(sys::account_info(fund).unwrap()[0]<64<<20);sentinel(at);assert!(!BAD.load(Ordering::Acquire));
 let overlap=observe(stats,low,epoch,deadline,"EXIT",returned);passed&=overlap;
 let recovery_start=sys::clock();let replacement=sys::mem_create_in(fund,BIG,0).unwrap();sys::close(replacement).unwrap();sys::close(process).unwrap();let recovery_end=sys::clock();assert_eq!(sys::account_info(fund).unwrap()[0],0);
 println!("MEMRET EXIT_RECOVERY: terminate_start={} exit_return={} recovery_start={} recovery_end={} whole_ns={} exact_credit=0 sentinel=OK",start,returned,recovery_start,recovery_end,recovery_end-start);
 sys::close(fund).unwrap();STOP.store(true,Ordering::Release);for w in workers{w.join().unwrap()}assert!(!BAD.load(Ordering::Acquire));
 sys::audio_cutoff_revoke(low,epoch).unwrap();sys::close(low).unwrap();sys::vm_unmap(at,KEEP).unwrap();sys::close(keep).unwrap();
 let s=values(stats);assert_eq!(s[0],0);assert_eq!(s[1],0);assert_eq!(s[2],0);
 println!("MEMRET: finite-watermark close/last-map/process-exit and immediate credit recovery {} ; retained sentinel, no high, RAM only",if passed{"PASS"}else{"OVERLAP_NONPASS"});
 if passed{0}else{1}
}
