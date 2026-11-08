//! Small bounded physical save/reopen/reboot test; the full QEMU suite is separate.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle,sys,println,bootstrap::Bootstrap,owned::OwnedHandle,deadline::{Deadline,Duration},protocol::filesystem::{Directory,FileError,open_flags::{READ,WRITE,CREATE,TRUNCATE}}};
dross_rt::main!(main);
fn deadline()->Deadline{Deadline::from_now(Duration::from_secs(20))}
fn run(b:&Bootstrap)->Result<(),FileError>{
 let h=b.handle("files").ok_or(FileError::NotFound)?;
 let mut docs=Directory::new(unsafe{OwnedHandle::from_raw(h)}).map_err(|_|FileError::Invalid)?;
 let mut pattern=[0;8192];for(i,v)in pattern.iter_mut().enumerate(){*v=(i^(i>>8)^0x6d)as u8;}
 let phase=b.value("phase").ok_or(FileError::Invalid)?;
 if phase=="write"{
  let mut f=docs.open("saved.bin",WRITE|CREATE|TRUNCATE,deadline())?;
  f.write_all(0,&pattern,deadline())?;f.sync(deadline())?;drop(f);
  println!("sd-file-check: write/sync/close bytes=8192 PASS");
 }else if phase!="verify"{return Err(FileError::Invalid);}
 let mut f=docs.open("saved.bin",READ,deadline())?;
 if f.read_to_end(8192,deadline())?.as_slice()!=pattern{return Err(FileError::Invalid);}
 drop(f);docs.sync(deadline())?;
 println!("sd-file-check: reopen/readback/sync phase={phase} bytes=8192 PASS");Ok(())
}
fn main(h:Handle)->i32{let b=Bootstrap::read(h).expect("filecheck bootstrap");let _=sys::close(h);match run(&b){Ok(())=>0,Err(e)=>{println!("sd-file-check: FAILED {e:?}");1}}}
