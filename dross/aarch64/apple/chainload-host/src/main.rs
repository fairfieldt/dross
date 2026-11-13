//! Runs m1n1's own chainload path (GPT lookup by partition UUID, FAT read, dross rollback) against a disk image.
//! Usage: chainload-host IMAGE SPEC OUT. Writes the loaded image to OUT; exits 1 if m1n1 would fail.
#![allow(dead_code, non_camel_case_types, unused_imports)]
extern crate alloc;
use std::ffi::{c_void, CString};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

pub type c_size_t = usize;

#[macro_export]
macro_rules! println {
    ($($t:tt)*) => { std::println!($($t)*) };
}

pub mod nvme {
    include!(concat!(env!("OUT_DIR"), "/nvme.rs"));
}
pub mod gpt {
    include!(concat!(env!("OUT_DIR"), "/gpt.rs"));
}
pub mod chainload {
    include!(concat!(env!("OUT_DIR"), "/chainload.rs"));
}

static DISK: Mutex<Option<File>> = Mutex::new(None);

/// chainload.c's DROSS-TRIAL-V1 side: how the last start ended (DROSS_LAST_FAILED=1) and whether this is a trial.
#[no_mangle]
pub extern "C" fn dross_chainload_last_failed() -> bool {
    std::env::var("DROSS_LAST_FAILED").as_deref() == Ok("1")
}

#[no_mangle]
pub extern "C" fn dross_chainload_mark_trial() {
    println!("TRIAL BOOT");
}

#[no_mangle]
pub extern "C" fn dross_chainload_mark_previous() {
    println!("PREVIOUS SLOT");
}
static COMMANDS: Mutex<u64> = Mutex::new(0);

/// m1n1's NVMe read: namespace 1, COUNT 4 KiB blocks into a 4 KiB-aligned buffer, at most 256 per command.
fn read_blocks(nsid: u32, lba: u64, count: u32, buffer: *mut c_void) -> bool {
    assert_eq!(nsid, 1);
    assert!((1..=256).contains(&count), "m1n1 reads 1 to 256 blocks per command");
    assert_eq!(buffer as usize % 4096, 0, "m1n1 reads into 4 KiB-aligned buffers");
    *COMMANDS.lock().unwrap() += 1;
    let mut disk = DISK.lock().unwrap();
    let file = disk.as_mut().unwrap();
    let blocks = unsafe { std::slice::from_raw_parts_mut(buffer as *mut u8, count as usize * 4096) };
    file.seek(SeekFrom::Start(lba * 4096)).is_ok() && file.read_exact(blocks).is_ok()
}

#[no_mangle]
pub extern "C" fn nvme_read(nsid: u32, lba: u64, buffer: *mut c_void) -> bool {
    read_blocks(nsid, lba, 1, buffer)
}

#[no_mangle]
pub extern "C" fn nvme_read_blocks(nsid: u32, lba: u64, count: u32, buffer: *mut c_void) -> bool {
    read_blocks(nsid, lba, count, buffer)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert_eq!(args.len(), 4, "usage: chainload-host IMAGE SPEC OUT");
    *DISK.lock().unwrap() = Some(File::open(&args[1]).unwrap());
    let spec = CString::new(args[2].as_str()).unwrap();
    let (mut image, mut size) = (std::ptr::null_mut(), 0usize);
    if unsafe { chainload::rust_load_image(spec.as_ptr(), &mut image, &mut size) } != 0 {
        std::process::exit(1);
    }
    println!("NVMe read commands: {}", *COMMANDS.lock().unwrap());
    let bytes = unsafe { std::slice::from_raw_parts(image as *const u8, size) };
    std::fs::write(&args[3], bytes).unwrap();
}
