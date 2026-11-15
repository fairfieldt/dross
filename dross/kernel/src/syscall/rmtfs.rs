//! Exact fixed inputs and internal consume reservations. Reservation is NOT a
//! channel transfer and needs no TRANSFER right on issuer/source handles.
use crate::{
    board::{qcom_power::Lease, qcom_rmtfs::Issuer},
    iommu::Domain,
    memory::Memory,
    object::{Entry, HandleTable, get_obj},
    process::Process,
    resource::{Kind, Resource},
};
use alloc::sync::Arc;
use dross_abi::{Error, rights};
pub(super) struct ReservedInputs {
    process: Arc<Process>,
    slots: [Option<(u32, u64, Entry)>; 5],
    finished: bool,
}
impl ReservedInputs {
    pub(super) fn reserve(
        process: &Arc<Process>,
        table: &mut HandleTable,
        ids: &[u32],
    ) -> Result<Self, Error> {
        if ids.is_empty()
            || ids.len() > 5
            || ids.iter().enumerate().any(|(i, h)| ids[..i].contains(h))
        {
            return Err(Error::InvalidArgs);
        }
        let mut result = Self {
            process: process.clone(),
            slots: core::array::from_fn(|_| None),
            finished: false,
        };
        for (i, id) in ids.iter().enumerate() {
            match table.reserve_transfer(*id) {
                Ok((entry, token)) => result.slots[i] = Some((*id, token, entry)),
                Err(error) => {
                    for slot in &mut result.slots {
                        if let Some((h, t, e)) = slot.take() {
                            assert!(table.finish_transfer(h, t, Some(e)).is_none());
                        }
                    }
                    result.finished = true;
                    return Err(error);
                }
            }
        }
        Ok(result)
    }
    pub(super) fn belongs(&self, process: &Arc<Process>) -> bool {
        Arc::ptr_eq(process, &self.process)
    }
    pub(super) fn valid(&self, table: &HandleTable) -> bool {
        !self.finished
            && self
                .slots
                .iter()
                .flatten()
                .all(|(h, t, _)| table.reserved(*h, *t))
    }
    pub(super) fn consume_locked(&self, table: &mut HandleTable) {
        for (h, t, _) in self.slots.iter().flatten() {
            assert!(table.finish_transfer(*h, *t, None).is_none());
        }
    }
    pub(super) fn restore_consumed_locked(&mut self, table: &mut HandleTable) {
        for slot in &mut self.slots {
            if let Some((h, _, e)) = slot.take() {
                table.restore(h, e);
            }
        }
        self.finished = true;
    }
    pub(super) fn consumed(&mut self) {
        self.finished = true;
    }
}
impl Drop for ReservedInputs {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut discarded: [Option<Entry>; 5] = core::array::from_fn(|_| None);
        {
            let mut table = self.process.handles.lock();
            for (i, slot) in self.slots.iter_mut().enumerate() {
                if let Some((h, t, e)) = slot.take() {
                    discarded[i] = table.finish_transfer(h, t, Some(e));
                }
            }
        }
        // A canceled process may return owners. Drop them only after unlocking.
        drop(discarded);
    }
}
pub(super) struct BindInputs {
    pub authority: Arc<Resource>,
    pub lease: Arc<Lease>,
    pub domain: Arc<Domain>,
    pub reserved: ReservedInputs,
}
pub(super) struct SealInputs {
    pub issuer: Arc<Issuer>,
    pub images: [Arc<Memory>; 4],
    pub reserved: ReservedInputs,
}
fn handle(n: u64) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| Error::BadHandle)
}
pub(super) fn bind(process: &Arc<Process>, args: [u64; 6]) -> Result<BindInputs, Error> {
    if args[3..].iter().any(|n| *n != 0) {
        return Err(Error::InvalidArgs);
    }
    let ids = [handle(args[0])?, handle(args[1])?, handle(args[2])?];
    if ids.iter().enumerate().any(|(i, n)| ids[..i].contains(n)) {
        return Err(Error::InvalidArgs);
    }
    let mut table = process.handles.lock();
    let authority = get_obj!(table, ids[0], Resource, rights::WRITE)?;
    if authority.kind != Kind::RmtfsPublisher {
        return Err(Error::WrongType);
    }
    if authority.base != 1 || authority.size != 1 {
        return Err(Error::AccessDenied);
    }
    let lease = get_obj!(table, ids[1], PowerLease, rights::WRITE)?.present(process)?;
    let domain = get_obj!(table, ids[2], Domain, rights::WRITE)?;
    let reserved = ReservedInputs::reserve(process, &mut table, &ids[..1])?;
    Ok(BindInputs {
        authority,
        lease,
        domain,
        reserved,
    })
}
pub(super) fn seal(process: &Arc<Process>, args: [u64; 6]) -> Result<SealInputs, Error> {
    if args[5] != 0 {
        return Err(Error::InvalidArgs);
    }
    let mut ids = [0; 5];
    for (i, n) in ids.iter_mut().enumerate() {
        *n = handle(args[i])?
    }
    if ids.iter().enumerate().any(|(i, n)| ids[..i].contains(n)) {
        return Err(Error::InvalidArgs);
    }
    let mut table = process.handles.lock();
    let issuer = get_obj!(table, ids[0], RmtfsIssuer, rights::WRITE)?;
    let mut images: [Option<Arc<Memory>>; 4] = core::array::from_fn(|_| None);
    for i in 0..4 {
        let image = get_obj!(table, ids[i + 1], Memory, rights::READ)?;
        if table.get(ids[i + 1])?.rights & rights::WRITE != 0
            || !image.is_private_output(crate::board::qcom_rmtfs::IMAGE_BYTES[i])
        {
            return Err(Error::AccessDenied);
        }
        if images[..i].iter().flatten().any(|p| Arc::ptr_eq(p, &image)) {
            return Err(Error::InvalidArgs);
        }
        images[i] = Some(image);
    }
    let images = images.map(|m| m.unwrap());
    let reserved = ReservedInputs::reserve(process, &mut table, &ids)?;
    Ok(SealInputs {
        issuer,
        images,
        reserved,
    })
}
