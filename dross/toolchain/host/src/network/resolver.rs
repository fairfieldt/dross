//! DNS uses a separate delegated Resolver, with independent A/AAAA jobs.
use alloc::vec::Vec;
use core::{slice, str};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::resolver::{self, QueryType, ResolveError, Resolver},
    sync::Mutex,
};
static ROOT: Mutex<Option<Resolver>> = Mutex::new(None);
static PENDING: dross_rt::Lock<Option<Handle>> = dross_rt::Lock::new(None);
static AVAILABLE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub(crate) fn initialize(handle: Handle) {
    PENDING.with(|slot| *slot = Some(handle));
    AVAILABLE.store(true, core::sync::atomic::Ordering::Release);
}
pub(crate) fn available() -> bool {
    AVAILABLE.load(core::sync::atomic::Ordering::Acquire)
}
fn error(error: ResolveError) -> i32 {
    match error {
        ResolveError::Client(error) => super::error(error),
        ResolveError::NameNotFound | ResolveError::NoData => 15,
        ResolveError::TemporaryFailure => 1,
        ResolveError::ResponseInvalid => 16,
        ResolveError::Canceled => 17,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_host_lookup(
    name: *const u8,
    len: usize,
    port: u16,
    addresses: *mut u8,
    capacity: usize,
    count: *mut usize,
) -> i32 {
    let result = (|| {
        if len > resolver::MAX_NAME || capacity < 2 * resolver::MAX_RECORDS {
            return Err(14);
        }
        let name = str::from_utf8(unsafe { slice::from_raw_parts(name, len) }).map_err(|_| 14)?;
        if !resolver::valid_name(name) {
            return Err(14);
        }
        let end = Deadline::from_now(Duration::from_secs(10));
        let mut queries = Vec::with_capacity(2);
        let mut failed = 15;
        {
            let mut root = ROOT.lock();
            if root.is_none() {
                let handle = PENDING.with(Option::take).ok_or(3)?;
                *root =
                    Some(Resolver::new(unsafe { OwnedHandle::from_raw(handle) }).map_err(error)?);
            }
            for kind in [QueryType::A, QueryType::Aaaa] {
                match root
                    .as_mut()
                    .unwrap()
                    .lookup(name, kind, resolver::rights::ALL, end)
                {
                    Ok(query) => queries.push(query),
                    Err(failure) => failed = error(failure),
                }
            }
        }
        // Waiting for one DNS job never holds the shared factory connection.
        // Both families have already been submitted and use one deadline.
        let mut written = 0;
        for mut query in queries {
            match query.wait(end) {
                Ok(answers) => {
                    for mut address in answers.addresses() {
                        if written == capacity {
                            return Err(9);
                        }
                        address.port = port;
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                address.encode().as_ptr(),
                                addresses.add(written * 24),
                                24,
                            );
                        }
                        written += 1;
                    }
                }
                Err(failure) => {
                    let failure = error(failure);
                    if failure != 15 || failed == 15 {
                        failed = failure;
                    }
                }
            }
        }
        if written == 0 {
            return Err(failed);
        }
        unsafe {
            *count = written;
        }
        Ok(())
    })();
    result.err().unwrap_or(0)
}
