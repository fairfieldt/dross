//! CPU-only plumbing for actual init/root-loader and Notepad/fsd acceptance.
//! No hardware, USB, DMA, raw device or external filesystem capability.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, sys, println};
use dross_abi::vm;
use sha2::{Digest, Sha256};
dross_rt::main!(main);
fn bytes(handle: Handle) -> &'static [u8] {
    let len = sys::mem_size(handle).unwrap();
    let at = sys::vm_map(handle, 0, len, 0, vm::READ).unwrap();
    unsafe {core::slice::from_raw_parts(at as *const u8, len as usize)}
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();sys::close(boot).unwrap();
    assert_eq!(b.value("fixture"), Some("foundations-cpu"));
    match b.value("mode") {
        Some("identity") => {
            assert_eq!(b.value("program"), b.value("expected"));
            assert_eq!(b.handles.len(), 1);
            let copy = bytes(b.handle("copy").unwrap());
            let len = b.value_u64("copy-bytes").unwrap() as usize;
            assert!(len <= copy.len());
            let digest = Sha256::digest(&copy[..len]);
            let expected = b.value("copy-sha256").unwrap();
            assert_eq!(expected.len(), 64);
            for (index, value) in digest.iter().enumerate() {
                let hex = b"0123456789abcdef";
                assert_eq!(expected.as_bytes()[index*2], hex[(value >> 4) as usize]);
                assert_eq!(expected.as_bytes()[index*2+1], hex[(value & 15) as usize]);
            }
            println!("foundation identity: {} root image and grant SHA256 PASS", b.value("expected").unwrap());
            0
        }
        Some("ram-block") => {
            assert_eq!(b.handles.len(), 3);
            let source = bytes(b.handle("image").unwrap());
            assert!(source.len() >= 8 * 1024 * 1024 && source.len() <= 64 * 1024 * 1024 && source.len().is_multiple_of(512));
            let memory = sys::mem_create(source.len() as u64, 0).unwrap();
            let at = sys::vm_map(memory, 0, source.len() as u64, 0, vm::READ | vm::WRITE).unwrap();
            let disk = unsafe {core::slice::from_raw_parts_mut(at as *mut u8, source.len())};
            disk.copy_from_slice(source);
            let shared = sys::mem_create(65536, 0).unwrap();
            let at = sys::vm_map(shared, 0, 65536, 0, vm::READ | vm::WRITE).unwrap();
            let window = unsafe {core::slice::from_raw_parts_mut(at as *mut u8, 65536)};
            let channel = b.handle("block").unwrap();let mut offered = false;
            sys::channel_write(b.handle("ready").unwrap(), b"ready", &[]).unwrap();
            println!("foundation block: generated ext4 copied to private RAM; no device");
            loop {
                let mut request = [0u8; 16];let mut handles = [Handle(0); 16];
                let (n,h)=match sys::channel_read(channel,&mut request,&mut handles,dross_rt::FOREVER) {Ok(v)=>v,Err(_)=>return 0};
                for handle in &handles[..h] {let _=sys::close(*handle);}
                if h==0 && request[..n]==[0] && !offered {
                    let mut reply=[0u8;20];reply[8..12].copy_from_slice(&512u32.to_le_bytes());reply[12..].copy_from_slice(&(disk.len() as u64 / 512).to_le_bytes());
                    sys::channel_write(channel,&reply,&[shared]).unwrap();offered=true;continue;
                }
                let status:i64=if h!=0 {-22} else if request[..n]==[3] {0} else if n==13 && matches!(request[0],1|2) {
                    let lba=u64::from_le_bytes(request[1..9].try_into().unwrap());let blocks=u32::from_le_bytes(request[9..13].try_into().unwrap()) as u64;
                    let range=lba.checked_mul(512).zip(blocks.checked_mul(512)).and_then(|(start,len)|start.checked_add(len).map(|end|(start,end,len)));
                    match range {
                        Some((start,end,len)) if blocks!=0 && len<=window.len() as u64 && end<=disk.len() as u64 => {
                            let part=&mut disk[start as usize..end as usize];let buffer=&mut window[..len as usize];
                            if request[0]==1 {buffer.copy_from_slice(part)} else {part.copy_from_slice(buffer)};0
                        }
                        _=>-22,
                    }
                } else {-22};
                if sys::channel_write(channel,&status.to_le_bytes(),&[]).is_err(){return 0}
            }
        }
        _=>panic!("fixture mode"),
    }
}
