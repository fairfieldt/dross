//! Bounded first-save diagnostic for a production SD namespace; no media capability.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle,sys,println,bootstrap::Bootstrap,owned::OwnedHandle,
    deadline::{Deadline,Duration},protocol::filesystem::{Directory,FileError,open_flags::{READ,WRITE,CREATE,EXCLUSIVE}}};
dross_rt::main!(main);
const SOURCE:&str=env!("DROSS_BUILD_SHA");
const NAME:&str=".dross-sd-production-first-save.bin";
fn deadline()->Deadline{Deadline::from_now(Duration::from_secs(20))}
fn mark(stage:&str,start:u64){println!("SD_DESKTOP_NATIVE stage={stage} ns={} elapsed_ns={}",sys::clock(),sys::clock()-start);}
fn run(b:&Bootstrap,stage:&mut &'static str)->Result<(),FileError>{
 let start=sys::clock();mark("begin",start);
 let h=b.handle("files").ok_or(FileError::NotFound)?;
 let mut docs=Directory::new(unsafe{OwnedHandle::from_raw(h)}).map_err(|_|FileError::Invalid)?;
 let mut pattern=[0;8192];for(i,v)in pattern.iter_mut().enumerate(){*v=(i^(i>>8)^0x73)as u8;}
 let phase=b.value("phase").ok_or(FileError::Invalid)?;
 if phase=="write"{
  *stage="create-exclusive";mark(stage,start);
  let mut f=docs.open(NAME,WRITE|CREATE|EXCLUSIVE,deadline())?;
  *stage="write";mark(stage,start);f.write_all(0,&pattern,deadline())?;
  *stage="file-sync";mark(stage,start);f.sync(deadline())?;drop(f);mark("closed",start);
 }else if phase!="verify"{return Err(FileError::Invalid);}
 *stage="reopen";mark(stage,start);let mut f=docs.open(NAME,READ,deadline())?;
 *stage="read";mark(stage,start);if f.read_to_end(8192,deadline())?.as_slice()!=pattern{return Err(FileError::Invalid);}
 drop(f);*stage="directory-sync";mark(stage,start);docs.sync(deadline())?;
 mark("complete",start);println!("SD_DESKTOP_NATIVE phase={phase} bytes=8192 PASS source={SOURCE}");Ok(())
}
fn main(h:Handle)->i32{
 let b=Bootstrap::read(h).expect("desktopcheck bootstrap");let _=sys::close(h);
 println!("SD_DESKTOP_NATIVE source={SOURCE} file={NAME} deadline_ms=20000");
 let mut stage="bootstrap";match run(&b,&mut stage){Ok(())=>0,Err(e)=>{println!("SD_DESKTOP_NATIVE FAILED stage={stage} error={e:?}");1}}
}
