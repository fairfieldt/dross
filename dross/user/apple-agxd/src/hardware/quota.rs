// SPDX-License-Identifier: GPL-2.0-or-later
//! Fixed owner BO policy. A charge represents reserved bytes, not a RAM or UAT
//! grant. Drop never refunds it; only actual rollback/retirement authorizes that.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub(super) const PER_CLIENT: u64 = 512 << 20;
pub(super) const CLIENT_POOL: u64 = 768 << 20;
pub(super) const OWNER_HEADROOM: u64 = 256 << 20;
const GRANULE: u64 = 16384;
const MAX_CLIENTS: usize = 16;
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Error {
    Invalid,
    Limit,
    NoMemory,
}
struct Client {
    realm: u64,
    bytes: u64,
    charges: usize,
}
pub(super) struct Quota {
    scope: u64,
    bytes: u64,
    clients: Vec<Client>,
}
#[must_use = "retain the charge until successful explicit rollback/retirement"]
pub(super) struct Charge {
    scope: u64,
    realm: u64,
    bytes: u64,
    active: bool,
}
impl Quota {
    pub fn new() -> Result<Self, Error> {
        let scope = NEXT
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .map_err(|_| Error::NoMemory)?;
        let mut clients = Vec::new();
        clients
            .try_reserve_exact(MAX_CLIENTS)
            .map_err(|_| Error::NoMemory)?;
        Ok(Self {
            scope,
            bytes: 0,
            clients,
        })
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn reserve(&mut self, realm: u64, bytes: u64) -> Result<Charge, Error> {
        if realm == 0 || bytes == 0 || bytes % GRANULE != 0 {
            return Err(Error::Invalid);
        }
        let index = self.clients.iter().position(|client| client.realm == realm);
        let used = index.map_or(0, |index| self.clients[index].bytes);
        let charges = index.map_or(0, |index| self.clients[index].charges);
        let total = self
            .bytes
            .checked_add(bytes)
            .filter(|&total| total <= CLIENT_POOL)
            .ok_or(Error::Limit)?;
        let used = used
            .checked_add(bytes)
            .filter(|&used| used <= PER_CLIENT)
            .ok_or(Error::Limit)?;
        let charges = charges.checked_add(1).ok_or(Error::Limit)?;
        if let Some(index) = index {
            self.clients[index].bytes = used;
            self.clients[index].charges = charges;
        } else {
            if self.clients.len() == MAX_CLIENTS {
                return Err(Error::Limit);
            }
            self.clients.push(Client {
                realm,
                bytes: used,
                charges,
            });
        }
        self.bytes = total;
        Ok(Charge {
            scope: self.scope,
            realm,
            bytes,
            active: true,
        })
    }
    /// Caller has actual unpublished rollback or proven retirement for this
    /// resource. Neither this method nor a charge can establish that proof.
    pub fn release(&mut self, charge: &mut Charge) -> Result<(), Error> {
        if !charge.active || charge.scope != self.scope {
            return Err(Error::Invalid);
        }
        let index = self
            .clients
            .iter()
            .position(|client| client.realm == charge.realm)
            .ok_or(Error::Invalid)?;
        let client = &self.clients[index];
        if client.charges == 0 || client.bytes < charge.bytes || self.bytes < charge.bytes {
            return Err(Error::Invalid);
        }
        self.bytes -= charge.bytes;
        if client.charges == 1 {
            self.clients.swap_remove(index);
        } else {
            self.clients[index].bytes -= charge.bytes;
            self.clients[index].charges -= 1;
        }
        charge.active = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_requested_bytes_remain_reserved_until_explicit_retirement() {
        let mut q = Quota::new().unwrap();
        let mut a = q.reserve(1, 256 << 20).ok().unwrap();
        let mut b = q.reserve(1, 256 << 20).ok().unwrap();
        assert_eq!(q.bytes(), PER_CLIENT);
        assert!(matches!(q.reserve(1, GRANULE), Err(Error::Limit)));
        q.release(&mut a).unwrap();
        assert_eq!(q.bytes(), 256 << 20);
        q.release(&mut b).unwrap();
        assert_eq!(q.bytes(), 0);
        assert_eq!(q.release(&mut b), Err(Error::Invalid));
    }
    #[test]
    fn fixed_device_pool_reserves_metadata_headroom_and_cannot_cross_owner_scopes() {
        assert_eq!(CLIENT_POOL + OWNER_HEADROOM, 1 << 30);
        let mut q = Quota::new().unwrap();
        let mut other = Quota::new().unwrap();
        let mut a = q.reserve(1, 384 << 20).ok().unwrap();
        let mut b = q.reserve(2, 384 << 20).ok().unwrap();
        assert!(matches!(q.reserve(3, GRANULE), Err(Error::Limit)));
        assert_eq!(other.release(&mut a), Err(Error::Invalid));
        assert_eq!(q.bytes(), CLIENT_POOL);
        q.release(&mut a).unwrap();
        q.release(&mut b).unwrap();
        assert_eq!(q.bytes(), 0);
    }
    #[test]
    fn invalid_or_excess_reservations_are_atomic_and_drop_is_not_retirement() {
        let mut q = Quota::new().unwrap();
        for (realm, bytes) in [
            (0, GRANULE),
            (1, 0),
            (1, GRANULE - 1),
            (1, u64::MAX),
            (1, PER_CLIENT + GRANULE),
        ] {
            assert!(q.reserve(realm, bytes).is_err());
            assert_eq!(q.bytes(), 0);
        }
        let charge = q.reserve(1, 256 << 20).ok().unwrap();
        drop(charge);
        assert_eq!(q.bytes(), 256 << 20);
    }
}
