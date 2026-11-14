//! DNS uses a separate delegated Resolver, with independent A/AAAA jobs.
//!
//! Answers are kept for their TTL, and lookups of one name wait for each other,
//! so a page's many connections to one host make one query. The resolver takes
//! a few jobs per client at a time; a lookup it refuses for that waits and
//! tries again within its deadline instead of failing.
use alloc::{string::String, sync::Arc, vec::Vec};
use core::{slice, str};
use dross_rt::{
    Handle,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::network::Endpoint,
    protocol::resolver::{self, QueryType, ResolveError, ResolveQuery, Resolver},
    sync::Mutex,
};
static ROOT: Mutex<Option<Resolver>> = Mutex::new(None);
/// Names with answers, until they expire. Oldest first.
static CACHE: Mutex<Vec<Cached>> = Mutex::new(Vec::new());
/// One lock per name being looked up, so concurrent lookups of it make one query.
static NAMES: Mutex<Vec<(String, Arc<Mutex<()>>)>> = Mutex::new(Vec::new());
const CACHE_ENTRIES: usize = 64;
/// Longest an answer is kept, whatever its TTL.
const MAX_TTL_NS: u64 = 300 * 1_000_000_000;
/// How long to wait before asking again when the resolver is at its job limit.
const LIMIT_RETRY: Duration = Duration::from_millis(5);
/// The error code for a resolver at its job limit (no resources).
const AT_LIMIT: i32 = 11;

struct Cached {
    name: String,
    endpoints: Vec<Endpoint>,
    expires: u64,
}

fn cached(name: &str) -> Option<Vec<Endpoint>> {
    let now = dross_rt::sys::clock();
    let mut cache = CACHE.lock();
    cache.retain(|entry| entry.expires > now);
    cache
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.endpoints.clone())
}

fn remember(name: &str, endpoints: &[Endpoint], ttl_seconds: u32) {
    let ttl = (u64::from(ttl_seconds) * 1_000_000_000).min(MAX_TTL_NS);
    if ttl == 0 || endpoints.is_empty() {
        return;
    }
    let mut cache = CACHE.lock();
    cache.retain(|entry| entry.name != name);
    if cache.len() == CACHE_ENTRIES {
        cache.remove(0);
    }
    cache.push(Cached {
        name: name.into(),
        endpoints: endpoints.to_vec(),
        expires: dross_rt::sys::clock().saturating_add(ttl),
    });
}

fn name_lock(name: &str) -> Arc<Mutex<()>> {
    let mut names = NAMES.lock();
    // Drop locks nobody else holds; the list only covers names in flight.
    names.retain(|(_, lock)| Arc::strong_count(lock) > 1);
    if let Some((_, lock)) = names.iter().find(|(held, _)| held == name) {
        return lock.clone();
    }
    let lock = Arc::new(Mutex::new(()));
    names.push((name.into(), lock.clone()));
    lock
}

/// Submit one query, waiting while the resolver is at its job limit.
fn submit(name: &str, kind: QueryType, end: Deadline) -> Result<ResolveQuery, i32> {
    loop {
        let result = {
            let mut root = ROOT.lock();
            if root.is_none() {
                let handle = PENDING.with(Option::take).ok_or(3)?;
                *root =
                    Some(Resolver::new(unsafe { OwnedHandle::from_raw(handle) }).map_err(error)?);
            }
            root.as_mut()
                .unwrap()
                .lookup(name, kind, resolver::rights::ALL, end)
                .map_err(error)
        };
        match result {
            Err(AT_LIMIT) if !end.has_elapsed() => dross_rt::thread::sleep(LIMIT_RETRY),
            result => return result,
        }
    }
}

/// Both families' addresses for a name, with the shortest TTL among them.
fn query(name: &str, end: Deadline) -> Result<(Vec<Endpoint>, u32), i32> {
    let mut queries = Vec::with_capacity(2);
    let mut failed = 15;
    for kind in [QueryType::A, QueryType::Aaaa] {
        match submit(name, kind, end) {
            Ok(query) => queries.push(query),
            Err(failure) => failed = failure,
        }
    }
    // Waiting for one DNS job never holds the shared factory connection.
    // Both families have already been submitted and use one deadline.
    let mut endpoints = Vec::new();
    let mut ttl = u32::MAX;
    for mut query in queries {
        match query.wait(end) {
            Ok(answers) => {
                ttl = ttl.min(answers.ttl_seconds_remaining());
                endpoints.extend(answers.addresses());
            }
            Err(failure) => {
                let failure = error(failure);
                if failure != 15 || failed == 15 {
                    failed = failure;
                }
            }
        }
    }
    if endpoints.is_empty() {
        return Err(failed);
    }
    Ok((endpoints, ttl))
}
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
        let lock = name_lock(name);
        let endpoints = {
            let _same_name = lock.lock();
            match cached(name) {
                Some(endpoints) => endpoints,
                None => {
                    let (endpoints, ttl) = query(name, end)?;
                    remember(name, &endpoints, ttl);
                    endpoints
                }
            }
        };
        drop(lock);
        let mut written = 0;
        for mut address in endpoints {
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
        unsafe {
            *count = written;
        }
        Ok(())
    })();
    result.err().unwrap_or(0)
}
