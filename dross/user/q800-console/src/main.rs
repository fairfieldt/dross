//! Native Z8530 console service for the Quadra bring-up profile. Init passes
//! only the SCC memory capability; the scheduler timer and other MMIO stay private.
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering::SeqCst};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, service::Service, sys, thread};

dross_rt::main!(main, stack = 32 * 1024);

struct Console {
    ctrl: *const u8,
    data: *mut u8,
}

impl Console {
    fn put(&self, b: u8) {
        unsafe {
            while self.ctrl.read_volatile() & 4 == 0 {
                core::hint::spin_loop();
            }
            self.data.write_volatile(b);
        }
    }

    fn write(&self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' { self.put(b'\r'); }
            self.put(b);
        }
    }

    fn get(&self, service: &Service) -> Option<u8> {
        loop {
            if service.stop_requested() { return None; }
            if unsafe { self.ctrl.read_volatile() } & 1 != 0 {
                return Some(unsafe { self.data.read_volatile() });
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn execute(&self, line: &[u8]) -> bool {
        let text = core::str::from_utf8(line).unwrap_or("").trim();
        let (cmd, arg) = text.split_once(' ').unwrap_or((text, ""));
        match cmd {
            "" => {},
            "uname" => self.write(b"Dross m68k 68040 QEMU Quadra 800 (shared kernel)\n"),
            "help" => self.write(b"Commands: help, uname, echo TEXT, sleep, check, restart\n"),
            "echo" => {
                self.write(arg.as_bytes());
                self.write(b"\n");
            },
            "sleep" => {
                let now = sys::clock();
                thread::sleep(Duration::from_millis(50));
                self.write(if sys::clock() > now { b"timer woke a sleeping native task\n" } else { b"timer FAILED\n" });
            }
            "check" => {
                let before = 0x1122_3344_ffff_ffff;
                let word = AtomicU64::new(before);
                let ok = word.fetch_add(1, SeqCst) == before
                    && word.compare_exchange(before, 0, SeqCst, SeqCst) == Err(before + 1)
                    && word.compare_exchange(before + 1, 0, SeqCst, SeqCst) == Ok(before + 1)
                    && word.load(SeqCst) == 0;
                self.write(if ok { b"native 64-bit atomics passed\n" } else { b"atomics FAILED\n" });
            }
            "restart" => {
                self.write(b"leaving console service; init will restart it\n");
                return false;
            }
            _ => self.write(b"unknown command\n"),
        }
        true
    }
}

fn main(boot: Handle) -> i32 {
    let boot = Bootstrap::read(boot).expect("console bootstrap");
    let service = Service::from(&boot);
    let scc = boot.handle("scc").expect("no SCC capability");
    let page = sys::vm_map(scc, 0, 4096, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
        .expect("SCC map") as usize;
    let console = Console { ctrl: (page + 0x22) as *const u8, data: (page + 0x26) as *mut u8 };
    console.write(b"q800-console: native serial shell ready\n");
    let mut line = [0u8; 128];
    let mut after_cr = false;
    loop {
        console.write(b"dross-q800> ");
        let mut len = 0;
        loop {
            let Some(byte) = console.get(&service) else { return 0; };
            if after_cr && byte == b'\n' {
                after_cr = false;
                continue;
            }
            after_cr = byte == b'\r';
            match byte {
                b'\n' | b'\r' => { console.write(b"\n"); break; },
                8 | 127 if len != 0 => { len -= 1; console.write(b"\x08 \x08"); },
                32..=126 if len != line.len() => { line[len] = byte; len += 1; console.put(byte); },
                _ => {},
            }
        }
        if !console.execute(&line[..len]) { return 0; }
    }
}
