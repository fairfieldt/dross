// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed read-only state from the existing sole SMC owner. Metadata and a value
//! are separate bounded transactions; GPIO/thermal work runs between them.
use crate::Smc;
use dross_abi::io;
use dross_rt::{Error, Handle, sys};
use powerd::smc::{self, Action, Sampler};

pub fn sample(smc: &mut Smc, sampler: &mut Sampler) {
    match sampler.action(sys::clock()) {
        Some(Action::Metadata(field)) => {
            let info = smc
                .command(u32::from_be_bytes(field.key), 0x13, 0)
                .ok()
                .map(|_| {
                    io::device_fence();
                    core::array::from_fn(|i| io::read8(smc.shared + i as u64))
                });
            sampler.accept_metadata(info, sys::clock());
        }
        Some(Action::Read(field)) => {
            let bytes = smc
                .command(u32::from_be_bytes(field.key), 0x10, field.size as u16)
                .ok()
                .and_then(|reply| smc::inline_value(field, reply));
            sampler.accept_read(
                bytes.as_ref().map(|b| &b[..field.size as usize]),
                sys::clock(),
            );
        }
        None => {}
    }
}

pub fn serve(channel: &mut Option<Handle>, sampler: &Sampler) {
    let Some(endpoint) = *channel else {
        return;
    };
    let mut bytes = [0; smc::REQUEST_BYTES];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let valid = match sys::channel_read(endpoint, &mut bytes, &mut handles, 0) {
        Ok((length, count)) => {
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            smc::parse_request(&bytes[..length], count).is_some_and(|sequence| {
                sys::channel_write(endpoint, &smc::reply(sequence, sampler.snapshot()), &[]).is_ok()
            })
        }
        Err(Error::ShouldWait | Error::TimedOut) => return,
        Err(_) => false,
    };
    if !valid {
        let _ = sys::close(endpoint);
        *channel = None;
    }
}
