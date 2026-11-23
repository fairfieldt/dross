//! Filesystems named by init.conf get private shutdown endpoints.

use alloc::{string::String, vec::Vec};
use dross_abi::{Error, storage_shutdown as wire};
use dross_rt::{Handle, Lock, println, sys};

static FILESYSTEMS: Lock<Vec<(String, Result<Handle, Error>)>> = Lock::new(Vec::new());

pub fn expect(name: &str, wired: bool) -> Option<Handle> {
    let (ours, theirs) = if wired {
        match sys::channel_create() {
            Ok((ours, theirs)) => (Ok(ours), Some(theirs)),
            Err(error) => (Err(error), None),
        }
    } else {
        (Err(Error::NotFound), None)
    };
    FILESYSTEMS.with(|filesystems| filesystems.push((name.into(), ours)));
    theirs
}

/// Share the absolute deadline across participants, reserving a turn for the legacy
/// adapter on mixed images. Each endpoint gets one request and a fresh reply channel.
pub fn finish(deadline: u64, expect_unix: bool) -> bool {
    let filesystems = FILESYSTEMS.with(|filesystems| filesystems.clone());
    let turns = filesystems.len() as u64 + u64::from(expect_unix);
    let mut complete = true;
    for (index, (name, control)) in filesystems.into_iter().rev().enumerate() {
        let now = sys::clock();
        let until = now + deadline.saturating_sub(now) / (turns - index as u64);
        let result = control.and_then(|control| drain(control, until));
        match result {
            Ok(report) if report.status() == 0 => println!("power: filesystem {name} drained"),
            Ok(report) => {
                println!("power: filesystem {name} drain incomplete ({report:?})");
                complete = false;
            }
            Err(error) => {
                println!("power: filesystem {name} drain incomplete ({error:?})");
                complete = false;
            }
        }
    }
    complete
}

fn drain(control: Handle, deadline: u64) -> Result<wire::Report, Error> {
    if sys::clock() >= deadline {
        return Err(Error::TimedOut);
    }
    let (reply, theirs) = sys::channel_create()?;
    let result = match sys::channel_write(control, &wire::request(deadline), &[theirs]) {
        Ok(()) => {
            let mut bytes = [0; wire::REPLY_BYTES];
            sys::channel_read(reply, &mut bytes, &mut [], deadline).and_then(|(n, h)| {
                wire::Report::decode(&bytes[..n], h).ok_or(Error::InvalidArgs)
            })
        }
        Err(error) => {
            let _ = sys::close(theirs);
            Err(error)
        }
    };
    let _ = sys::close(reply);
    result
}
