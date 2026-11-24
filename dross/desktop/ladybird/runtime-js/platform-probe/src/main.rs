extern crate dross_host;
use dross_rt::{sys, Handle, Error};
use ladybird_dross_platform::*;

fn lifeline_transfer() {
    let (token, monitor) = lifeline().unwrap();
    let clone = token.try_clone().unwrap();
    assert!(!monitor.peer_closed().unwrap());
    assert_eq!(sys::channel_write(Handle(token.as_raw() as u32), b"forbidden", &[]), Err(Error::AccessDenied));
    let (sender, receiver) = sys::channel_create().unwrap();
    let raw = token.into_raw();
    sys::channel_write(sender, b"lifetime", &[Handle(raw as u32)]).unwrap();
    drop(clone);
    assert!(!monitor.peer_closed().unwrap(), "in-flight attachments own their endpoint");
    let mut bytes = [0; 16];
    let mut handles = [Handle(0); 1];
    let (n, count) = sys::channel_read(receiver, &mut bytes, &mut handles, sys::after_ms(100)).unwrap();
    assert_eq!((&bytes[..n], count), (&b"lifetime"[..], 1));
    let received = unsafe { OwnedHandle::from_raw(handles[0].0 as i32) };
    let final_copy = received.try_clone().unwrap();
    drop(received);
    assert!(!monitor.peer_closed().unwrap());
    std::thread::spawn(move || drop(final_copy)).join().unwrap();
    assert!(monitor.peer_closed().unwrap(), "last endpoint reference closes the peer");
    sys::close(sender).unwrap();
    sys::close(receiver).unwrap();
    // Dropping the receiving transport also drops attachments never delivered.
    let (token, monitor) = lifeline().unwrap();
    let (sender, receiver) = sys::channel_create().unwrap();
    sys::channel_write(sender, b"undelivered", &[Handle(token.into_raw() as u32)]).unwrap();
    assert!(!monitor.peer_closed().unwrap());
    sys::close(receiver).unwrap();
    assert!(monitor.peer_closed().unwrap());
    sys::close(sender).unwrap();
}

fn code_memory() {
    let code = map_zeroed(PAGE_SIZE, READ | EXECUTE);
    assert!(!code.is_null());
    unsafe {
        assert_ne!(dross_vm_protect(code.cast(), PAGE_SIZE, READ | WRITE | EXECUTE), 0);
        assert_eq!(dross_vm_protect(code.cast(), PAGE_SIZE, READ | WRITE), 0);
        #[cfg(target_arch = "x86_64")]
        let instructions: &[u8] = &[0xb8, 42, 0, 0, 0, 0xc3];
        #[cfg(target_arch = "aarch64")]
        let instructions: &[u8] = &[0x40, 0x05, 0x80, 0x52, 0xc0, 0x03, 0x5f, 0xd6];
        #[cfg(target_arch = "riscv64")]
        let instructions: &[u8] = &[0x13, 0x05, 0xa0, 0x02, 0x67, 0x80, 0, 0];
        core::ptr::copy_nonoverlapping(instructions.as_ptr(), code, instructions.len());
        assert_eq!(dross_vm_protect(code.cast(), PAGE_SIZE, READ | EXECUTE), 0);
        assert_eq!(dross_vm_sync_instruction_cache(code.cast(), instructions.len()), 0);
        assert_eq!(dross_vm_sync_execution(), 0);
        let call: unsafe extern "C" fn() -> u32 = core::mem::transmute(code);
        assert_eq!(call(), 42);
        assert_eq!(dross_vm_release(code.cast(), PAGE_SIZE), 0);
    }
}

#[inline(never)]
fn deep_stack(depth: usize) -> (usize, usize, usize) {
    let mut frame = std::mem::MaybeUninit::<[u8; 8192]>::uninit();
    let bytes = frame.as_mut_ptr().cast::<u8>();
    // Touch both pages, retaining them across the recursive call. No heap
    // allocation can substitute for this test of native stack page faults.
    unsafe {
        bytes.write_volatile(depth as u8);
        bytes.add(4096).write_volatile((depth >> 8) as u8);
        bytes.add(8191).write_volatile(0x5a);
    }
    let (sum, low, high) = if depth == 0 { (0, bytes as usize, bytes as usize) } else { deep_stack(depth - 1) };
    let value = unsafe {
        assert_eq!(bytes.add(8191).read_volatile(), 0x5a);
        usize::from(bytes.read_volatile()) | (usize::from(bytes.add(4096).read_volatile()) << 8)
    };
    assert_eq!(value, depth);
    (sum + value, low.min(bytes as usize), high.max(bytes as usize))
}

fn large_threads() {
    for _ in 0..4 {
        let (sum, low, high) = std::thread::Builder::new().stack_size(64 << 20)
            .spawn(|| deep_stack(4096)).unwrap().join().unwrap();
        assert_eq!(sum, 4096 * 4097 / 2);
        assert!(high - low >= 32 << 20);
    }
    assert!(std::thread::Builder::new().stack_size((64 << 20) + 4096).spawn(|| ()).is_err());
    println!("ladybird-platform: 64 MiB stacks, 32 MiB live recursion and oversized rejection passed");
}

fn delegated_files() {
    if !dross_host::has_files() { return; }
    use std::io::Write;
    std::fs::create_dir_all("history").unwrap();
    let data: Vec<u8> = (0..65537).map(|index| (index % 251) as u8).collect();
    let mut file = std::fs::File::create("history/pending").unwrap();
    file.write_all(&data).unwrap();
    file.sync_all().unwrap();
    drop(file);
    std::fs::rename("history/pending", "history/data").unwrap();
    assert_eq!(std::fs::read("history/data").unwrap(), data);
    std::fs::remove_file("history/data").unwrap();
    std::fs::remove_dir("history").unwrap();
    println!("ladybird-platform: delegated ext4 profile write, sync, rename and reopen passed");
}

fn main() {
    dross_c_runtime::link();
    #[cfg(target_arch = "aarch64")]
    {
        use dross_rt::abi::cpu_features;
        let bits = sys::cpu_features(cpu_features::AARCH64).unwrap();
        assert_ne!(bits & cpu_features::aarch64::NEON, 0);
        assert_eq!(aarch64_cpu_feature("lse"), bits & cpu_features::aarch64::LSE != 0);
        assert_eq!(aarch64_cpu_feature("rdm"), bits & cpu_features::aarch64::RDM != 0);
        assert!(!aarch64_cpu_feature("unknown"));
        assert_eq!(sys::cpu_features(u64::MAX), Err(Error::NotSupported));
        println!("ladybird-platform: native ARM CPU features={bits}");
    }
    let mut first = [0u8; 4097];
    let mut second = [0u8; 4097];
    getrandom::fill(&mut first).unwrap();
    getrandom::fill(&mut second).unwrap();
    assert_ne!(first, second);
    for _ in 0..32 { lifeline_transfer(); }
    code_memory();
    large_threads();
    delegated_files();
    dross_c_runtime::finish();
    println!("ladybird-platform: entropy, transferred lifelines and native RW/RX execution passed");
}
