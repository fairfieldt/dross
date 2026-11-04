//! Preallocated intrusive queue: scheduling from IRQ context never allocates.
use alloc::boxed::Box;
use core::{
    cell::UnsafeCell,
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, AtomicPtr, Ordering},
};

pub type Handler = unsafe extern "C" fn(*mut c_void);
pub struct Item {
    pending: AtomicBool,
    next: AtomicPtr<Item>,
    callback: UnsafeCell<Option<(Handler, *mut c_void)>>,
}
unsafe impl Sync for Item {}
static HEAD: AtomicPtr<Item> = AtomicPtr::new(ptr::null_mut());

#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_create_work_item() -> *mut c_void {
    Box::into_raw(Box::new(Item {
        pending: AtomicBool::new(false),
        next: AtomicPtr::new(ptr::null_mut()),
        callback: UnsafeCell::new(None),
    }))
    .cast()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_free_work_item(item: *mut Item) {
    if item.is_null() {
        return;
    }
    unsafe {
        assert!(!(*item).pending.load(Ordering::Acquire));
        drop(Box::from_raw(item));
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_schedule_work(
    _kind: u32,
    item: *mut Item,
    callback: Handler,
    context: *mut c_void,
) {
    let item = unsafe { &*item };
    assert!(
        !item.pending.swap(true, Ordering::AcqRel),
        "uACPI work rescheduled while pending"
    );
    unsafe {
        *item.callback.get() = Some((callback, context));
    }
    let mut head = HEAD.load(Ordering::Acquire);
    loop {
        item.next.store(head, Ordering::Relaxed);
        match HEAD.compare_exchange_weak(
            head,
            item as *const Item as *mut Item,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(actual) => head = actual,
        }
    }
}
pub fn drain() -> usize {
    // Reverse the exchanged stack for FIFO execution. Producers can enqueue
    // other work concurrently, but cannot touch these still-pending items.
    let mut current = HEAD.swap(ptr::null_mut(), Ordering::AcqRel);
    let mut reversed = ptr::null_mut();
    while !current.is_null() {
        unsafe {
            let next = (*current).next.load(Ordering::Relaxed);
            (*current).next.store(reversed, Ordering::Relaxed);
            reversed = current;
            current = next;
        }
    }
    let mut count = 0;
    while !reversed.is_null() {
        unsafe {
            let item = &*reversed;
            let next = item.next.load(Ordering::Relaxed);
            let (callback, context) = (*item.callback.get()).take().expect("queued callback");
            // Callback may reschedule or free this very item; never touch it
            // again after clearing pending and handing control to the caller.
            item.pending.store(false, Ordering::Release);
            callback(context);
            reversed = next;
            count += 1;
        }
    }
    count
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_wait_for_work_completion() -> i32 {
    if let Err(error) = super::host().wait_for_irqs() {
        return error;
    }
    while drain() != 0 {}
    super::OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;
    static OBSERVED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn callback(ctx: *mut c_void) {
        OBSERVED
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v * 10 + ctx as usize)
            })
            .unwrap();
    }
    #[test]
    fn fifo_and_reusable_preallocated_items() {
        let _test = crate::TEST_QUEUE_LOCK.lock();
        OBSERVED.store(0, Ordering::SeqCst);
        unsafe {
            let a = uacpi_kernel_create_work_item().cast();
            let b = uacpi_kernel_create_work_item().cast();
            uacpi_kernel_schedule_work(0, a, callback, 1usize as *mut c_void);
            uacpi_kernel_schedule_work(0, b, callback, 2usize as *mut c_void);
            assert_eq!(drain(), 2);
            assert_eq!(OBSERVED.load(Ordering::SeqCst), 12);
            uacpi_kernel_schedule_work(0, a, callback, 3usize as *mut c_void);
            assert_eq!(drain(), 1);
            assert_eq!(OBSERVED.load(Ordering::SeqCst), 123);
            uacpi_kernel_free_work_item(a);
            uacpi_kernel_free_work_item(b);
        }
    }
}
