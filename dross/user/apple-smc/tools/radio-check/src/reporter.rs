//! Trusted read-only reporter: exactly one restricted channel, ReadState only.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use smc_radio_check::radio::{Client, ClientError};
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("radio reporter bootstrap");
    assert_eq!(
        b.handles.len(),
        1,
        "radio reporter has only one private channel"
    );
    let mut client = Client::new(b.handle("radio").expect("private radio status endpoint"))
        .expect("radio reporter channel authority");
    match client.read_state(sys::after_ms(1000)) {
        Ok(observation) => {
            println!(
                "SMC radio reporter: ReadState raw_mode={:#x} raw_level={:#x} output={} high={} started_ns={} finished_ns={}",
                observation.raw_mode,
                observation.raw_level,
                observation.output(),
                observation.high(),
                observation.started_ns,
                observation.finished_ns
            );
            sys::log(
                "SMC radio reporter: report completed; no EnsureOn, PERST or radio-readiness claim",
            );
            0
        }
        Err(ClientError::Rejected { status, uncertain }) => {
            println!(
                "SMC radio reporter: ReadState unavailable status={status:?} uncertain={uncertain}; no observation or retry"
            );
            // Canonically classified unavailability is a completed report,
            // never device/metadata acceptance. Root records the exact class.
            0
        }
        Err(error) => {
            println!("SMC radio reporter: ReadState transport/protocol loss {error:?}; no retry");
            2
        }
    }
}
