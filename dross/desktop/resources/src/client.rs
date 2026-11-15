//! A client of the resource service, through the `resources` view the launcher gives a program with that reach: a
//! broker view of oscar-resourced alone, through which it connects again when the service has restarted. One request
//! at a time; a failed exchange drops the connection, and the next request connects again, once.
//!
//! The broker hands out views it won't let be duplicated, so a program has one client for its view (the functions at
//! the end), which its threads take turns with.
use crate::{GET, LIST, Reply, Request, SERVICE};
use alloc::{string::String, vec::Vec};
use core::{
    cell::UnsafeCell,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{directory, schema::PROTOCOL_RESOURCES},
    sys,
};

/// The bootstrap name of the view.
pub const BOOTSTRAP: &str = "resources";
/// A service that restarts is back within a few seconds; one that isn't is not coming.
const ANSWER_MS: u64 = 10_000;

pub struct Resources {
    view: directory::Client,
    connection: Option<OwnedHandle>,
    next: u64,
}

impl Resources {
    /// A client of the view `view`, which it owns. Request ids start from the clock, past any an earlier client used
    /// on the view.
    pub fn from_view(view: OwnedHandle) -> Self {
        Self { view: directory::Client::resumed(view), connection: None, next: sys::clock().max(1) }
    }

    /// File `name` as a read-only memory and its length in bytes, or None if there's no such file or no service.
    pub fn memory(&mut self, name: &str) -> Option<(Handle, u64)> {
        let (reply, handle) = self.call(GET, name)?;
        match handle {
            Some(memory) if reply.status == 0 => Some((memory, reply.length)),
            Some(memory) => {
                let _ = sys::close(memory);
                None
            }
            None => None,
        }
    }

    /// File `name`'s bytes, mapped read-only for the life of the program: every program that maps it shares its pages.
    pub fn bytes(&mut self, name: &str) -> Option<&'static [u8]> {
        let (memory, length) = self.memory(name)?;
        if length == 0 {
            return Some(&[]);
        }
        let size = sys::mem_size(memory).ok()?;
        let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
        // SAFETY: a read-only mapping of `size` >= `length` bytes, never unmapped; the service holds no writable handle
        // to the memory it handed out.
        Some(unsafe { core::slice::from_raw_parts(at as *const u8, length as usize) })
    }

    /// The names that start with `prefix` (`fonts/`, say).
    pub fn list(&mut self, prefix: &str) -> Vec<String> {
        match self.call(LIST, prefix) {
            Some((reply, handle)) => {
                if let Some(handle) = handle {
                    let _ = sys::close(handle);
                }
                if reply.status == 0 { reply.listed() } else { Vec::new() }
            }
            None => Vec::new(),
        }
    }

    fn call(&mut self, op: u32, name: &str) -> Option<(Reply, Option<Handle>)> {
        for _ in 0..2 {
            if let Some(answer) = self.exchange(op, name) {
                return Some(answer);
            }
            // Gone, or not answering: the next try connects again, through the view.
            self.connection = None;
        }
        None
    }

    fn exchange(&mut self, op: u32, name: &str) -> Option<(Reply, Option<Handle>)> {
        let until = || Deadline::from_now(Duration::from_millis(ANSWER_MS));
        if self.connection.is_none() {
            self.connection = Some(self.view.connect(SERVICE, PROTOCOL_RESOURCES, directory::ENDPOINT_RIGHTS, until()).ok()?.endpoint);
        }
        let endpoint = self.connection.as_ref()?.as_handle().as_raw();
        let id = self.next;
        self.next += 1;
        sys::channel_write(endpoint, &Request { op, id, name: String::from(name) }.encode(), &[]).ok()?;
        let mut bytes = alloc::vec![0u8; 24 + crate::MAX_LIST];
        let mut handles = [Handle(0); 2];
        let deadline = sys::after_ms(ANSWER_MS);
        loop {
            let (n, count) = sys::channel_read(endpoint, &mut bytes, &mut handles, deadline).ok()?;
            let reply = Reply::decode(&bytes[..n]);
            match reply {
                // An answer to a request this side gave up on is skipped by its id.
                Some(reply) if reply.id == id => return Some((reply, (count > 0).then_some(handles[0]))),
                _ => handles[..count].iter().for_each(|handle| {
                    let _ = sys::close(*handle);
                }),
            }
        }
    }
}

/// The program's one client, made from its bootstrap's view the first time it's needed and never closed.
struct Shared {
    busy: AtomicBool,
    client: UnsafeCell<Option<Resources>>,
}
// SAFETY: `client` is touched only while `busy` is held.
unsafe impl Sync for Shared {}
static SHARED: Shared = Shared { busy: AtomicBool::new(false), client: UnsafeCell::new(None) };

/// `f` with the program's client, waiting for another thread's turn; None without the view.
fn with<T>(b: &Bootstrap, f: impl FnOnce(&mut Resources) -> T) -> Option<T> {
    while SHARED.busy.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        sys::yield_now();
    }
    // SAFETY: `busy` is held until the store below.
    let client = unsafe { &mut *SHARED.client.get() };
    if client.is_none()
        && let Some(view) = b.handle(BOOTSTRAP)
    {
        // SAFETY: the bootstrap's view, which only this client uses, for the life of the program.
        *client = Some(Resources::from_view(unsafe { OwnedHandle::from_raw(view) }));
    }
    let result = client.as_mut().map(f);
    SHARED.busy.store(false, Ordering::Release);
    result
}

/// File `name` from the program's resources, mapped read-only, or None.
pub fn bytes(b: &Bootstrap, name: &str) -> Option<&'static [u8]> {
    with(b, |r| r.bytes(name)).flatten()
}

/// File `name` from the program's resources as a read-only memory, or None.
pub fn memory(b: &Bootstrap, name: &str) -> Option<Handle> {
    with(b, |r| r.memory(name)).flatten().map(|(memory, _)| memory)
}

/// The names in the program's resources that start with `prefix`; none without the service.
pub fn list(b: &Bootstrap, prefix: &str) -> Vec<String> {
    with(b, |r| r.list(prefix)).unwrap_or_default()
}

/// The CA roots every app trusts (CA_ROOTS), mapped the first time they're asked for and kept for the life of the
/// program; None without the service.
pub fn ca_roots(b: &Bootstrap) -> Option<&'static [u8]> {
    static AT: AtomicUsize = AtomicUsize::new(0);
    static LENGTH: AtomicUsize = AtomicUsize::new(0);
    let at = AT.load(Ordering::Acquire);
    if at != 0 {
        // SAFETY: set below from a mapping that is never unmapped, after its length.
        return Some(unsafe { core::slice::from_raw_parts(at as *const u8, LENGTH.load(Ordering::Acquire)) });
    }
    let roots = bytes(b, crate::CA_ROOTS)?;
    LENGTH.store(roots.len(), Ordering::Release);
    AT.store(roots.as_ptr() as usize, Ordering::Release);
    Some(roots)
}
