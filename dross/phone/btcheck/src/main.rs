//! Bluetooth phone checker (phone/plans/bluetooth.md): one finite stage per
//! boot, chosen in init.conf with `%btcheck-stage=N`. Built so far:
//!
//! Stage 2: acquire the Bluetooth power profile 8 (the wrapper 0 and engine
//! 6 clock votes) from `resource/qcom-bt-power`, then UART_ATTACH, which has
//! the kernel read and print the engine, clock and pin inventory. This
//! program prints the verdict word and exits 0 on PASS, 1 otherwise. It writes
//! nothing; the kernel keeps the votes until the reset.
//!
//! ```text
//! check-timeout 10000
//! native-check btcheck 0 @resource/qcom-bt-power=resource/qcom-bt-power %btcheck-stage=2
//! sleep 5000
//! reboot
//! ```
//!
//! Build from `dross/`:
//! `cargo build --locked --offline --release --manifest-path phone/btcheck/Cargo.toml
//! --target aarch64-unknown-none`, then `python3 rv64/module.py` on the ELF.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
dross_rt::main!(main);

/// UART_ATTACH verdict bits, as kernel qcom_bt_uart.rs defines them.
const PINS_DIFFER: u64 = 1 << 8;
const HANDOFF_OK: u64 = 1 << 9;
const PASS: u64 = 1 << 10;

fn main(handle: Handle) -> i32 {
    let code = match Bootstrap::read(handle) {
        Ok(boot) => match boot.value_u64("btcheck-stage") {
            Some(2) => stage2(&boot),
            Some(n) => {
                println!("btcheck: stage {n} is not built");
                1
            }
            None => {
                println!("btcheck: no btcheck-stage value");
                1
            }
        },
        Err(e) => {
            println!("btcheck: bootstrap refused {e:?}");
            1
        }
    };
    sys::log_written();
    code
}

fn stage2(boot: &Bootstrap) -> i32 {
    let Some(authority) = boot.handle("resource/qcom-bt-power") else {
        println!("btcheck: stage 2 FAIL: no resource/qcom-bt-power");
        return 1;
    };
    let lease = match sys::platform_power_acquire(authority) {
        Ok(lease) => lease,
        Err(e) => {
            println!("btcheck: stage 2 FAIL: clock votes refused {e:?}");
            return 1;
        }
    };
    match sys::uart_attach(lease) {
        Ok(word) => {
            let path = (word & 0xff) as u8 as char;
            println!(
                "btcheck: stage 2 path ({path}), pins {}, attach {}, {}",
                if word & PINS_DIFFER != 0 { "need writing" } else { "as stock" },
                if word & HANDOFF_OK != 0 { "ready" } else { "refused" },
                if word & PASS != 0 { "PASS" } else { "FAIL" }
            );
            if word & PASS != 0 { 0 } else { 1 }
        }
        Err(e) => {
            println!("btcheck: stage 2 FAIL: UART_ATTACH {e:?}");
            1
        }
    }
}
