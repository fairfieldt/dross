//! Always stop/join the compositor, including after an application wait error.
pub fn finish<E>(
    app: impl FnOnce() -> Result<i64, E>,
    stop: impl FnOnce() -> Result<(), E>,
    compositor: impl FnOnce() -> Result<i64, E>,
) -> i32 {
    let app = app();
    let stopped = stop();
    let compositor = compositor();
    if matches!(app, Ok(0)) && stopped.is_ok() && matches!(compositor, Ok(0)) {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::cell::RefCell;
    #[test]
    fn cleanup_and_join_run_after_nonzero_error_or_timeout() {
        // Distinct errors model syscall failure and timeout without treating
        // either as permission to skip compositor shutdown or drop its backing.
        for app in [Ok(0), Ok(1), Err("error"), Err("timeout")] {
            for compositor in [Ok(0), Ok(1), Err("error"), Err("timeout")] {
                for stopped in [Ok(()), Err("error")] {
                    let calls = RefCell::new(std::vec::Vec::new());
                    let result = finish(
                        || {
                            calls.borrow_mut().push("app");
                            app
                        },
                        || {
                            calls.borrow_mut().push("stop");
                            stopped
                        },
                        || {
                            calls.borrow_mut().push("compositor");
                            compositor
                        },
                    );
                    assert_eq!(*calls.borrow(), ["app", "stop", "compositor"]);
                    assert_eq!(
                        result,
                        i32::from(app != Ok(0) || stopped.is_err() || compositor != Ok(0))
                    );
                }
            }
        }
    }
}
