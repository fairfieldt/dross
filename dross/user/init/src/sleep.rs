//! Root-only sleep entry. Hold the terminal transition lock and exclude
//! driver launches, forced stops and PCI release until **every** owner has
//! returned to Running. Lost replies retain custody, never restart a driver
//! to see if hardware is still running.
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use dross_rt::{
    Handle,
    initctl::{STATUS_FAILED, STATUS_HALTED, STATUS_TIMED_OUT},
    println, sys,
};
static CHANNEL: AtomicU32 = AtomicU32::new(0);
static SESSION: AtomicBool = AtomicBool::new(false);
// Number of concurrent lifecycle changes, or EXCLUSIVE.
static USERS: AtomicU32 = AtomicU32::new(0);
const EXCLUSIVE: u32 = u32::MAX;
pub fn configure(ch: Handle) {
    CHANNEL.store(ch.0, SeqCst);
}
pub fn session(enabled: bool) {
    SESSION.store(enabled, SeqCst);
}
pub struct Change(bool);
impl Drop for Change {
    fn drop(&mut self) {
        if self.0 {
            USERS.fetch_sub(1, SeqCst);
        }
    }
}
pub fn changing() -> Change {
    if CHANNEL.load(SeqCst) == 0 {
        return Change(false);
    }
    loop {
        if USERS
            .try_update(SeqCst, SeqCst, |v| v.checked_add(1))
            .is_ok()
        {
            return Change(true);
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
    }
}
pub fn retained() -> bool {
    USERS.load(SeqCst) == EXCLUSIVE
}
pub fn request(op: dross_rt::initctl::Op) -> i32 {
    use dross_rt::initctl::Op;
    let check = op == Op::SleepCheck;
    let ch = Handle(CHANNEL.load(SeqCst));
    if ch.0 == 0 || !SESSION.load(SeqCst) {
        return STATUS_FAILED;
    }
    let Some(transition) = crate::unix_power::TRANSITION.try_lock() else {
        return STATUS_FAILED;
    };
    if USERS
        .compare_exchange(0, EXCLUSIVE, SeqCst, SeqCst)
        .is_err()
    {
        return STATUS_FAILED;
    }
    let epoch = sys::clock().max(1);
    let mut b = [0; 16];
    b[..4].copy_from_slice(match op {
        Op::SleepCheck => b"S3CK",
        Op::SleepPark => b"S3PC",
        Op::Sleep => b"S3GO",
        _ => unreachable!(),
    });
    b[8..].copy_from_slice(&epoch.to_le_bytes());
    let mut r = [0; 17];
    // The ordinary VAIO graph is in its final session wait, not still
    // starting new owners. Check again after acquiring the lock.
    let result = if !SESSION.load(SeqCst) || sys::channel_write(ch, &b, &[]).is_err() {
        Some(STATUS_FAILED)
    } else {
        match sys::channel_read(
            ch,
            &mut r,
            &mut [],
            sys::after_ms(if check { 90_000 } else { 1_200_000 }),
        ) {
            Ok((16, 0)) if r[4..16] == b[4..] => match &r[..4] {
                b"S3OK" if check => Some(0),
                b"S3PC" if op == Op::SleepPark => Some(0),
                b"S3UP" if op == Op::Sleep => Some(0),
                b"S3NS" | b"S3NO" => Some(STATUS_FAILED),
                _ => None,
            },
            _ => None,
        }
    };
    if let Some(s) = result {
        USERS.store(0, SeqCst);
        return s;
    }
    if check {
        USERS.store(0, SeqCst);
        return STATUS_TIMED_OUT;
    }
    println!("init: sleep result uncertain; retaining driver and terminal lifecycle locks");
    core::mem::forget(transition);
    STATUS_HALTED
}
