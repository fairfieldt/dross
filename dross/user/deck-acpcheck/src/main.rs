//! Exact0405 config-only fixture. No completion/ready/power endpoint.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::vec::Vec;
use deck_acpcheck::{Error, Reply, Result, Session, Transport};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

dross_rt::main!(main);

struct Native {
    active: Handle,
    quiet: Option<Handle>,
    unexpected: Vec<Handle>,
}
impl Transport for Native {
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn retain_quiet(&mut self) -> Result<()> {
        if self.quiet.is_some() {
            return Err(Error::Transport);
        }
        self.quiet =
            Some(sys::dup(self.active, dross_abi::rights::ALL).map_err(|_| Error::Transport)?);
        Ok(())
    }
    fn exchange(&mut self, bytes: &[u8; 32], deadline_ns: u64) -> Result<Reply> {
        if self.quiet.is_none() || !deck_acpcheck::request_allowed(bytes) {
            return Err(Error::Forbidden);
        }
        sys::channel_write(self.active, bytes, &[]).map_err(|_| Error::Transport)?;
        let mut bytes = alloc::vec![0u8; deck_acpcheck::MAX_REPLY];
        let mut handles = [Handle(0); 16];
        let (n, count) = sys::channel_read(self.active, &mut bytes, &mut handles, deadline_ns)
            .map_err(|e| {
                if e == dross_abi::Error::TimedOut {
                    Error::Timeout
                } else {
                    Error::Transport
                }
            })?;
        // Unexpected capabilities are quarantined too; never close/release them.
        self.unexpected.extend_from_slice(&handles[..count]);
        bytes.truncate(n);
        Ok(Reply {
            bytes,
            handles: count,
        })
    }
    fn observed(&mut self, snapshot: u8, at: u16, width: u8, value: u32) {
        println!("deck-acpcheck: 0405 snapshot{snapshot} cfg{at:03x}/{width}={value:#010x}");
    }
}
fn retain<T>(session: Session<T>) -> ! {
    let _retained = session;
    println!(
        "deck-acpcheck: retaining PCI endpoints/lease until reset; no further traffic or inactivity/PM authority"
    );
    match sys::notify_create() {
        Ok(n) => loop {
            let _ = sys::notify_wait(n, dross_rt::FOREVER);
        },
        Err(_) => loop {
            sys::yield_now();
        },
    }
}
fn main(handle: Handle) -> i32 {
    let bootstrap = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("deck-acpcheck: bootstrap refused {e:?}");
            return 1;
        }
    };
    let _ = sys::close(handle);
    let Some(active) = bootstrap.handle("pci") else {
        println!("deck-acpcheck: private PCI endpoint required");
        return 1;
    };
    let mut session = match Session::new(Native {
        active,
        quiet: None,
        unexpected: Vec::new(),
    }) {
        Ok(s) => s,
        Err(e) => {
            println!("deck-acpcheck: pre-OPEN retention refused {e:?}");
            return 1;
        }
    };
    println!(
        "deck-acpcheck: 0405 config-only cold observation; shared 5s deadline; no mapping or device writes"
    );
    match session.observe() {
        Ok(o) => {
            println!("deck-acpcheck: 0405 first {:?}", o.first.facts());
            println!("deck-acpcheck: 0405 second {:?}", o.second.facts());
            println!(
                "deck-acpcheck: 0405 blockers {:?}; observations only",
                o.blockers
            );
        }
        Err(e) => {
            println!("deck-acpcheck: 0405 observation refused {e:?}; raw partial facts retained")
        }
    }
    retain(session)
}
