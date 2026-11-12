extern crate dross_host;
use core::ffi::{c_uint, c_void};
use dross_rt::{Handle, abi::{rights, task, vm}, sys};

unsafe extern "C" {
    fn dross_c_native_vm_check() -> i32;
    fn dross_vm_reserve(hint: *mut c_void, length: usize) -> *mut c_void;
    fn dross_vm_commit(address: *mut c_void, length: usize, protection: c_uint) -> i32;
    fn dross_vm_protect(address: *mut c_void, length: usize, protection: c_uint) -> i32;
    fn dross_vm_decommit(address: *mut c_void, length: usize) -> i32;
    fn dross_vm_release(address: *mut c_void, length: usize) -> i32;
    fn dross_vm_sync_instruction_cache(address: *const c_void, length: usize) -> i32;
    fn dross_vm_sync_execution() -> i32;
}
const PAGE: usize = 4096;
const RW: u32 = (vm::READ | vm::WRITE) as u32;
const RX: u32 = (vm::READ | vm::EXECUTE) as u32;

fn bounds(expected: usize) {
    let marker = 0u8;
    let (low, high) = sys::thread_stack_bounds().unwrap();
    assert_eq!(high - low, expected as u64);
    assert!((low..high).contains(&(&marker as *const _ as u64)));
    // Neither adjacent address is part of this registered allocation.
    assert_eq!(low % PAGE as u64, 0);
    assert_eq!(high % PAGE as u64, 0);
}

fn sparse_and_fixed() {
    // SpiderMonkey's x86 executable arena; other targets have smaller VA limits.
    let length = if cfg!(target_arch = "x86_64") { 2044 << 20 } else { 64 << 20 };
    let before = sys::account_info(Handle(0)).unwrap()[0];
    let address = unsafe { dross_vm_reserve(core::ptr::null_mut(), length) };
    assert!(!address.is_null());
    let after = sys::account_info(Handle(0)).unwrap()[0];
    assert!(after.saturating_sub(before) < 1 << 20, "sparse reservation charged data backing");
    let start = address as usize;
    // Keep the middle reservation while releasing alignment excess on both sides.
    assert_eq!(unsafe { dross_vm_release(address, 3 * PAGE) }, 0);
    assert_eq!(unsafe { dross_vm_release((start + length - 5 * PAGE) as *mut _, 5 * PAGE) }, 0);
    assert_eq!(unsafe { dross_vm_reserve(address, 3 * PAGE) }, address);
    assert_eq!(unsafe { dross_vm_release(address, 3 * PAGE) }, 0);
    let chunk = (start + (length / 2) / PAGE * PAGE) as *mut c_void;
    assert_eq!(unsafe { dross_vm_commit(chunk, 64 << 10, RW) }, 0);
    unsafe { core::ptr::write_bytes(chunk.cast::<u8>(), 0x79, 64 << 10); }
    assert_eq!(unsafe { dross_vm_decommit(chunk, 64 << 10) }, 0);
    assert!(unsafe { dross_vm_reserve(chunk, 64 << 10) }.is_null());
    assert_eq!(unsafe { dross_vm_commit(chunk, 64 << 10, RW) }, 0);
    assert!(unsafe { core::slice::from_raw_parts(chunk.cast::<u8>(), 64 << 10) }.iter().all(|&b| b == 0));
    assert_eq!(unsafe { dross_vm_release((start + 3 * PAGE) as *mut _, length - 8 * PAGE) }, 0);
    println!("native-vm: sparse bytes={length}, reservation charge={}", after.saturating_sub(before));
}

fn capability_boundaries() {
    let memory = sys::mem_create(2 * PAGE as u64, 0).unwrap();
    let original = sys::vm_map(memory, 0, 2 * PAGE as u64, 0, vm::READ | vm::WRITE).unwrap();
    unsafe { (original as *mut u64).write(0x1234_5678); }
    sys::vm_unmap(original, 2 * PAGE as u64).unwrap();
    let read_only = sys::dup(memory, rights::READ | rights::MAP).unwrap();
    let mixed = unsafe { dross_vm_reserve(core::ptr::null_mut(), 3 * PAGE) } as u64;
    assert_ne!(mixed, 0);
    assert_eq!(unsafe { dross_vm_commit(mixed as *mut _, PAGE, RW) }, 0);
    unsafe { (mixed as *mut u64).write(0xfeed); }
    assert_eq!(unsafe { dross_vm_release((mixed + PAGE as u64) as *mut _, 2 * PAGE) }, 0);
    sys::vm_map(read_only, 0, 2 * PAGE as u64, mixed + PAGE as u64, vm::READ).unwrap();
    sys::close(read_only).unwrap();
    // A mixed native/delegated request must fail before changing its native prefix.
    assert_eq!(unsafe { dross_vm_decommit(mixed as *mut _, 3 * PAGE) }, -1);
    assert_eq!(unsafe { (mixed as *const u64).read() }, 0xfeed);
    let delegated = mixed + PAGE as u64;
    assert_eq!(unsafe { (delegated as *const u64).read() }, 0x1234_5678);
    assert_eq!(unsafe { dross_vm_protect(delegated as *mut _, PAGE, vm::READ as u32) }, 0);
    assert_eq!(unsafe { dross_vm_protect(delegated as *mut _, 2 * PAGE, RW) }, -1);
    assert_eq!(unsafe { dross_vm_decommit(delegated as *mut _, PAGE) }, -1);
    assert_eq!(unsafe { dross_vm_release(mixed as *mut _, 3 * PAGE) }, 0);
    sys::close(memory).unwrap();

    let address = unsafe { dross_vm_reserve(core::ptr::null_mut(), 2 * PAGE) } as u64;
    assert_eq!(unsafe { dross_vm_commit(address as *mut _, 2 * PAGE, RW) }, 0);
    unsafe { (address as *mut u64).write(0xabba); }
    let (backing, offset, _) = sys::vm_memory(address).unwrap();
    let alias = sys::vm_map(backing, offset, PAGE as u64, 0, vm::READ | vm::WRITE).unwrap();
    sys::close(backing).unwrap();
    assert_eq!(unsafe { dross_vm_decommit(address as *mut _, PAGE) }, 0);
    assert_eq!(unsafe { (alias as *const u64).read() }, 0xabba);
    assert_eq!(unsafe { dross_vm_commit(address as *mut _, PAGE, RW) }, 0);
    assert_eq!(unsafe { (address as *const u64).read() }, 0);
    assert_eq!(unsafe { (alias as *const u64).read() }, 0xabba);
    assert_eq!(unsafe { dross_vm_decommit(alias as *mut _, PAGE) }, -1);
    sys::vm_unmap(alias, PAGE as u64).unwrap();
    assert_eq!(unsafe { dross_vm_release(address as *mut _, 2 * PAGE) }, 0);
}

fn executable_transitions() {
    let address = unsafe { dross_vm_reserve(core::ptr::null_mut(), PAGE) };
    assert!(!address.is_null());
    let run: extern "C" fn() -> u32 = unsafe { core::mem::transmute(address) };
    for value in [42u32, 43] {
        assert_eq!(unsafe { dross_vm_commit(address, PAGE, RW) }, 0);
        #[cfg(target_arch = "x86_64")]
        let code = [0xb8, value as u8, 0, 0, 0, 0xc3].to_vec();
        #[cfg(target_arch = "aarch64")]
        let code = [(0x5280_0000 | value << 5).to_le_bytes(), 0xd65f_03c0u32.to_le_bytes()].concat();
        #[cfg(target_arch = "riscv64")]
        let code = [(value << 20 | 0x513).to_le_bytes(), 0x0000_8067u32.to_le_bytes()].concat();
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), address.cast(), code.len()); }
        assert_eq!(unsafe { dross_vm_protect(address, PAGE, RX) }, 0);
        let (memory, _, _) = sys::vm_memory(address as u64).unwrap();
        assert!(sys::vm_map(memory, 0, PAGE as u64, 0, vm::READ | vm::WRITE).is_err());
        sys::close(memory).unwrap();
        assert_eq!(run(), value);
    }
    assert_eq!(unsafe { dross_vm_release(address, PAGE) }, 0);
}

fn cache_boundaries() {
    assert_eq!(unsafe { dross_vm_sync_instruction_cache(core::ptr::null(), 0) }, 0);
    assert_eq!(unsafe { dross_vm_sync_execution() }, 0);
    let address = unsafe { dross_vm_reserve(core::ptr::null_mut(), 2 * PAGE) };
    assert!(!address.is_null());
    assert_eq!(unsafe { dross_vm_commit(address, PAGE, RW) }, 0);
    // A cache flush never confers execute authority on a writable range.
    assert_eq!(unsafe { dross_vm_sync_instruction_cache(address, 8) }, -1);
    assert_eq!(unsafe { dross_vm_protect(address, PAGE, RX) }, 0);
    assert_eq!(unsafe { dross_vm_sync_instruction_cache(address.cast::<u8>().add(1).cast(), 7) }, 0);
    // Validate the complete range before doing cache work, including holes and overflow.
    assert_eq!(unsafe { dross_vm_sync_instruction_cache(address.cast::<u8>().add(PAGE - 1).cast(), 2) }, -1);
    assert_eq!(unsafe { dross_vm_sync_instruction_cache((dross_rt::abi::USER_TOP - 2) as *const _, 8) }, -1);
    assert_eq!(unsafe { dross_vm_sync_instruction_cache((usize::MAX - 2) as *const _, 8) }, -1);
    assert_eq!(sys::vm_control(task::SYNC_ICACHE, address as u64, 8, 1), Err(dross_rt::Error::InvalidArgs));
    assert_eq!(sys::vm_control(task::SYNC_ICACHE, address as u64, 0, 0), Err(dross_rt::Error::InvalidArgs));
    assert_eq!(sys::vm_control(task::SYNC_EXECUTION, 1, 0, 0), Err(dross_rt::Error::InvalidArgs));
    assert_eq!(sys::vm_control(task::SYNC_EXECUTION, 0, 1, 0), Err(dross_rt::Error::InvalidArgs));
    assert_eq!(sys::vm_control(task::SYNC_EXECUTION, 0, 0, 1), Err(dross_rt::Error::InvalidArgs));
    assert_eq!(unsafe { dross_vm_release(address, 2 * PAGE) }, 0);
    assert_eq!(unsafe { dross_vm_sync_instruction_cache(address, 8) }, -1);
    println!("native-vm: cache range/permission/overflow/barrier bounds passed");
}

#[cfg(target_arch = "aarch64")]
fn cross_cpu_publication() {
    use core::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    if sys::cpu_count() < 2 {
        println!("native-vm: aarch64 cross-CPU cache test requires at least two CPUs");
        return;
    }
    const ROUNDS: u32 = 128;
    struct Shared {
        address: usize,
        published: AtomicU32,
        consumed: AtomicU32,
    }
    fn wait(word: &AtomicU32, value: u32) {
        // Do not let a reader-side syscall/ERET provide the synchronization
        // under test. Failed waits have a finite poll bound and the VM deadline.
        for _ in 0..500_000_000u32 {
            if word.load(Ordering::Acquire) == value { return; }
            core::hint::spin_loop();
        }
        panic!("cache publication poll bound");
    }
    let address = unsafe { dross_vm_reserve(core::ptr::null_mut(), PAGE) };
    assert!(!address.is_null());
    let shared = Arc::new(Shared { address: address as usize,
        published: AtomicU32::new(0), consumed: AtomicU32::new(0) });
    let state = shared.clone();
    let reader = dross_rt::thread::spawn_joinable(1, move || {
        // SAFETY: the writer publishes only RX code, never changes it until
        // this reader acknowledges, and the allocation outlives both joins.
        let run: extern "C" fn() -> u32 = unsafe { core::mem::transmute(state.address) };
        for value in 1..=ROUNDS {
            wait(&state.published, value);
            for _ in 0..64 { assert_eq!(run(), value, "stale AArch64 instructions on reader CPU"); }
            state.consumed.store(value, Ordering::Release);
        }
    }).unwrap();
    let state = shared.clone();
    let writer = dross_rt::thread::spawn_joinable(0, move || {
        let address = state.address as *mut c_void;
        for value in 1..=ROUNDS {
            wait(&state.consumed, value - 1);
            assert_eq!(unsafe { dross_vm_commit(address, PAGE, RW) }, 0);
            let code = [(0x5280_0000 | value << 5).to_le_bytes(), 0xd65f_03c0u32.to_le_bytes()].concat();
            unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), address.cast(), code.len()); }
            assert_eq!(unsafe { dross_vm_protect(address, PAGE, RX) }, 0);
            assert_eq!(unsafe { dross_vm_sync_instruction_cache(address, code.len()) }, 0);
            assert_eq!(unsafe { dross_vm_sync_execution() }, 0);
            state.published.store(value, Ordering::Release);
        }
        wait(&state.consumed, ROUNDS);
    }).unwrap();
    // Explicit CPU placement is an immutable singleton affinity in THREAD_START.
    assert_eq!(sys::thread_affinity(writer.as_handle()).unwrap(), 1);
    assert_eq!(sys::thread_affinity(reader.as_handle()).unwrap(), 2);
    writer.join().unwrap(); reader.join().unwrap();
    assert_eq!(shared.consumed.load(Ordering::Acquire), ROUNDS);
    assert_eq!(unsafe { dross_vm_release(address, PAGE) }, 0);
    println!("native-vm: aarch64 cache publication writer=0 reader=1 rounds={ROUNDS} calls={}", ROUNDS * 64);
}

fn main() {
    dross_c_runtime::link();
    bounds(1 << 20);
    std::thread::Builder::new().stack_size(384 << 10).spawn(|| bounds(384 << 10)).unwrap().join().unwrap();
    assert_eq!(unsafe { dross_c_native_vm_check() }, 0);
    sparse_and_fixed();
    capability_boundaries();
    executable_transitions();
    cache_boundaries();
    #[cfg(target_arch = "aarch64")]
    cross_cpu_publication();
    // The raw wrapper retains operation validation, not another process's authority.
    assert!(sys::vm_control(task::RESERVE, 0, PAGE as u64, 1).is_err());
    println!("native-vm: PASS");
    dross_c_runtime::finish();
}
