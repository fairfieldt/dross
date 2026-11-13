//! The phone's status service: reads the battery through the PMIC's read-only grants and tells the window
//! server, for the touch shell's status bar, as `oscar_desktop::status::Report` lines. Reads only.
//! Bootstrap: `status`, the window server's status channel; `resource/qcom-pmic-{revid,charger,fg}-read`.
//! A sample that fails a read or a check is reported as unknown, and the bar leaves the battery out.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use pmi8998_battery::status::{Battery, Poller};
dross_rt::main!(main);

/// How often the last answer is looked at. The poller itself samples the PMIC every 30 s.
const LOOK_MS: u64 = 5_000;

/// PMIC reads through the kernel's three battery grants, in the order of `pmi8998_battery::GRANTS`.
struct Pmic([Handle; 3]);
impl pmi8998_battery::Reader for Pmic {
    type Error = Error;
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Error> {
        let read = pmi8998_battery::Read { address, bytes: out.len() as u8 };
        let grant = pmi8998_battery::grant_for(read).ok_or(Error::InvalidArgs)?;
        let flat = (pmi8998_battery::SLAVE as u64) << 16 | address as u64;
        let value = sys::pmic(self.0[grant], dross_rt::abi::pmic::READ, flat, out.len() as u64)?;
        out.copy_from_slice(&value.to_le_bytes()[..out.len()]);
        Ok(())
    }
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let Some(status) = boot.handle("status") else {
        println!("phone-status: no status channel");
        return 1;
    };
    let mut grants = [Handle(0); 3];
    for (slot, (name, _, _)) in grants.iter_mut().zip(pmi8998_battery::GRANTS) {
        let Some(handle) = boot.handle(&alloc::format!("resource/{name}")) else {
            println!("phone-status: {name} missing; no battery");
            return 1;
        };
        *slot = handle;
    }
    let mut poller = Poller::new(Pmic(grants));
    let mut told: Option<Option<Battery>> = None;
    loop {
        let answer = poller.answer(sys::clock() / 1_000_000);
        if told != Some(answer) {
            let line = match answer {
                Some(battery) => alloc::format!("battery={}{}", battery.percent, if battery.charging { "+" } else { "" }),
                None => alloc::string::String::from("battery=-"),
            };
            if sys::channel_write(status, line.as_bytes(), &[]).is_err() {
                println!("phone-status: the window server has gone");
                return 0;
            }
            // A change is a percent, or the cable: a line each is a few an hour.
            println!("phone-status: {line}");
            told = Some(answer);
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(LOOK_MS));
    }
}
