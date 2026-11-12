use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// A predicate guarded by the same lock as the wait prevents the check/sleep race.
/// Clone this into Servo's EventLoopWaker; the UI thread consumes one pending wake.
#[derive(Clone, Default)]
pub struct WakeSignal(Arc<(Mutex<bool>, Condvar)>);

impl WakeSignal {
    pub fn wake(&self) {
        let (pending, changed) = &*self.0;
        *pending.lock().unwrap() = true;
        changed.notify_one();
    }

    /// A finite wait also lets the platform poll input, refresh timers and shutdown.
    pub fn wait(&self, bound: Duration) -> bool {
        let (pending, changed) = &*self.0;
        let (mut pending, _) = changed
            .wait_timeout_while(pending.lock().unwrap(), bound, |pending| !*pending)
            .unwrap();
        let was_pending = *pending;
        *pending = false;
        was_pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    #[test]
    fn a_wake_before_sleep_is_retained_and_reusable() {
        let wake = WakeSignal::default();
        for _ in 0..100 {
            wake.wake();
            wake.wake();
            assert!(wake.wait(Duration::from_secs(1)));
        }
    }

    #[test]
    fn wakes_cross_threads() {
        let wake = WakeSignal::default();
        let other = wake.clone();
        let (ready, started) = mpsc::channel();
        let thread = thread::spawn(move || {
            ready.send(()).unwrap();
            assert!(other.wait(Duration::from_secs(5)));
        });
        started.recv().unwrap();
        wake.wake();
        thread.join().unwrap();
    }
}
