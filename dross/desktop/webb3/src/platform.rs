//! Threads, queues and waiting on connections: `std`'s for tests and examples, the runtime's on dross.
use alloc::{string::String, vec::Vec};
use oscar_http::Transport;

#[cfg(feature = "std")]
pub use std::sync::mpsc::{Receiver, Sender, channel};
#[cfg(not(feature = "std"))]
pub use dross_rt::sync::{Receiver, Sender, channel};

/// The key `Reactor::wait` gives for a `Ringer`. Connections have any other, from 1.
#[cfg(not(feature = "std"))]
pub const RUNG: u64 = 0;
/// The key `Reactor::wait` gives to say anything may be ready.
pub const ANYTHING: u64 = u64::MAX;

#[cfg(feature = "std")]
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(f);
}

/// Nanoseconds on a clock that only goes forward.
#[cfg(feature = "std")]
pub fn now() -> u64 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Waits up to this many nanoseconds for what's next, and takes it.
#[cfg(feature = "std")]
pub fn wait_for<T>(from: &Receiver<T>, nanos: u64) -> Option<T> {
    from.recv_timeout(std::time::Duration::from_nanos(nanos)).ok()
}

/// `std` can't wait on several sockets, so with any connection waiting this looks again this often. The tests and
/// examples can afford that; the program on dross has no such timer.
#[cfg(feature = "std")]
const LOOK_AGAIN: u64 = 2_000_000;

#[cfg(feature = "std")]
#[derive(Clone)]
pub struct Ringer(Sender<()>);
#[cfg(feature = "std")]
impl Ringer {
    pub fn ring(&self) {
        let _ = self.0.send(());
    }
}

#[cfg(feature = "std")]
pub struct Watch;

#[cfg(feature = "std")]
pub struct Reactor {
    rings: Receiver<()>,
    looking: bool,
}
#[cfg(feature = "std")]
impl Reactor {
    pub fn new() -> Result<(Self, Ringer), String> {
        let (ringer, rings) = channel();
        Ok((Self { rings, looking: false }, Ringer(ringer)))
    }
    pub fn follow<T: Transport>(&mut self, _: &mut Option<Watch>, _: &T, _: u64) -> Result<(), String> {
        self.looking = true;
        Ok(())
    }
    pub fn forget(&mut self, _: &mut Option<Watch>) {}
    /// Sleeps until `until` on `now`'s clock, or until something may be ready, whose keys it adds to `ready`.
    pub fn wait(&mut self, until: u64, ready: &mut Vec<u64>) -> Result<(), String> {
        use std::{sync::mpsc::RecvTimeoutError, time::Duration};
        let mut sleep = until.saturating_sub(now());
        if core::mem::take(&mut self.looking) {
            sleep = sleep.min(LOOK_AGAIN);
        }
        match self.rings.recv_timeout(Duration::from_nanos(sleep)) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => ready.push(ANYTHING),
            Err(RecvTimeoutError::Disconnected) => return Err(String::from("no one left to ring")),
        }
        Ok(())
    }
}

#[cfg(not(feature = "std"))]
pub use native::{Reactor, Ringer, Watch, now, spawn, wait_for};

#[cfg(not(feature = "std"))]
mod native {
    use super::*;
    use alloc::{format, sync::Arc};
    use core::sync::atomic::{AtomicBool, Ordering};
    use dross_rt::{
        Error,
        deadline::Deadline,
        events::{Events, Poster},
        sys,
        thread::{Options, spawn_with},
    };

    // Parsing JSON and decoding pictures recurse a little.
    const STACK: u64 = 2 << 20;
    /// Four connections, each watching one thing, and the one event a `Ringer` can have waiting, with room to spare.
    const CAPACITY: usize = 16;

    pub fn spawn(f: impl FnOnce() + Send + 'static) {
        let thread = spawn_with(Options { stack_bytes: STACK, ..Options::default() }, f);
        thread.expect("a thread").detach();
    }

    pub fn now() -> u64 {
        sys::clock()
    }

    /// Waits up to this many nanoseconds for what's next, and takes it.
    pub fn wait_for<T>(from: &Receiver<T>, nanos: u64) -> Option<T> {
        from.recv_until(Deadline::at_monotonic_ns(now().saturating_add(nanos))).ok()
    }

    struct Bell {
        poster: Poster,
        rung: AtomicBool,
    }

    /// Wakes the thread in `Reactor::wait`, from any thread. It has at most one event waiting, so its queue can't fill.
    #[derive(Clone)]
    pub struct Ringer(Arc<Bell>);
    impl Ringer {
        pub fn ring(&self) {
            if !self.0.rung.swap(true, Ordering::AcqRel) && self.0.poster.post(RUNG, 0).is_err() {
                self.0.rung.store(false, Ordering::Release);
            }
        }
    }

    /// What a connection's watch is on. `generation` tells whether that is still what it is waiting on.
    pub struct Watch {
        id: u64,
        signals: u64,
        generation: u32,
    }

    /// What the network thread waits on.
    pub struct Reactor {
        events: Events,
        bell: Arc<Bell>,
    }
    impl Reactor {
        pub fn new() -> Result<(Self, Ringer), String> {
            let events = Events::new(CAPACITY).map_err(|e| format!("{e:?}"))?;
            let poster = events.poster().map_err(|e| format!("{e:?}"))?;
            let bell = Arc::new(Bell { poster, rung: AtomicBool::new(false) });
            Ok((Self { events, bell: bell.clone() }, Ringer(bell)))
        }
        /// Reports `key` for as long as what `stream` is waiting on is there.
        pub fn follow<T: Transport>(&mut self, watch: &mut Option<Watch>, stream: &T, key: u64) -> Result<(), String> {
            let wanted = stream.waiting_on().ok_or(String::from("the connection has closed"))?;
            if watch.as_ref().is_some_and(|w| w.signals == wanted.signals && w.generation == wanted.generation) {
                return Ok(());
            }
            self.forget(watch);
            let id = self.events.watch(wanted.source, wanted.signals, key).map_err(|e| format!("{e:?}"))?;
            *watch = Some(Watch { id, signals: wanted.signals, generation: wanted.generation });
            Ok(())
        }
        /// Call before the connection closes, or soon after if its source has already changed.
        pub fn forget(&mut self, watch: &mut Option<Watch>) {
            if let Some(watch) = watch.take() {
                let _ = self.events.forget(watch.id);
            }
        }
        /// Sleeps until `until` on `now`'s clock, or until something is ready, whose keys it adds to `ready`.
        pub fn wait(&mut self, until: u64, ready: &mut Vec<u64>) -> Result<(), String> {
            match self.events.wait(Deadline::at_monotonic_ns(until)) {
                Ok(taken) => {
                    for event in taken {
                        if event.key == RUNG {
                            // Before what it rang for is read, so that whatever comes after that rings again.
                            self.bell.rung.store(false, Ordering::Release);
                        }
                        ready.push(event.key);
                    }
                    Ok(())
                }
                Err(Error::TimedOut) => Ok(()),
                Err(e) => Err(format!("{e:?}")),
            }
        }
    }
}
