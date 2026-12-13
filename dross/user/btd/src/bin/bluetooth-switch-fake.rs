//! acpid's `bluetooth` channel (user/acpid/src/wire.rs) where QEMU's pc has no SPIC: answers `BTQ1` with the state and
//! `BTS1` by taking the new one, and says each switch in its log ("bluetooth-switch-fake: power on" or "off"), which
//! tests/usbredir-csr.py watches to plug its CSR module in and pull it out, as root port 2 sees the real one come and
//! go. Bootstrap: `bluetooth`, the channel btd holds as `power`; `%on=1` to start on (default off, as acpid's).
#![no_std]
#![no_main]
extern crate alloc;
use btd::parse_reply;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, deadline::Duration, println, sys};
dross_rt::main!(main, stack = 16 << 10);

fn reply(on: bool) -> [u8; 12] {
    let mut r = *b"BTV1\0\0\0\0\0\0\0\0";
    r[8] = on as u8;
    debug_assert_eq!(parse_reply(&r), Some(Ok(on)));
    r
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bluetooth-switch-fake bootstrap");
    let _ = sys::close(boot);
    let Some(channel) = b.handle("bluetooth") else {
        println!("bluetooth-switch-fake: no bluetooth channel");
        return 1;
    };
    let mut on = b.value("on") == Some("1");
    println!("bluetooth-switch-fake: serving; power {}", if on { "on" } else { "off" });
    let mut bytes = [0u8; 64];
    let mut handles = [Handle(0); 4];
    loop {
        match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Ok((n, count)) => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
                let request = &bytes[..n];
                let answer = match request {
                    b"BTQ1\0\0\0\0" => reply(on),
                    [b'B', b'T', b'S', b'1', v @ (0 | 1), 0, 0, 0] => {
                        on = *v == 1;
                        println!("bluetooth-switch-fake: power {}", if on { "on" } else { "off" });
                        reply(on)
                    }
                    // acpid's answer to a request it doesn't know: EINVAL, the state unchanged.
                    _ => {
                        let mut r = reply(on);
                        r[4..8].copy_from_slice(&(-22i32).to_le_bytes());
                        r
                    }
                };
                if sys::channel_write(channel, &answer, &[]).is_err() {
                    println!("bluetooth-switch-fake: btd's channel failed");
                    return 1;
                }
            }
            Err(Error::ShouldWait | Error::TimedOut) => dross_rt::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                println!("bluetooth-switch-fake: {e:?}");
                return 1;
            }
        }
    }
}
