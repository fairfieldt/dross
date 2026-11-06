//! Native timer events drive userspace alarm policy.
use crate::loader::Owned;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{Error, event};
use dross_rt::{Handle, sys};
use crate::compat::lock::Mutex;
pub struct Timer {
    handle: Handle,
    callback: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    myself: Weak<Timer>,
    watching: AtomicBool,
    armed: Mutex<Option<u64>>,
    _charge: crate::account::Charge,
}
impl Timer {
    pub fn new() -> Result<Arc<Self>, Error> {
        let charge = crate::account::current().reserve(8192)?;
        let handle = sys::timer_create()?;
        Ok(Arc::new_cyclic(|myself| Self {
            handle,
            callback: Mutex::new(None),
            myself: myself.clone(),
            watching: AtomicBool::new(false),
            armed: Mutex::new(None),
            _charge: charge,
        }))
    }
    pub fn on_expire(&self, callback: Arc<dyn Fn() + Send + Sync>) {
        *self.callback.lock() = Some(callback)
    }
    pub fn arm(&self, deadline: u64) -> Result<(), Error> {
        if !self.watching.swap(true, Ordering::AcqRel) {
            if let Err(error) = self.start_watcher() {
                self.watching.store(false, Ordering::Release);
                return Err(error);
            }
        }
        let mut armed = self.armed.lock();
        sys::timer_arm(self.handle, deadline)?;
        *armed = Some(deadline);
        Ok(())
    }
    fn start_watcher(&self) -> Result<(), Error> {
        let queue = Owned::new(sys::event_queue_create(1)?);
        let subscription = sys::object_subscribe(queue.handle(), self.handle, event::EXPIRED, 1)?;
        let weak = self.myself.clone();
        let worker = dross_rt::thread::spawn(u64::MAX, move || {
            let mut events = [event::Event::default(); 1];
            let mut rearm = alloc::vec![];
            loop {
                if weak.strong_count() == 0 {
                    break;
                }
                match sys::event_wait(queue.handle(), &rearm, &mut events, sys::after_ms(100)) {
                    Ok(count) => {
                        rearm.clear();
                        for taken in &events[..count] {
                            if taken.subscription == subscription {
                                rearm.push(subscription);
                                if let Some(timer) = weak.upgrade() {
                                    let callback = {
                                        let mut armed = timer.armed.lock();
                                        if armed.is_some_and(|deadline| deadline <= sys::clock()) {
                                            *armed = None;
                                            // Clear the level latch before rearming the subscription.
                                            // A periodic callback may arm the next expiration.
                                            let _ = sys::timer_cancel(timer.handle);
                                            timer.callback.lock().clone()
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some(callback) = callback {
                                        callback()
                                    }
                                }
                            }
                        }
                    }
                    Err(Error::TimedOut) => {
                        rearm.clear();
                        let _ = sys::subscription_rearm(queue.handle(), subscription);
                    }
                    Err(_) => break,
                }
            }
        })?;
        let _ = sys::close(worker);
        Ok(())
    }
    pub fn cancel(&self) -> Result<(), Error> {
        let mut armed = self.armed.lock();
        sys::timer_cancel(self.handle)?;
        *armed = None;
        Ok(())
    }
}
impl Drop for Timer {
    fn drop(&mut self) {
        let _ = sys::timer_cancel(self.handle);
        let _ = sys::close(self.handle);
    }
}
