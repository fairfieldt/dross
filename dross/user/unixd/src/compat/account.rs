//! Allocation reservations are enforced by the kernel backing account.
use alloc::{sync::Arc, vec::Vec};
use dross_abi::Error;
use dross_rt::{Handle, sys};
use crate::compat::lock::Mutex;
pub const METADATA_BYTES: u64 = 128;
pub struct Account {
    handle: Handle,
}
impl Account {
    pub fn adopt(handle: Handle) -> Result<Arc<Self>, Error> {
        Ok(Arc::new(Self { handle }))
    }
    pub fn handle(&self) -> Handle {
        self.handle
    }
    pub fn new(limit: u64) -> Arc<Self> {
        Self::adopt(sys::account_child(Handle(0), limit).expect("native backing account"))
            .expect("native backing account")
    }
    pub fn child(parent: Arc<Self>, limit: u64) -> Result<Arc<Self>, Error> {
        Self::adopt(sys::account_child(parent.handle, limit)?)
    }
    pub fn inherited() -> Result<Arc<Self>, Error> {
        let parent = current();
        let limit = parent.stats()?[2];
        Self::child(parent, limit)
    }
    pub fn stats(&self) -> Result<[u64; 3], Error> {
        match sys::account_info(self.handle) {
            Err(Error::AccessDenied)
                if crate::sched::try_current_process()
                    .is_some_and(|process| core::ptr::eq(self, process.account.as_ref())) =>
            {
                // Initial launches delegate allocation authority only. A stopped
                // guest can inspect its own default account; CAPTURE supplies the
                // corresponding authenticated read capability to its supervisor.
                let (_, _, account) = crate::sched::current_call()
                    .identities()
                    .map_err(|_| Error::PeerClosed)?;
                sys::account_info(account)
            }
            result => result,
        }
    }
    pub fn reserve(self: &Arc<Self>, bytes: u64) -> Result<Charge, Error> {
        let cap = sys::raw(78, [self.handle.0 as u64, bytes, 0, 0, 0, 0])?;
        Ok(Charge {
            parts: alloc::vec![(Arc::new(Reservation(Handle(cap as u32))), bytes)],
        })
    }
}
impl Drop for Account {
    fn drop(&mut self) {
        let _ = sys::close(self.handle);
    }
}
struct Reservation(Handle);
impl Drop for Reservation {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}
pub struct Charge {
    parts: Vec<(Arc<Reservation>, u64)>,
}
impl Charge {
    pub fn absorb(&mut self, mut other: Charge) {
        self.parts.append(&mut other.parts);
    }
    pub fn split(&mut self, mut bytes: u64) -> Charge {
        assert!(bytes <= self.parts.iter().map(|p| p.1).sum());
        let mut parts = Vec::new();
        while bytes != 0 {
            let size = self.parts.last().unwrap().1;
            if size <= bytes {
                parts.push(self.parts.pop().unwrap());
                bytes -= size;
            } else {
                let piece = self.parts.last_mut().unwrap();
                piece.1 -= bytes;
                parts.push((piece.0.clone(), bytes));
                bytes = 0;
            }
        }
        Charge { parts }
    }
}
impl Drop for Charge {
    fn drop(&mut self) {
        for (reservation, bytes) in self.parts.drain(..) {
            let _ = sys::raw(99, [reservation.0.0 as u64, bytes, 0, 0, 0, 0]);
        }
    }
}
pub fn current() -> Arc<Account> {
    if let Some(p) = crate::sched::try_current_process() {
        return p.account.clone();
    }
    static ROOT: Mutex<Option<Arc<Account>>> = Mutex::new(None);
    ROOT.lock()
        .get_or_insert_with(|| Account::new(u64::MAX))
        .clone()
}
