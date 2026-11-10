//! timerfd: a timer read as a descriptor, which counts how many times it has expired since it was last read.
//! Expirations are counted from the deadlines themselves whenever the timer is looked at, so a read or gettime is exact;
//! a native timer only wakes whoever polls or waits on it.
use super::super::fs::{File, Kind, POLLIN};
use super::*;
use crate::timer::Timer;

const O_NONBLOCK: u32 = 0o4000;
const O_CLOEXEC: u32 = 0o2000000;

const TFD_TIMER_ABSTIME: u64 = 1;
const TFD_TIMER_CANCEL_ON_SET: u64 = 2;

#[derive(Default)]
struct State {
    /// When it next expires, in the scheduler clock; 0 when disarmed.
    deadline_ns: u64,
    interval_ns: u64,
    /// Expirations not yet read.
    expirations: u64,
}

impl State {
    /// Counts the expirations up to `now`.
    fn settle(&mut self, now: u64) {
        if self.deadline_ns == 0 || now < self.deadline_ns {
            return;
        }
        if self.interval_ns == 0 {
            self.expirations = self.expirations.saturating_add(1);
            self.deadline_ns = 0;
        } else {
            let periods = (now - self.deadline_ns) / self.interval_ns + 1;
            self.expirations = self.expirations.saturating_add(periods);
            self.deadline_ns = self
                .deadline_ns
                .saturating_add(periods.saturating_mul(self.interval_ns));
        }
    }

    fn remaining(&self, now: u64) -> u64 {
        if self.deadline_ns == 0 {
            0
        } else {
            self.deadline_ns.saturating_sub(now).max(1)
        }
    }
}

pub struct TimerFd {
    /// The clock that absolute times are given in.
    clock: u64,
    state: WaitCell<State>,
    /// Made when first armed.
    timer: Mutex<Option<Arc<Timer>>>,
}

impl TimerFd {
    /// Arms the native timer for the next deadline, if there is one, to wake pollers then.
    fn arm(self: &Arc<Self>, deadline: u64) -> Result<(), Errno> {
        let mut timer = self.timer.lock();
        if deadline == 0 {
            if let Some(timer) = timer.as_ref() {
                let _ = timer.cancel();
            }
            return Ok(());
        }
        if timer.is_none() {
            let made = Timer::new().map_err(|_| ENOMEM)?;
            let owner = Arc::downgrade(self);
            made.on_expire(Arc::new(move || {
                if let Some(owner) = owner.upgrade() {
                    owner.expired();
                }
            }));
            *timer = Some(made);
        }
        timer.as_ref().unwrap().arm(deadline).map_err(|_| ENOMEM)
    }

    fn expired(self: &Arc<Self>) {
        let next = self.state.update(|state| {
            state.settle(time::now_ns());
            state.deadline_ns
        });
        let _ = self.arm(next);
    }

    pub fn poll(&self, me: &Arc<dyn sched::Waiter>, events: u16) -> u16 {
        self.state.poll(me, |state| {
            state.settle(time::now_ns());
            if state.expirations > 0 { POLLIN & events } else { 0 }
        })
    }

    pub fn unpoll(&self, me: &Arc<dyn sched::Waiter>) {
        self.state.unregister(me)
    }

    /// Takes the count of expirations, waiting for one unless `nonblocking`.
    pub fn read(&self, nonblocking: bool) -> Result<u64, Errno> {
        loop {
            // Wait no longer than the next deadline, so as not to depend on the native timer's wakeup.
            let deadline = if nonblocking {
                0
            } else {
                match self.state.with(|state| state.deadline_ns) {
                    0 => u64::MAX,
                    at => at,
                }
            };
            let taken = self.state.wait(deadline, |state| {
                state.settle(time::now_ns());
                (state.expirations > 0).then(|| core::mem::take(&mut state.expirations))
            });
            match taken {
                Ok(count) => return Ok(count),
                Err(WaitError::TimedOut) if nonblocking => return Err(EAGAIN),
                Err(WaitError::TimedOut) => {}
                Err(error) => return Err(wait_errno(error)),
            }
        }
    }
}

/// A `struct itimerspec`'s interval and value in nanoseconds; negative or malformed times are EINVAL.
fn read_itimerspec(p: &Process, at: u64) -> Result<(u64, u64), Errno> {
    Ok((read_timespec(p, at)?, read_timespec(p, at + 16)?))
}

fn write_itimerspec(p: &Process, at: u64, interval: u64, value: u64) -> Result<(), Errno> {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(&timespec(interval));
    bytes[16..].copy_from_slice(&timespec(value));
    write_user(p, at, &bytes)
}

fn timer(p: &Process, fd: u64) -> Result<(Arc<File>, Arc<TimerFd>), Errno> {
    let file = linux(p).files.get(fd as i32)?;
    let Kind::TimerFd(timer) = &file.kind else {
        return Err(EINVAL);
    };
    let timer = timer.clone();
    Ok((file, timer))
}

pub fn dispatch(p: &Arc<Process>, n: u64, a: [u64; 6]) -> Option<R> {
    Some(match n {
        // timerfd_create
        283 => (|| {
            let flags = a[1] as u32;
            if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
                return Err(EINVAL);
            }
            // REALTIME, MONOTONIC, BOOTTIME and their _ALARM forms (which can't wake a machine here).
            if !matches!(a[0], 0 | 1 | 7 | 8 | 9) {
                return Err(EINVAL);
            }
            let timer = Arc::new(TimerFd {
                clock: a[0],
                state: WaitCell::new(State::default()),
                timer: Mutex::new(None),
            });
            linux(p).files.insert(
                File::new(Kind::TimerFd(timer), 2 | (flags & O_NONBLOCK)),
                flags & O_CLOEXEC != 0,
            )
        })(),
        // timerfd_settime
        286 => (|| {
            if a[1] & !(TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET) != 0 {
                return Err(EINVAL);
            }
            let (_file, timer) = timer(p, a[0])?;
            let (interval, value) = read_itimerspec(p, a[2])?;
            // The clock can't be set here, so CANCEL_ON_SET never cancels.
            let now = time::now_ns();
            let deadline = if value == 0 {
                0
            } else if a[1] & TFD_TIMER_ABSTIME != 0 {
                // The time on the timer's clock, as a deadline on the scheduler's.
                let clock_now = clock_ns(timer.clock);
                now.saturating_add(value.saturating_sub(clock_now)).max(1)
            } else {
                now.saturating_add(value)
            };
            let (old_interval, old_value) = timer.state.update(|state| {
                state.settle(now);
                let old = (state.interval_ns, state.remaining(now));
                state.deadline_ns = deadline;
                state.interval_ns = interval;
                state.expirations = 0;
                old
            });
            timer.arm(deadline)?;
            if a[3] != 0 {
                write_itimerspec(p, a[3], old_interval, old_value)?;
            }
            Ok(0)
        })(),
        // timerfd_gettime
        287 => (|| {
            let (_file, timer) = timer(p, a[0])?;
            let now = time::now_ns();
            let (interval, value) = timer.state.with(|state| {
                state.settle(now);
                (state.interval_ns, state.remaining(now))
            });
            write_itimerspec(p, a[1], interval, value).map(|_| 0)
        })(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expirations_count_whole_periods_from_each_deadline() {
        let mut state = State {
            deadline_ns: 1000,
            interval_ns: 500,
            expirations: 0,
        };
        state.settle(999);
        assert_eq!((state.expirations, state.deadline_ns), (0, 1000));
        state.settle(1000);
        assert_eq!((state.expirations, state.deadline_ns), (1, 1500));
        // 3.5 periods later: the deadlines at 1500, 2000 and 2500 have passed.
        state.settle(2750);
        assert_eq!((state.expirations, state.deadline_ns), (4, 3000));
        assert_eq!(state.remaining(2750), 250);
        let mut once = State {
            deadline_ns: 10,
            interval_ns: 0,
            expirations: 0,
        };
        once.settle(1_000_000);
        assert_eq!((once.expirations, once.deadline_ns, once.remaining(1_000_000)), (1, 0, 0));
    }
}
