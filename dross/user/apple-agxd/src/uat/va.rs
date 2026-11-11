// SPDX-License-Identifier: GPL-2.0-or-later
//! Owned VA extent reuse after completed PTE removal and TLBI only.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Allocated,
    Free,
    Discarded,
}
struct Extent {
    realm: Realm,
    arena: usize,
    start: u64,
    end: u64,
    nonce: u64,
    state: State,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reservation {
    index: usize,
    nonce: u64,
    address: u64,
    bytes: u64,
}
impl Reservation {
    pub(super) fn address(self) -> u64 {
        self.address
    }
}
pub(super) struct Pool {
    extents: Vec<Extent>,
}
impl Pool {
    pub(super) fn rows(&self) -> usize {
        self.extents.len()
    }
    pub(super) fn new() -> Self {
        Self {
            extents: Vec::new(),
        }
    }
    fn put(&mut self, extent: Extent) -> usize {
        if let Some(index) = self
            .extents
            .iter()
            .position(|old| old.state == State::Discarded)
        {
            self.extents[index] = extent;
            index
        } else {
            self.extents.push(extent);
            self.extents.len() - 1
        }
    }
    pub(super) fn reserve(
        &mut self,
        bump: &mut Arena,
        realm: Realm,
        arena: usize,
        bytes: u64,
        alignment: u64,
        nonce: u64,
    ) -> Result<Reservation, Error> {
        if bytes == 0
            || bytes % PAGE != 0
            || !alignment.is_power_of_two()
            || alignment < PAGE
            || nonce == 0
        {
            return Err(Error::InvalidArgs);
        }
        let needed = bytes.checked_add(PAGE).ok_or(Error::OutOfRange)?;
        // Space for the allocation, prefix and suffix is secured before any
        // previous free extent or bump pointer is changed.
        self.extents.try_reserve(3).map_err(|_| Error::NoMemory)?;
        let selected = self.extents.iter().enumerate().find_map(|(index, extent)| {
            if extent.state != State::Free || extent.realm != realm || extent.arena != arena {
                return None;
            }
            let start = extent.start.checked_add(alignment - 1)? & !(alignment - 1);
            let end = start.checked_add(needed)?;
            (end <= extent.end).then_some((index, start, end))
        });
        if let Some((index, start, end)) = selected {
            let old_start = self.extents[index].start;
            let old_end = self.extents[index].end;
            self.extents[index] = Extent {
                realm,
                arena,
                start,
                end,
                nonce,
                state: State::Allocated,
            };
            if old_start < start {
                self.put(Extent {
                    realm,
                    arena,
                    start: old_start,
                    end: start,
                    nonce: 0,
                    state: State::Free,
                });
            }
            if end < old_end {
                self.put(Extent {
                    realm,
                    arena,
                    start: end,
                    end: old_end,
                    nonce: 0,
                    state: State::Free,
                });
            }
            return Ok(Reservation {
                index,
                nonce,
                address: start,
                bytes,
            });
        }
        let old_start = bump.next;
        let address = bump.reserve_aligned(bytes, alignment)?.canonical();
        let end = address.checked_add(needed).ok_or(Error::OutOfRange)?;
        let index = self.put(Extent {
            realm,
            arena,
            start: address,
            end,
            nonce,
            state: State::Allocated,
        });
        if old_start < address {
            self.put(Extent {
                realm,
                arena,
                start: old_start,
                end: address,
                nonce: 0,
                state: State::Free,
            });
        }
        Ok(Reservation {
            index,
            nonce,
            address,
            bytes,
        })
    }
    /// No allocation: each live allocation already owns its future free node.
    /// Called only after leaf removal+publication+TLBI and completion leases.
    pub(super) fn release(&mut self, reservation: Reservation) -> Result<(), Error> {
        let selected = self.extents.get(reservation.index).ok_or(Error::NotFound)?;
        if selected.state != State::Allocated
            || selected.nonce != reservation.nonce
            || selected.start != reservation.address
            || selected.end != reservation.address + reservation.bytes + PAGE
        {
            return Err(Error::AccessDenied);
        }
        let realm = selected.realm;
        let arena = selected.arena;
        for (index, other) in self.extents.iter().enumerate() {
            if index != reservation.index
                && other.state != State::Discarded
                && other.realm == realm
                && other.arena == arena
                && selected.start < other.end
                && other.start < selected.end
            {
                return Err(Error::AccessDenied);
            }
        }
        self.extents[reservation.index].state = State::Free;
        loop {
            let start = self.extents[reservation.index].start;
            let end = self.extents[reservation.index].end;
            let neighbor = self.extents.iter().enumerate().position(|(index, other)| {
                index != reservation.index
                    && other.state == State::Free
                    && other.realm == realm
                    && other.arena == arena
                    && (other.end == start || other.start == end)
            });
            let Some(index) = neighbor else {
                break;
            };
            self.extents[reservation.index].start = start.min(self.extents[index].start);
            self.extents[reservation.index].end = end.max(self.extents[index].end);
            self.extents[index].state = State::Discarded;
        }
        Ok(())
    }
    pub(super) fn retire_vm(&mut self, vm: VmId) -> Result<(), Error> {
        self.check_retire_vm(vm)?;
        for extent in &mut self.extents {
            if extent.realm == Realm::Vm(vm) {
                extent.state = State::Discarded;
            }
        }
        Ok(())
    }
    pub(super) fn check_retire_vm(&self, vm: VmId) -> Result<(), Error> {
        if self
            .extents
            .iter()
            .any(|extent| extent.realm == Realm::Vm(vm) && extent.state == State::Allocated)
        {
            return Err(Error::Busy);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completed_extents_reuse_with_guards_alignment_and_stale_token_refusal() {
        let mut pool = Pool::new();
        let mut bump = Arena {
            next: 0x3000004000,
            end: 0x3040000000,
        };
        let realm = Realm::Vm(VmId {
            slot: 3,
            generation: 9,
        });
        let a = pool
            .reserve(&mut bump, realm, 0, 3 * PAGE, 0x8000, 1)
            .unwrap();
        let b = pool
            .reserve(&mut bump, realm, 0, 2 * PAGE, 0x20000, 2)
            .unwrap();
        assert_eq!(a.address % 0x8000, 0);
        assert_eq!(b.address % 0x20000, 0);
        assert!(b.address >= a.address + 4 * PAGE);
        let high = bump.next;
        pool.release(a).unwrap();
        let again = pool.reserve(&mut bump, realm, 0, PAGE, 0x8000, 3).unwrap();
        assert_eq!(again.address, a.address);
        assert_eq!(bump.next, high);
        assert_eq!(pool.release(a), Err(Error::AccessDenied));
        pool.release(again).unwrap();
        pool.release(b).unwrap();
        let large = pool
            .reserve(&mut bump, realm, 0, 6 * PAGE, 0x8000, 4)
            .unwrap();
        assert_eq!(large.address, a.address);
        assert_eq!(bump.next, high);
        assert!(
            pool.retire_vm(VmId {
                slot: 3,
                generation: 9
            })
            .is_err()
        );
        pool.release(large).unwrap();
        pool.retire_vm(VmId {
            slot: 3,
            generation: 9,
        })
        .unwrap();
        assert!(
            pool.extents
                .iter()
                .all(|extent| extent.state == State::Discarded)
        );
    }
    #[test]
    fn owner_arenas_and_vm_incarnations_never_borrow_each_others_free_space() {
        let mut pool = Pool::new();
        let mut bump = Arena {
            next: 0x3000000000,
            end: 0x3040000000,
        };
        let first = Realm::Vm(VmId {
            slot: 3,
            generation: 9,
        });
        let a = pool.reserve(&mut bump, first, 0, PAGE, PAGE, 1).unwrap();
        pool.release(a).unwrap();
        let wrong_role = pool.reserve(&mut bump, first, 1, PAGE, PAGE, 2).unwrap();
        assert_ne!(wrong_role.address, a.address);
        let next = Realm::Vm(VmId {
            slot: 3,
            generation: 10,
        });
        let wrong_vm = pool.reserve(&mut bump, next, 0, PAGE, PAGE, 3).unwrap();
        assert_ne!(wrong_vm.address, a.address);
        assert!(pool.reserve(&mut bump, next, 0, PAGE, 0x6000, 4).is_err());
        let before = bump.next;
        assert!(
            pool.reserve(&mut bump, next, 0, u64::MAX & !(PAGE - 1), PAGE, 5)
                .is_err()
        );
        assert_eq!(bump.next, before);
    }
}
