//! Finite pager cancellation and live-fault controls; no Linux or disk required.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{rights, vm};
use dross_rt::{
    Handle,
    bootstrap::{self, Bootstrap, Builder},
    println, sys,
};
dross_rt::main!(main);
#[cfg(target_arch = "riscv64")]
const RETURN_SEVEN: &[u8] = &[0x13, 0x05, 0x70, 0x00, 0x67, 0x80, 0x00, 0x00];
#[cfg(target_arch = "aarch64")]
const RETURN_SEVEN: &[u8] = &[0xe0, 0x00, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];
#[cfg(target_arch = "x86_64")]
const RETURN_SEVEN: &[u8] = &[0xb8, 0x07, 0x00, 0x00, 0x00, 0xc3];

fn child(b: Bootstrap) -> i32 {
    let memory = b.handle("memory").unwrap();
    let control = b.handle("control").unwrap();
    let execute = b.value("access") == Some("execute");
    let flags = vm::READ | if execute { vm::EXECUTE } else { 0 };
    let at = sys::vm_map(memory, 0, 4096, 0, flags).unwrap();
    if b.value("operation") == Some("invalid") {
        sys::vm_unmap(at, 4096).unwrap();
    }
    sys::channel_write(control, &at.to_le_bytes(), &[]).unwrap();
    let mut go = [0u8; 1];
    sys::channel_read(control, &mut go, &mut [], sys::after_ms(5000)).unwrap();
    let value = if execute {
        // SAFETY: the no-cancel control supplies addi a0,zero,7; ret. The other
        // cases deliberately test blocked paging or an unmapped instruction.
        let function: extern "C" fn() -> u64 = unsafe { core::mem::transmute(at) };
        function()
    } else {
        // SAFETY: this controlled fixture intentionally exercises the user trap.
        unsafe { (at as *const u64).read_volatile() }
    };
    assert_eq!(value, 7);
    println!("cancel-check: child supplied page returned 7");
    0
}

fn case(b: &Bootstrap, system: Handle, id: u64, execute: bool, operation: &str) {
    let access = if execute { "execute" } else { "read" };
    println!("cancel-check: begin {id} {access} {operation}");
    let account = sys::account_create(system, 64 << 20).unwrap();
    let (pager, pager_server) = sys::channel_create().unwrap();
    let memory = sys::mem_create_paged(4096, pager_server, id).unwrap();
    sys::close(pager_server).unwrap();
    let (control, child_control) = sys::channel_create().unwrap();
    let child_memory = sys::dup(
        memory,
        rights::READ | rights::EXECUTE | rights::MAP | rights::TRANSFER,
    )
    .unwrap();
    let process = bootstrap::spawn_in(
        account,
        b.handle("module/child").unwrap(),
        "pager-child",
        Builder::default()
            .handle("memory", child_memory)
            .handle("control", child_control)
            .value("role", "child")
            .value("access", access)
            .value("operation", operation),
        u64::MAX,
    )
    .unwrap();
    let mut message = [0u8; 16];
    assert_eq!(
        sys::channel_read(control, &mut message, &mut [], sys::after_ms(5000)),
        Ok((8, 0))
    );
    let address = u64::from_le_bytes(message[..8].try_into().unwrap());
    let mut info = [0u64; 3];
    let lookup = sys::raw(
        dross_abi::sys::PROCESS_LOOKUP,
        [process.0 as u64, address, info.as_mut_ptr() as u64, 0, 0, 0],
    );
    if operation == "invalid" {
        assert_eq!(lookup, Err(dross_abi::Error::NotFound));
    } else {
        let view = Handle(lookup.unwrap() as u32);
        assert_eq!(
            info,
            [0, vm::READ | if execute { vm::EXECUTE } else { 0 }, 4096]
        );
        sys::close(view).unwrap();
        println!(
            "cancel-check: valid mapped page before access at {address:#x}, flags={:#x}",
            info[1]
        );
    }
    sys::channel_write(control, &[1], &[]).unwrap();
    if operation != "invalid" {
        assert_eq!(
            sys::channel_read(pager, &mut message, &mut [], sys::after_ms(5000)),
            Ok((16, 0))
        );
        assert_eq!(u64::from_le_bytes(message[..8].try_into().unwrap()), id);
        assert_eq!(u64::from_le_bytes(message[8..].try_into().unwrap()), 0);
        println!("cancel-check: pager request observed {id}, no page supplied yet");
        match operation {
            "cancel" => sys::process_terminate(process, 137).unwrap(),
            "failed" => sys::mem_supply_failed(memory, 0).unwrap(),
            "supply" => {
                let mut bytes = [0u8; 4096];
                if execute {
                    bytes[..RETURN_SEVEN.len()].copy_from_slice(RETURN_SEVEN);
                } else {
                    bytes[..8].copy_from_slice(&7u64.to_le_bytes());
                }
                sys::mem_supply(memory, 0, &bytes).unwrap();
            }
            _ => panic!("unknown controlled operation"),
        }
    }
    let wanted = match operation {
        "supply" => 0,
        "cancel" => 137,
        _ => -1,
    };
    assert_eq!(sys::process_wait(process, sys::after_ms(5000)), Ok(wanted));
    for h in [process, control, memory, pager] {
        sys::close(h).unwrap();
    }
    let end = sys::after_ms(5000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < end {
        sys::yield_now();
    }
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
    sys::close(account).unwrap();
    println!("cancel-check: done {id} {access} {operation} exit={wanted} account=0 PASS");
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    if b.value("role") == Some("child") {
        return child(b);
    }
    let system = b.handle("resource/system").unwrap();
    println!(
        "cancel-check: build {}",
        option_env!("DROSS_BUILD_SHA").unwrap_or("unknown")
    );
    let mut id = 0;
    for operation in ["supply", "cancel", "failed", "invalid"] {
        for execute in [false, true] {
            id += 1;
            case(&b, system, id, execute, operation);
        }
    }
    println!("cancel-check: eight controlled cases and reclamation PASS");
    sys::system_exit(system, 0)
}
