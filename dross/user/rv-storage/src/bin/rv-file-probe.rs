#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println, protocol::filesystem::{Directory, open_flags}, sys, Handle};
use rv_storage::probe::{MARKER_CONTENT, MARKER_PATH};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("file probe bootstrap");
    let files = boot.handle("files").expect("file capability");
    let report = boot.handle("report").expect("probe report");
    let end = Deadline::from_now(Duration::from_secs(60));
    let result = (|| {
        let mut directory = Directory::new(unsafe { OwnedHandle::from_raw(files) })?;
        let info = directory.info(MARKER_PATH, end)?;
        if info.size != MARKER_CONTENT.len() as u64 { return Err(dross_rt::protocol::filesystem::FileError::Failed); }
        let mut file = directory.open(MARKER_PATH, open_flags::READ, end)?;
        let bytes = file.read_to_end(4096, end)?;
        if bytes != MARKER_CONTENT { return Err(dross_rt::protocol::filesystem::FileError::Failed); }
        Ok(())
    })();
    let status = match result {
        Ok(()) => { println!("rv-storage: fsd read /{MARKER_PATH} PASS"); 0 },
        Err(e) => { println!("rv-storage: fsd file probe {e:?}"); 1 },
    };
    let _ = sys::channel_write(report, if status == 0 { b"PASS" } else { b"FAIL" }, &[]);
    let _ = sys::close(report);
    status
}
