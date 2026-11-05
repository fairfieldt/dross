// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
use deck_wifi::pm::{Op, Reply, Request, State};
use dross_rt::{Error, Handle, println, sys};
pub fn exchange(channel: Handle, op: Op, sequence: u64, ms: u64) -> Result<[u8; 32], Error> {
    let end = sys::after_ms(ms);
    let request = Request { op, sequence }.encode();
    loop {
        match sys::channel_write(channel, &request, &[]) {
            Ok(()) => break,
            Err(Error::ShouldWait) if sys::clock() < end => sys::yield_now(),
            Err(e) => return Err(e),
        }
    }
    let mut bytes = [0; 64];
    let mut handles = [Handle(0); 64];
    let (length, count) = sys::channel_read(channel, &mut bytes, &mut handles, end)?;
    for &handle in &handles[..count] {
        let _ = sys::close(handle);
    }
    let reply = Reply::decode(&bytes[..length]).ok_or(Error::InvalidArgs)?;
    let state = if op == Op::Pause { State::Paused } else { State::Running };
    if count != 0 || reply.op != op as u32 || reply.sequence != sequence || reply.state != state || reply.status != 0 {
        return Err(Error::Busy);
    }
    println!("wifi-pmcheck: op{} sequence{sequence} acknowledged {state:?}", op as u32);
    Ok(bytes[..32].try_into().unwrap())
}
