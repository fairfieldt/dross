//! Observe host allocations at the backend commit boundary. This allocator is
//! test-only; the library remains forbid(unsafe_code).
use apple_agx_service::{
    lifetime::Id,
    sync::*,
    wire::{Point, SubmitSync},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct Observed;
thread_local! {
    static OBSERVING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}
fn note_allocation() {
    let _ = OBSERVING.try_with(|active| {
        if active.get() {
            let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        }
    });
}
// SAFETY: All allocation/deallocation is forwarded unchanged to System; the
// thread-local counters only observe calls and do not access allocation memory.
unsafe impl GlobalAlloc for Observed {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note_allocation();
        unsafe { System.realloc(pointer, layout, size) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Observed = Observed;
fn observed<T>(action: impl FnOnce() -> T) -> (T, usize) {
    ALLOCATIONS.with(|n| n.set(0));
    OBSERVING.with(|active| active.set(true));
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            OBSERVING.with(|active| active.set(false));
        }
    }
    let guard = Guard;
    let value = action();
    drop(guard);
    (value, ALLOCATIONS.with(Cell::get))
}

#[test]
fn backend_commit_and_wait_capture_require_no_new_allocation() {
    let mut engine = Engine::new().unwrap();
    engine.owner_insert(Id::from_raw(1), false).unwrap();
    let point = Point {
        handle: 1,
        value: 3,
    };
    let wait = engine
        .begin_wait(true, &[point], WAIT_FOR_SUBMIT, i64::MAX)
        .unwrap();
    let available = engine
        .begin_wait(true, &[point], WAIT_AVAILABLE, i64::MAX)
        .unwrap();
    let (fence, payload) = engine.owner_new_fence().unwrap();
    let plan = engine
        .owner_prepare_outputs(
            &[SubmitSync {
                timeline: true,
                point,
            }],
            &payload,
        )
        .unwrap();
    let (result, allocations) = observed(|| engine.owner_commit_outputs(plan));
    assert_eq!(result, Ok(()));
    assert_eq!(allocations, 0);
    let (result, allocations) = observed(|| engine.poll_wait(available, 0));
    assert_eq!(result, Ok(WaitStatus::Ready { first_signaled: 0 }));
    assert_eq!(allocations, 0);
    let (result, allocations) =
        observed(|| engine.owner_complete_after_verified_completion(&fence));
    assert_eq!(result, Ok(()));
    assert_eq!(allocations, 0);
    let (result, allocations) = observed(|| engine.poll_wait(wait, 0));
    assert_eq!(result, Ok(WaitStatus::Ready { first_signaled: 0 }));
    assert_eq!(allocations, 0);
}
