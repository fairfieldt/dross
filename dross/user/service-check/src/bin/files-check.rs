//! files-check: a native program holding a `files` directory as an app does (filesystem::Directory::from_bootstrap,
//! through a broker view, `@x=files-view`), for VM tests of what an app sees when fsd crashes or restarts
//! (user/fsd/tools/test-restart-vm.py). It holds one file open, asks the directory for that file's info every 100 ms
//! for `%seconds=S`, and at the end writes through the file it held and, if that fails, opens it again.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, println,
    protocol::filesystem::{Directory, open_flags}, sys};
dross_rt::main!(main);

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("files-check bootstrap");
    let Some(mut files) = Directory::from_bootstrap(&b, "files") else {
        println!("files-check: no files directory");
        return 1;
    };
    let seconds = b.value_u64("seconds").unwrap_or(20);
    let flags = open_flags::READ | open_flags::WRITE | open_flags::CREATE;
    let mut held = match files.open("files-check", flags, soon()) {
        Ok(file) => file,
        Err(error) => {
            println!("files-check: open {error:?}");
            return 1;
        }
    };
    let _ = held.write_all(0, b"before", soon());
    println!("files-check: holding a file");
    let until = sys::after_ms(seconds * 1000);
    let (mut answered, mut failed) = (0u32, 0u32);
    while sys::clock() < until {
        match files.info("files-check", soon()) {
            Ok(_) => answered += 1,
            Err(error) => {
                failed += 1;
                println!("files-check: info {error:?}");
            }
        }
        dross_rt::thread::sleep(Duration::from_millis(100));
    }
    // The file opened through the run that went may be gone; the directory gives it back.
    let again = match held.write_all(0, b"after", soon()) {
        Ok(()) => "the held file still writes",
        Err(_) => match files.open("files-check", flags, soon()).and_then(|mut f| f.write_all(0, b"after", soon())) {
            Ok(()) => "the held file had gone; opened again and written",
            Err(_) => "the held file had gone and couldn't be opened again",
        },
    };
    println!("files-check: {answered} answered, {failed} failed; {again}");
    0
}
