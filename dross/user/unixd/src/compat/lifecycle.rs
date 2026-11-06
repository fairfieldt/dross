//! Reserve lifecycle observers before making a hosted task runnable.
use crate::ipc::Notification;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::Error;
use crate::compat::lock::Mutex;
struct State<T> {
    target: Mutex<Option<Arc<T>>>,
    cancelled: AtomicBool,
    wake: Notification,
}
pub struct Job<T> {
    state: Arc<State<T>>,
    attached: bool,
}
impl<T: Send + Sync + 'static> Job<T> {
    pub fn prepare(run: fn(Arc<T>)) -> Result<Self, Error> {
        let state = Arc::new(State {
            target: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            wake: Notification::new()?,
        });
        let worker_state = state.clone();
        let worker = dross_rt::thread::spawn(u64::MAX, move || {
            let target = loop {
                if worker_state.cancelled.load(Ordering::Acquire) {
                    return;
                }
                let target = worker_state.target.lock().take();
                if let Some(target) = target {
                    break target;
                }
                let _ = worker_state.wake.wait(u64::MAX);
            };
            drop(worker_state);
            run(target);
        })?;
        let _ = dross_rt::sys::close(worker);
        Ok(Self {
            state,
            attached: false,
        })
    }
    pub fn attach(mut self, target: Arc<T>) {
        *self.state.target.lock() = Some(target);
        self.attached = true;
        self.state.wake.signal(1);
    }
}
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        if !self.attached {
            self.state.cancelled.store(true, Ordering::Release);
            self.state.wake.signal(1);
        }
    }
}
