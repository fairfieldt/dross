//! WCN3990 64-bit Copy Engine descriptors and source-ring ownership.
//! Linux v6.12 ce.c/ce.h and wcn3990_values in hw.c. No register access.
use crate::{Error, Result, le16, le32, le64};
use alloc::{vec, vec::Vec};
pub const DESCRIPTOR_BYTES: usize = 16;
pub const ADDRESS_LIMIT: u64 = 1 << 35;

/// A simple, non-gather, native-endian TX buffer. Address is an admitted DMA
/// address, never a CPU pointer. Platform pins/cache preparation precede publication.
pub fn transmit(address: u64, length: u16, transfer: u16) -> Result<[u8; 16]> {
    if address >= ADDRESS_LIMIT || length == 0 || transfer > 0xfff {
        return Err(Error::Range);
    }
    let mut b = [0; 16];
    b[..8].copy_from_slice(&address.to_le_bytes());
    b[8..10].copy_from_slice(&length.to_le_bytes());
    b[10..12].copy_from_slice(&(transfer << 4).to_le_bytes());
    Ok(b)
}
pub fn receive(address: u64) -> Result<[u8; 16]> {
    if address >= ADDRESS_LIMIT {
        return Err(Error::Range);
    }
    let mut b = [0; 16];
    b[..8].copy_from_slice(&address.to_le_bytes());
    Ok(b)
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Completion {
    pub length: u16,
    pub transfer: u16,
    pub swapped: bool,
    pub hash: u32,
}
pub fn completed_receive(bytes: &[u8], posted_address: u64, capacity: u16) -> Result<Option<Completion>> {
    if bytes.len() != 16 {
        return Err(Error::Length);
    }
    if posted_address >= ADDRESS_LIMIT || le64(&bytes[..8])? != posted_address {
        return Err(Error::Correlation);
    }
    let length = le16(&bytes[8..10])?;
    // Linux explicitly waits when DRRI advances before nbytes becomes visible.
    if length == 0 {
        return Ok(None);
    }
    if length > capacity {
        return Err(Error::Range);
    }
    let flags = le16(&bytes[10..12])?;
    Ok(Some(Completion { length, transfer: (flags & 0xfff0) >> 4, swapped: flags & 2 != 0, hash: le32(&bytes[12..])? }))
}

#[derive(Clone, Copy)]
struct Slot {
    token: u64,
    published: bool,
}
pub struct SourceRing {
    slots: Vec<Option<Slot>>,
    producer: usize,
    consumer: usize,
    prepared: Option<usize>,
    uncertain: bool,
}
impl SourceRing {
    /// Fresh stopped ring only; live hardware indices must never be overwritten
    /// to make an old ring fit this constructor's initial state.
    pub fn new(entries: usize) -> Result<Self> {
        if !entries.is_power_of_two() || !(2..=4096).contains(&entries) {
            return Err(Error::Range);
        }
        Ok(Self { slots: vec![None; entries], producer: 0, consumer: 0, prepared: None, uncertain: false })
    }
    pub fn prepare(&mut self, address: u64, length: u16, transfer: u16, token: u64) -> Result<(usize, [u8; 16])> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        if self.prepared.is_some() || (self.producer + 1) % self.slots.len() == self.consumer {
            return Err(Error::Busy);
        }
        let descriptor = transmit(address, length, transfer)?;
        let index = self.producer;
        if self.slots[index].is_some() {
            return Err(Error::Uncertain);
        }
        self.slots[index] = Some(Slot { token, published: false });
        self.prepared = Some(index);
        Ok((index, descriptor))
    }
    /// The caller must have written/cleaned the descriptor and retained its DMA
    /// buffer before publishing the returned new write index to the device.
    pub fn publish(&mut self, index: usize) -> Result<usize> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        if self.prepared != Some(index) {
            return Err(Error::Correlation);
        }
        self.slots[index].as_mut().ok_or(Error::Missing)?.published = true;
        self.producer = (self.producer + 1) % self.slots.len();
        self.prepared = None;
        Ok(self.producer)
    }
    pub fn cancel_prepared(&mut self) -> Result<u64> {
        let index = self.prepared.take().ok_or(Error::Correlation)?;
        let slot = self.slots[index].take().ok_or(Error::Missing)?;
        if slot.published {
            return Err(Error::Uncertain);
        }
        Ok(slot.token)
    }
    /// A timeout quarantines every outstanding slot without releasing tokens.
    pub fn timeout(&mut self) {
        self.uncertain = true;
    }
    /// Only an actual device completion index retires published ownership.
    /// Hardware and descriptor cache invalidation must precede this call.
    pub fn complete(&mut self, hardware_index: usize) -> Result<Vec<u64>> {
        if hardware_index >= self.slots.len() {
            return Err(Error::Range);
        }
        let mask = self.slots.len() - 1;
        let count = hardware_index.wrapping_sub(self.consumer) & mask;
        let pending = self.producer.wrapping_sub(self.consumer) & mask;
        if count > pending {
            return Err(Error::Correlation);
        }
        for n in 0..count {
            if self.slots[(self.consumer + n) & mask].is_none_or(|s| !s.published) {
                return Err(Error::Uncertain);
            }
        }
        let mut completed = Vec::with_capacity(count);
        for _ in 0..count {
            let slot = self.slots[self.consumer].take().ok_or(Error::Missing)?;
            completed.push(slot.token);
            self.consumer = (self.consumer + 1) & mask;
        }
        Ok(completed)
    }
}
