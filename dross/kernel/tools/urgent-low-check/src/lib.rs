extern crate alloc;
use std::sync::atomic::{AtomicBool,AtomicU64,Ordering::Relaxed};
static CPU:AtomicU64=AtomicU64::new(0);
static CLOCK:AtomicU64=AtomicU64::new(0);
static EVENT:AtomicU64=AtomicU64::new(0);
static RUNNING:AtomicBool=AtomicBool::new(false);
static FIRED:AtomicBool=AtomicBool::new(false);
#[macro_export]macro_rules! println {($($v:tt)*)=>{std::println!($($v)*)};}
pub mod cpu {pub fn index()->u32{super::CPU.load(super::Relaxed)as u32}pub fn halt_forever()->!{std::panic::panic_any("terminal")}}
pub mod time {pub fn now_ns()->u64{super::CLOCK.load(super::Relaxed)}}
pub mod memory {
 pub struct Memory(std::cell::RefCell<Vec<u8>>);
 impl Memory {
  pub fn anonymous(n:u64,_:bool,_:bool)->Result<Self,dross_abi::Error>{Ok(Self(std::cell::RefCell::new(vec![0;n as usize])))}
  pub fn write(&self,_:u64,b:&[u8])->Result<(),dross_abi::Error>{self.0.borrow_mut().copy_from_slice(b);Ok(())}
  pub fn read(&self,_:u64,b:&mut[u8])->Result<(),dross_abi::Error>{b.copy_from_slice(&self.0.borrow());super::deliver();Ok(())}
 }
}
mod urgent { include!(concat!(env!("OUT_DIR"),"/source.rs")); }
fn deliver(){
 if !RUNNING.load(Relaxed){return}
 if FIRED.swap(true,Relaxed){CLOCK.fetch_add(10_000_000,Relaxed);return}
 let mode=EVENT.load(Relaxed);CLOCK.store(110_000_000,Relaxed);
 if mode==5{CPU.store(1,Relaxed)}
 urgent::capture(0x1234,if mode==4{0x3c5}else{0x385},mode!=3);
 urgent::timer_begin(mode!=2,mode!=16,if mode==7{90_000_000}else{100_000_001});
 if mode!=6 && mode!=12{urgent::completed(if mode==8{2}else{1},if mode==9{99}else{100_000_000},if mode==10{2}else{1},100_000_002,100_000_003,if mode==11{(1,1)}else{(1,0)})}
 urgent::timer_end();
 if mode==15{urgent::capture(0xdead,0x385,true);urgent::timer_begin(true,true,999);urgent::timer_end();}
 if mode==13{CLOCK.store(121_000_000,Relaxed)}
 if mode==14{CLOCK.store(0,Relaxed)}
}
