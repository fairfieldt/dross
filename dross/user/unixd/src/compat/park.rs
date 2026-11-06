use crate::process::Process;
use dross_abi::Error;
use dross_rt::sys;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkError {
    Changed,
    TimedOut,
    Killed,
    Interrupted,
    Fault,
    NoMemory,
}
pub fn wake(p: &Process, address: u64, count: u64) -> Result<u64, ParkError> {
    sys::raw(89, [p.handle().0 as u64, address, count, 0, 0, 0]).map_err(convert)
}
pub fn wait(
    p: &Process,
    address: u64,
    value: u32,
    deadline: u64,
    interrupted: impl Fn() -> bool,
) -> Result<(), ParkError> {
    if interrupted() {
        return Err(ParkError::Interrupted);
    }
    let thread = crate::sched::current();
    let n = thread
        .notification
        .handle()
        .map_err(|_| ParkError::Killed)?;
    let _ = sys::notify_wait(n, 0);
    if interrupted() {
        return Err(ParkError::Interrupted);
    }
    let _sleeping = crate::sched::sleeping();
    sys::raw(
        88,
        [
            p.handle().0 as u64,
            address,
            value as u64,
            deadline,
            1,
            n.0 as u64,
        ],
    )
    .map(|_| ())
    .map_err(convert)
}
fn convert(error: Error) -> ParkError {
    match error {
        Error::Busy => ParkError::Changed,
        Error::TimedOut => ParkError::TimedOut,
        Error::ShouldWait => ParkError::Interrupted,
        Error::NoMemory | Error::NoResources => ParkError::NoMemory,
        Error::PeerClosed => ParkError::Killed,
        _ => ParkError::Fault,
    }
}
