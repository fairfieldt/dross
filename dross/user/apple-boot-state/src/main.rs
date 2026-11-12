//! One-shot non-secret installation identity/settings bootstrap after verified external fsd readiness.
#![no_std]
#![no_main]
use dross_rt::{Handle,bootstrap::Bootstrap,boot_state,deadline::{Deadline,Duration},owned::OwnedHandle,
    protocol::{directory::{Client,ENDPOINT_RIGHTS},schema::PROTOCOL_FILES,filesystem::{Directory,FileError}},sys};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b=Bootstrap::read(boot).expect("boot state bootstrap");let _=sys::close(boot);
    let deadline=Deadline::from_now(Duration::from_secs(30));
    let mut broker=Client::new(unsafe {OwnedHandle::from_raw(b.handle("services").expect("boot state services"))});
    let endpoint=broker.connect("files",PROTOCOL_FILES,ENDPOINT_RIGHTS,deadline).expect("boot state files").endpoint;
    let mut files=Directory::new(endpoint).expect("boot state directory");
    match files.create_directory(".dross-boot",deadline) {Ok(())|Err(FileError::Exists)=>{},Err(_)=>return 1}
    let mut state=match files.open_directory(".dross-boot",true,deadline) {Ok(v)=>v,Err(_)=>return 1};
    match boot_state::load_or_create(&mut state,deadline,|bytes|sys::random(bytes).map_err(|_|FileError::Failed)) {
        Ok(_)=>0,Err(_)=>1,
    }
}
