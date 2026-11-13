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
        Some("bootstrap-observe") => {
            use dross_rt::{boot_state,deadline::{Deadline,Duration},owned::OwnedHandle,
                protocol::{directory::{Client,ENDPOINT_RIGHTS},schema::PROTOCOL_FILES,filesystem::{Directory,open_flags}}};
            let deadline=Deadline::from_now(Duration::from_secs(30));
            let mut broker=Client::new(unsafe {OwnedHandle::from_raw(b.handle("services").unwrap())});
            let endpoint=broker.connect("files",PROTOCOL_FILES,ENDPOINT_RIGHTS,deadline).unwrap().endpoint;
            let mut files=Directory::new(endpoint).unwrap();
            let mut directory=files.open_directory(".dross-boot",true,deadline).unwrap();
            let state=boot_state::load(&mut directory,deadline).unwrap();
            assert_ne!(state.identity(),&[0;32]);assert!(state.settings().is_empty());
            if b.value("phase")==Some("before") {
                let mut saved=directory.open("expected-id",open_flags::WRITE|open_flags::CREATE|open_flags::EXCLUSIVE,deadline).unwrap();
                saved.write_all(0,state.identity(),deadline).unwrap();saved.sync(deadline).unwrap();
            } else {
                let mut saved=directory.open("expected-id",open_flags::READ,deadline).unwrap();
                assert_eq!(&saved.read_to_end(32,deadline).unwrap(),state.identity());
                let mut corrupt=directory.open("bootstrap.state",open_flags::WRITE|open_flags::TRUNCATE,deadline).unwrap();
                corrupt.write_all(0,b"corrupt",deadline).unwrap();corrupt.sync(deadline).unwrap();
            }
            println!("boot state: actual broker/bootstrap {} PASS",b.value("phase").unwrap());0
        }
        Some("boot-state") => {
            assert_eq!(b.value_u64("boot-epoch"),Some(1700000000));
            use dross_rt::{boot_state, deadline::{Deadline,Duration}, owned::OwnedHandle,
                protocol::filesystem::{Directory,FileError,open_flags}};
            let deadline = Deadline::from_now(Duration::from_secs(30));
            let mut root = Directory::new(unsafe {OwnedHandle::from_raw(b.handle("files").unwrap())}).unwrap();
            root.create_directory("state",deadline).unwrap();
            let mut directory = root.open_directory("state",true,deadline).unwrap();
            let mut first = boot_state::load_or_create(&mut directory,deadline,|bytes| {
                sys::random(bytes).map_err(|_|FileError::Failed)
            }).unwrap();
            let id = *first.identity();
            boot_state::save_settings(&mut directory,&mut first,b"locale=en-US\nscale=2\n",deadline).unwrap();
            drop(directory);
            let mut directory = root.open_directory("state",true,deadline).unwrap();
            let next = boot_state::load_or_create(&mut directory,deadline,|_|panic!("identity regenerated")).unwrap();
            assert_eq!(next.identity(),&id);assert_eq!(next.settings(),b"locale=en-US\nscale=2\n");
            assert_eq!(directory.info("bootstrap.state",deadline).unwrap().mode & 0o777,0o600);
            let mut pending = directory.open("bootstrap.pending",open_flags::WRITE|open_flags::CREATE|open_flags::EXCLUSIVE,deadline).unwrap();
            pending.write_all(0,b"interrupted",deadline).unwrap();drop(pending);
            assert_eq!(boot_state::save_settings(&mut directory,&mut first,b"changed",deadline),Err(FileError::Exists));
            assert_eq!(boot_state::load(&mut directory,deadline).unwrap(),next);
            directory.remove("bootstrap.pending",deadline).unwrap();
            let mut readonly = root.open_directory("state",false,deadline).unwrap();
            assert_eq!(boot_state::load(&mut readonly,deadline).unwrap(),next);
            assert_eq!(boot_state::save_settings(&mut readonly,&mut first,b"changed",deadline),Err(FileError::Denied));
            root.create_directory("corrupt",deadline).unwrap();
            let mut corrupt = root.open_directory("corrupt",true,deadline).unwrap();
            corrupt.open("bootstrap.state",open_flags::WRITE|open_flags::CREATE,deadline).unwrap().write_all(0,b"bad",deadline).unwrap();
            assert_eq!(boot_state::load_or_create(&mut corrupt,deadline,|_|panic!("corruption regenerated identity")),Err(FileError::Invalid));
            println!("boot state: production Files reopen identity/settings, permissions, stale pending, readonly and corruption PASS");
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
