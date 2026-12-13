//! Native ELF constructor ownership, validation and rollback. No filesystem or Unix service.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{Error, Handle, abi::{personality as wire, rights, task, vm}, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);
const PAGE: u64 = 4096;

fn image(bytes: &[u8]) -> Handle {
    let memory = sys::mem_create(PAGE, 0).unwrap();
    if !bytes.is_empty() {
        let mapped = sys::vm_map(memory, 0, PAGE, 0, vm::READ | vm::WRITE).unwrap();
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped as *mut u8, bytes.len()); }
        sys::vm_unmap(mapped, PAGE).unwrap();
    }
    memory
}
fn native_elf(illegal: bool) -> Vec<u8> {
    // A test ELF fixture, consumed by the kernel's ordinary native ELF loader.
    // The fixture exits42 directly; there is no alternative executable loader.
    #[cfg(target_arch = "x86_64")]
    let (machine, mut code) = (62u16, alloc::vec![0xb8, 1, 0, 0, 0x40, 0xbf, 42, 0, 0, 0, 0x0f, 0x05, 0x0f, 0x0b]);
    #[cfg(target_arch = "aarch64")]
    let (machine, mut code) = (183u16, [0xd280_0540u32, 0xd280_0028, 0xf2a8_0008, 0xd400_0001, 0xd420_0000]
        .into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>());
    #[cfg(target_arch = "riscv64")]
    let (machine, mut code) = (243u16, [0x02a0_0513u32, 0x4000_08b7, 0x0018_8893, 0x0000_0073, 0x0010_0073]
        .into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>());
    if illegal {
        #[cfg(target_arch = "x86_64")]
        let mut prefix = alloc::vec![0x0f, 0x0b]; // UD2 at the entry instruction.
        #[cfg(not(target_arch = "x86_64"))]
        let mut prefix = alloc::vec![0, 0, 0, 0]; // Undefined on both ARM and RV.
        prefix.extend_from_slice(&code);
        code = prefix;
    }
    let mut bytes = alloc::vec![0u8; 128 + code.len()];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[24..32].copy_from_slice(&(0x400000u64 + 128).to_le_bytes());
    bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
    bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
    bytes[68..72].copy_from_slice(&5u32.to_le_bytes());
    bytes[80..88].copy_from_slice(&0x400000u64.to_le_bytes());
    let size = bytes.len() as u64;
    bytes[96..104].copy_from_slice(&size.to_le_bytes());
    bytes[104..112].copy_from_slice(&PAGE.to_le_bytes());
    bytes[112..120].copy_from_slice(&PAGE.to_le_bytes());
    bytes[128..].copy_from_slice(&code);
    bytes
}
fn request(image: Handle, boot: Handle, endpoint: Handle) -> task::NativeSpawn {
    let name = "native-spawn-child";
    task::NativeSpawn { version:1, bytes:80, image:image.0 as u64, name:name.as_ptr() as u64,
        name_length:name.len() as u64, bootstrap:boot.0 as u64, cpu:u64::MAX,
        account:0, supervisor:endpoint.0 as u64, toolkit:0 }
}
fn raw(request: &task::NativeSpawn) -> Result<u64, Error> {
    sys::raw(dross_rt::abi::sys::SPAWN_NATIVE_SUPERVISED,
        [request as *const _ as u64, task::NativeSpawn::BYTES, 0, 0, 0, 0])
}
fn preserved(boot: Handle, sender: Handle, receiver: Handle) {
    assert_eq!(sys::mem_size(boot), Ok(PAGE));
    sys::channel_write(sender, b"preserved", &[]).unwrap();
    let mut bytes = [0; 16];
    assert_eq!(sys::channel_read(receiver, &mut bytes, &mut [], sys::after_ms(1000)), Ok((9,0)));
    assert_eq!(&bytes[..9], b"preserved");
}
fn failures(good: Handle, bad: Handle) {
    let boot = sys::mem_create(PAGE, 0).unwrap();
    let (sender, receiver) = sys::channel_create().unwrap();
    let valid = request(good, boot, sender);
    for field in 0..8 {
        let mut invalid = valid;
        match field {
            0 => invalid.version += 1,
            1 => invalid.bytes -= 8,
            2 => invalid.toolkit = 1 << 32,
            3 => invalid.name_length = 65,
            4 => invalid.name_length = 0,
            5 => invalid.cpu = sys::cpu_count() as u64,
            6 => invalid.supervisor = 0,
            7 => invalid.image |= 1 << 32,
            _ => unreachable!(),
        }
        assert!(raw(&invalid).is_err());
        preserved(boot, sender, receiver);
    }
    for borrowed in [valid.image, valid.supervisor] {
        let mut invalid = valid;
        invalid.bootstrap = borrowed;
        assert_eq!(raw(&invalid),Err(Error::InvalidArgs));
        preserved(boot, sender, receiver);
        assert_eq!(sys::mem_size(good),Ok(PAGE));
    }
    for _ in 0..16 {
        assert_eq!(sys::spawn_native_supervised(bad,"bad-elf",Some(boot),u64::MAX,None,sender),Err(Error::BadElf));
        preserved(boot, sender, receiver);
    }
    assert_eq!(sys::spawn_native_supervised(good,"bad-endpoint",Some(boot),u64::MAX,None,bad),Err(Error::WrongType));
    preserved(boot, sender, receiver);
    let endpoint_read = sys::dup(sender, rights::READ).unwrap();
    assert_eq!(sys::spawn_native_supervised(good,"endpoint-rights",Some(boot),u64::MAX,None,endpoint_read),Err(Error::AccessDenied));
    sys::close(endpoint_read).unwrap();
    let image_no_read = sys::dup(good, rights::MAP).unwrap();
    assert_eq!(sys::spawn_native_supervised(image_no_read,"image-rights",Some(boot),u64::MAX,None,sender),Err(Error::AccessDenied));
    sys::close(image_no_read).unwrap();
    let boot_no_transfer = sys::dup(boot, rights::READ).unwrap();
    assert_eq!(sys::spawn_native_supervised(good,"bootstrap-rights",Some(boot_no_transfer),u64::MAX,None,sender),Err(Error::AccessDenied));
    sys::close(boot_no_transfer).unwrap();
    preserved(boot, sender, receiver);
    // This budget fits loader preparation but cannot fund the kernel thread stack.
    // Repeated failure must release any retained endpoint, bootstrap and backing.
    let account = sys::account_child(Handle(0), (1 << 20) + (48 << 10)).unwrap();
    let mut invalid = valid;
    invalid.account = account.0 as u64;
    invalid.bootstrap = account.0 as u64;
    assert_eq!(raw(&invalid),Err(Error::InvalidArgs));
    assert_eq!(sys::account_info(account).unwrap()[0],0);
    preserved(boot, sender, receiver);
    let account_read = sys::dup(account, rights::READ).unwrap();
    assert_eq!(sys::spawn_native_supervised(good,"account-rights",Some(boot),u64::MAX,Some(account_read),sender),Err(Error::AccessDenied));
    sys::close(account_read).unwrap();
    for _ in 0..16 {
        assert_eq!(sys::spawn_native_supervised(good,"low-budget",Some(boot),u64::MAX,Some(account),sender),Err(Error::NoMemory));
        assert_eq!(sys::account_info(account).unwrap()[0],0);
        preserved(boot, sender, receiver);
    }
    sys::close(account).unwrap();
    sys::close(boot).unwrap();
    sys::close(sender).unwrap();
    assert_eq!(sys::channel_read(receiver,&mut [0;1],&mut [],sys::after_ms(1000)),Err(Error::PeerClosed));
    sys::close(receiver).unwrap();
    println!("native-spawn: malformed ELF/ABI/rights and late-budget rollback preserve ownership");
}
fn successful(good: Handle) {
    let account = sys::account_child(Handle(0), 4 << 20).unwrap();
    for _ in 0..8 {
        let boot = sys::mem_create(PAGE,0).unwrap();
        let (sender,receiver) = sys::channel_create().unwrap();
        let child = sys::spawn_native_supervised(good,"native-exit42",Some(boot),u64::MAX,Some(account),sender).unwrap();
        assert_eq!(sys::mem_size(boot),Err(Error::BadHandle));
        assert_eq!(sys::process_wait(child,sys::after_ms(2000)),Ok(42));
        assert_eq!(sys::process_info(child).unwrap().threads,0);
        sys::close(child).unwrap();
        sys::close(sender).unwrap();
        assert_eq!(sys::channel_read(receiver,&mut [0;1],&mut [],sys::after_ms(2000)),Err(Error::PeerClosed));
        sys::close(receiver).unwrap();
        let deadline=sys::after_ms(2000);
        while sys::account_info(account).unwrap()[0]!=0 {
            assert!(sys::clock()<deadline,"native child backing not reclaimed");
            sys::yield_now();
        }
    }
    sys::close(account).unwrap();
    println!("native-spawn: repeated native ELF exit, bootstrap transfer and account reclamation passed");
}
fn first_instruction_fault(faulting: Handle) {
    let account = sys::account_child(Handle(0), 4 << 20).unwrap();
    let (sender, receiver) = sys::channel_create().unwrap();
    let child = sys::spawn_native_supervised(faulting,"native-first-fault",None,u64::MAX,Some(account),sender).unwrap();
    // Only the kernel retains the sender; the child received no bootstrap/capability.
    sys::close(sender).unwrap();
    let mut bytes = [0; wire::CALL_BYTES];
    let mut replies = [Handle(0); 1];
    assert_eq!(sys::channel_read(receiver,&mut bytes,&mut replies,sys::after_ms(2000)),Ok((wire::CALL_BYTES,1)));
    let event = wire::Request::decode(&bytes[..wire::REQUEST_BYTES]).unwrap();
    assert_eq!(event.number,wire::FAULT);
    assert_eq!(event.pid,sys::process_info(child).unwrap().pid);
    assert_ne!(event.tid,0);
    assert_eq!(event.args[3..],[0,0,0]);
    sys::channel_write(replies[0],&wire::header(wire::EXIT,55,1,0),&[]).unwrap();
    sys::close(replies[0]).unwrap();
    assert_eq!(sys::process_wait(child,sys::after_ms(2000)),Ok(55));
    sys::close(child).unwrap();
    assert_eq!(sys::channel_read(receiver,&mut [0;1],&mut [],sys::after_ms(2000)),Err(Error::PeerClosed));
    sys::close(receiver).unwrap();
    let deadline = sys::after_ms(2000);
    while sys::account_info(account).unwrap()[0] != 0 {
        assert!(sys::clock()<deadline);
        sys::yield_now();
    }
    sys::close(account).unwrap();
    println!("native-spawn: first instruction fault reached the preinstalled kernel endpoint");
}
fn main(bootstrap: Handle) -> i32 {
    let _ = Bootstrap::read(bootstrap).unwrap();
    let bad=image(&[]);let good=image(&native_elf(false));
    failures(good,bad);successful(good);
    let faulting = image(&native_elf(true));
    first_instruction_fault(faulting);
    sys::close(faulting).unwrap();
    // Existing unsupervised constructor shares loader/start code and must still work.
    let child=sys::spawn(good,"legacy-native-spawn",None,u64::MAX).unwrap();
    assert_eq!(sys::process_wait(child,sys::after_ms(2000)),Ok(42));
    sys::close(child).unwrap();
    let legacy_alias = sys::dup(good,rights::ALL).unwrap();
    let child = sys::spawn(legacy_alias,"legacy-role-alias",Some(legacy_alias),u64::MAX).unwrap();
    assert_eq!(sys::process_wait(child,sys::after_ms(2000)),Ok(42));
    assert_eq!(sys::mem_size(legacy_alias),Err(Error::BadHandle));
    sys::close(child).unwrap();sys::close(good).unwrap();sys::close(bad).unwrap();
    println!("native-spawn: PASS");
    0
}
