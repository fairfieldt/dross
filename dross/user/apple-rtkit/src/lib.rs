// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded ASC4/RTKit transport. Reference: Asahi Linux Contributors, m1n1 cf37927d and Linux fc0a0695.
#![no_std]
extern crate alloc;
pub mod checked;
use alloc::boxed::Box;
use alloc::vec::Vec;
use dross_abi::io;
use dross_rt::{
    pci::{DmaBuffer, DmaSpace},
    println, sys,
};
/// An explicit device translation backend. There is no physical-DMA fallback.
/// Returned backing must stay reachable until the coprocessor is quiescent.
pub trait DmaAllocator {
    fn allocate(&mut self, bytes: usize, access: u64) -> sys::Result<DmaBuffer>;
    /// The domain and the next free device address, for a driver's restart handoff (DRIVER-RESTART.md).
    fn space(&self) -> Option<(dross_rt::Handle, u64)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owned(iova: u64, len: usize) -> DmaBuffer {
        DmaBuffer { mem: dross_rt::Handle(7), domain: dross_rt::Handle(0), ptr: 0x6000_0000_0000, iova, len }
    }
    fn running() -> Rtkit {
        let mut kit = Rtkit::with_allocator(0x1000, None, (0x2000_0000, 0x10_0000));
        (kit.ap, kit.iop, kit.started) = (12, 12, (1 << 1) | (1 << 2));
        kit.endpoints = [0x116, 0, 0, 0, 0, 0, 0, 0];
        kit.syslog_layout = Some((0xa0, 0x80));
        kit.buffers.push((1, 0xffff_ffae_0010_0000, 0x4000, Some(owned(0xffff_ffae_0010_0000, 0x4000))));
        kit.buffers.push((2, 0x2000_8000, 0x1000, None));
        kit
    }
    #[test]
    fn hand_over_then_resume_keeps_versions_endpoints_syslog_and_buffers() {
        let kit = running();
        let mut w = dross_rt::service::Writer::default();
        assert!(kit.hand_over(&mut w));
        let handoff = dross_rt::service::Handoff { bytes: w.bytes, handles: w.handles };
        let mut r = dross_rt::service::Reader::new(&handoff);
        let mut asked = Vec::new();
        let back = Rtkit::resume_owned(0x3000, None, kit.sram, &mut r, |iova, len| {
            asked.push((iova, len));
            Some(owned(iova, len))
        })
        .unwrap();
        assert!(r.done());
        assert_eq!(asked, [(0xffff_ffae_0010_0000, 0x4000)]);
        assert_eq!((back.mailbox, back.ap, back.iop, back.started), (0x3000, 12, 12, kit.started));
        assert_eq!((back.endpoints, back.syslog_layout), (kit.endpoints, kit.syslog_layout));
        let shape = |kit: &Rtkit| -> Vec<_> {
            kit.buffers.iter().map(|(ep, address, size, b)| (*ep, *address, *size, b.as_ref().map(|b| (b.iova, b.len)))).collect()
        };
        assert_eq!(shape(&back), shape(&kit));
    }
    #[test]
    fn hand_over_waits_for_queued_messages_and_resume_refuses_other_storage() {
        let mut kit = running();
        kit.messages.push_back((3, 1));
        assert!(!kit.hand_over(&mut dross_rt::service::Writer::default()));
        kit.messages.clear();
        let mut w = dross_rt::service::Writer::default();
        assert!(kit.hand_over(&mut w));
        let handoff = dross_rt::service::Handoff { bytes: w.bytes, handles: w.handles };
        let wrong = Rtkit::resume_owned(0, None, kit.sram, &mut dross_rt::service::Reader::new(&handoff), |iova, len| Some(owned(iova, len * 2)));
        assert!(wrong.is_none());
        let missing = Rtkit::resume_owned(0, None, kit.sram, &mut dross_rt::service::Reader::new(&handoff), |_, _| None);
        assert!(missing.is_none());
        let short = dross_rt::service::Handoff { bytes: handoff.bytes[..handoff.bytes.len() - 8].to_vec(), handles: Vec::new() };
        assert!(Rtkit::resume_owned(0, None, kit.sram, &mut dross_rt::service::Reader::new(&short), |i, l| Some(owned(i, l))).is_none());
    }
    #[test]
    fn a_running_coprocessor_resumes_from_its_words() {
        let sram = (0x1000, 0x4000);
        let mut rt = Rtkit::new(0, None, sram);
        rt.ap = 0x20;
        rt.iop = 0x20;
        rt.started = 1 << 2 | 1 << 4;
        rt.endpoints[0] = 0x16;
        rt.endpoints[1] = 1;
        rt.syslog_layout = Some((0x80, 16));
        rt.buffers.push((2, 0x2000, 0x800, None));
        let words = rt.resumable().unwrap();
        let back = Rtkit::resume(0, sram, &words).unwrap();
        assert_eq!((back.ap, back.iop, back.started, back.endpoints, back.syslog_layout),
                   (rt.ap, rt.iop, rt.started, rt.endpoints, rt.syslog_layout));
        assert_eq!(back.resumable().unwrap(), words);
        assert!(back.has_endpoint(32));
        assert!(Rtkit::resume(0, (0x1000, 0x1000), &words).is_none(), "buffer outside the SRAM");
        assert!(Rtkit::resume(0, sram, &words[..words.len() - 1]).is_none());
    }
    #[test]
    fn normal_reply_keeps_canonical_pointer_out_of_type_and_size() {
        let address = 0xffff_ffae_0010_0000;
        let (word, raw) = buffer_reply(2, address, 4096, 16384).unwrap();
        assert_eq!(raw, address & ((1 << 44) - 1));
        assert_eq!((word >> 52) & 255, 1);
        assert_eq!((word >> 44) & 255, 1);
        assert_eq!(word & ((1 << 44) - 1), raw);
    }
    #[test]
    fn oslog_reply_uses_its_distinct_page_address_field() {
        let address = 0xffff_ffae_0010_0000;
        let (word, raw) = buffer_reply(8, address, 255 * 4096, 1 << 20).unwrap();
        assert_eq!(word >> 56, 1);
        assert_eq!((word >> 36) & 0xfffff, 255 * 4096);
        assert_eq!((word & ((1 << 36) - 1)) << 12, raw);
        assert_eq!(raw, address & ((1 << 48) - 1));
        assert_eq!(buffer_request(8, word).unwrap(), (raw, 255 * 4096));
    }
    #[test]
    fn oslog_size_is_bytes_and_cannot_overlap_its_page_address() {
        // Aurora fc0a0695 rtkit.c: OSLOG_SIZE[55:36] is bytes and
        // OSLOG_IOVA[35:0] is pages. Aligned page counts also match m1n1.
        let (word, raw) = buffer_reply(8, 0xffff_ffae_0010_0000, 0x1234, 16384).unwrap();
        assert_eq!((word >> 36) & 0xfffff, 0x1234);
        assert_eq!(buffer_request(8, word).unwrap(), (raw, 0x1234));
        assert!(buffer_reply(8, 4096, 1 << 20, 1 << 20).is_err());
        assert!(buffer_request(8, 1 << 56).is_err());
    }
    #[test]
    fn replies_reject_truncated_addresses_short_backing_and_unrepresentable_sizes() {
        for (address, size, backing) in [
            (1 << 44, 4096, 4096),
            (0, 4096, 4096),
            (4097, 4096, 4096),
            (4096, 0, 4096),
            (4096, 1, 4096),
            (4096, 256 * 4096, 256 * 4096),
            (4096, 8192, 4096),
            ((1 << 44) - 4096, 8192, 8192),
        ] {
            assert!(buffer_reply(2, address, size, backing).is_err());
        }
    }
    struct Allocator;
    impl DmaAllocator for Allocator {
        fn allocate(&mut self, bytes: usize, access: u64) -> sys::Result<DmaBuffer> {
            assert_eq!(bytes, 255 * 4096);
            assert_eq!(access, dross_abi::dma::READ | dross_abi::dma::WRITE);
            Ok(DmaBuffer {
                mem: dross_rt::Handle(0),
                domain: dross_rt::Handle(0),
                ptr: 0,
                iova: 0xffff_ffae_0010_0000,
                len: 1 << 20,
            })
        }
    }
    #[test]
    fn allocator_padding_does_not_overflow_the_protocol_page_count() {
        // RAM-only mailbox recorder. No native syscalls or device connection.
        let mut mailbox = alloc::vec![0u64; 512];
        let mut kit = Rtkit::with_allocator(
            mailbox.as_mut_ptr() as u64,
            Some(Box::new(Allocator)),
            (0, 0),
        );
        kit.buffer(2, (1 << 52) | (255 << 44));
        assert_eq!(kit.buffers[0].2, 255 * 4096);
        assert_eq!((mailbox[0x800 / 8] >> 52) & 255, 1);
        assert_eq!((mailbox[0x800 / 8] >> 44) & 255, 255);
        assert_eq!(mailbox[0x808 / 8], 2);
        let reply = mailbox[0x800 / 8];
        mailbox[0x800 / 8] = 0;
        kit.buffer(2, (1 << 52) | (255 << 44));
        assert_eq!(kit.buffers.len(), 1);
        assert_eq!(mailbox[0x800 / 8], reply);
    }
}
impl DmaAllocator for DmaSpace {
    fn allocate(&mut self, bytes: usize, access: u64) -> sys::Result<DmaBuffer> {
        self.alloc_with(bytes, access)
    }
    fn space(&self) -> Option<(dross_rt::Handle, u64)> {
        Some((self.domain(), self.next()))
    }
}

// Reply fields describe the requested extent, not any extra granule padding.
// Keep an AGX canonical pointer's low wire bits without letting them overwrite
// the message type. Reject other out-of-width addresses rather than truncate.
fn buffer_reply(ep: u8, address: u64, requested: u64, backing: u64) -> sys::Result<(u64, u64)> {
    let oslog = ep == 8;
    let bits = if oslog { 48 } else { 44 };
    let limit = 1u64 << bits;
    let raw = address & (limit - 1);
    let canonical = if raw & (limit >> 1) != 0 {
        raw | !(limit - 1)
    } else {
        raw
    };
    let invalid_size = if oslog {
        requested > 0xfffff
    } else {
        requested % 4096 != 0 || requested / 4096 > 255
    };
    if (address != raw && address != canonical)
        || raw == 0
        || raw % 4096 != 0
        || requested == 0
        || invalid_size
        || backing < requested
        || raw.checked_add(requested).is_none_or(|end| end > limit)
    {
        return Err(dross_abi::Error::InvalidArgs);
    }
    let word = if oslog {
        (1 << 56) | (requested << 36) | (raw >> 12)
    } else {
        (1 << 52) | ((requested / 4096) << 44) | raw
    };
    Ok((word, raw))
}
fn buffer_request(ep: u8, word: u64) -> sys::Result<(u64, u64)> {
    let (address, size) = if ep == 8 {
        ((word & ((1 << 36) - 1)) << 12, (word >> 36) & 0xfffff)
    } else {
        (word & ((1 << 44) - 1), ((word >> 44) & 255) * 4096)
    };
    if size == 0 {
        return Err(dross_abi::Error::InvalidArgs);
    }
    Ok((address, size))
}
fn pause() {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
}
pub struct Rtkit {
    mailbox: u64,
    allocator: Option<Box<dyn DmaAllocator>>,
    buffers: Vec<(u8, u64, u64, Option<DmaBuffer>)>,
    sram: (u64, u64),
    pub ap: u16,
    pub iop: u16,
    started: u64,
    messages: alloc::collections::VecDeque<(u8, u64)>,
    /// Print the firmware's syslog entries (entry size, count) once it publishes the layout.
    pub syslog: bool,
    syslog_layout: Option<(usize, usize)>,
    /// The endpoints the firmware announced, one bit each.
    pub endpoints: [u32; 8],
}
impl Rtkit {
    /// Radio's bounded post-start path. Legacy send/work remain unchanged.
    /// `payload` is owner-held SRAM, never a client-supplied address.
    pub fn send_checked(
        &self,
        ep: u8,
        message: u64,
        payload: Option<(u64, u32)>,
        clock: &mut checked::Clock,
        deadline: u64,
    ) -> Result<(), checked::Error> {
        checked::send(
            &mut checked::Native,
            self.mailbox,
            ep,
            message,
            payload,
            clock,
            deadline,
        )
    }
    /// Only initialized traffic is admitted during a bounded radio transaction.
    /// New buffers/renegotiation/crash traffic require retained unavailability,
    /// rather than another allocation lifetime or any nested legacy sender.
    pub fn work_checked(
        &mut self,
        clock: &mut checked::Clock,
        deadline: u64,
    ) -> Result<(), checked::Error> {
        self.work_checked_with(&mut checked::Native, clock, deadline)
    }
    fn work_checked_with(
        &mut self,
        io: &mut impl checked::Io,
        clock: &mut checked::Clock,
        deadline: u64,
    ) -> Result<(), checked::Error> {
        let mut published = false;
        for _ in 0..256 {
            checked::check(io, clock, deadline, published)?;
            let empty = io.read32(self.mailbox + 0x114) & (1 << 17) != 0;
            checked::check(io, clock, deadline, published)?;
            if empty {
                break;
            }
            let msg = io.read64(self.mailbox + 0x830);
            checked::check(io, clock, deadline, published)?;
            let ep = io.read64(self.mailbox + 0x838) as u8;
            io.fence();
            checked::check(io, clock, deadline, published)?;
            let kind = (msg >> 52) & 255;
            let reply = if ep == 0 {
                match kind {
                    7 => {
                        self.iop = msg as u16;
                        None
                    }
                    0xb => {
                        self.ap = msg as u16;
                        None
                    }
                    3 => Some((0, 4 << 52)),
                    4 => None,
                    _ => return Err(clock.refuse(published)),
                }
            } else if ep == 2 && kind == 5
                || ep == 4 && matches!(kind, 8 | 12)
                || ep == 8 && msg >> 56 == 2
            {
                if ep == 8 && msg & 0x00ffffff00000000 != 0 {
                    return Err(clock.refuse(published));
                }
                Some((ep, msg))
            } else if ep == 2 && kind == 8 {
                None
            } else if ep >= 0x20 {
                if self.messages.len() >= 32 || self.messages.try_reserve(1).is_err() {
                    return Err(clock.refuse(published));
                }
                self.messages.push_back((ep, msg));
                None
            } else {
                return Err(clock.refuse(published));
            };
            if let Some((ep, msg)) = reply {
                checked::send(io, self.mailbox, ep, msg, None, clock, deadline).map_err(
                    |mut error| {
                        error.may_have_published |= published;
                        error
                    },
                )?;
                published = true;
            }
        }
        checked::check(io, clock, deadline, published)
    }
    pub fn new(mailbox: u64, space: Option<DmaSpace>, sram: (u64, u64)) -> Self {
        Self::with_allocator(
            mailbox,
            space.map(|space| Box::new(space) as Box<dyn DmaAllocator>),
            sram,
        )
    }
    pub fn with_allocator(
        mailbox: u64,
        allocator: Option<Box<dyn DmaAllocator>>,
        sram: (u64, u64),
    ) -> Self {
        Self {
            mailbox,
            allocator,
            sram,
            buffers: Vec::new(),
            ap: 0,
            iop: 0,
            started: 0,
            messages: alloc::collections::VecDeque::new(),
            syslog: false,
            syslog_layout: None,
            endpoints: [0; 8],
        }
    }
    /// Where this coprocessor's RTKit session stands, for a driver's restart handoff (DRIVER-RESTART.md): the
    /// versions, the started and announced endpoints, the syslog layout and the buffers it was given. The
    /// buffers' memory is not written: the driver hands it over its own way, and `resume` asks for it back.
    /// False while messages are queued: hand over only between them.
    pub fn hand_over(&self, w: &mut dross_rt::service::Writer) -> bool {
        if !self.messages.is_empty() {
            return false;
        }
        w.u64(self.ap.into()).u64(self.iop.into()).u64(self.started);
        for word in self.endpoints {
            w.u64(word.into());
        }
        let (size, count) = self.syslog_layout.unwrap_or((usize::MAX, usize::MAX));
        w.u64(size as u64).u64(count as u64).u64(self.buffers.len() as u64);
        for (ep, address, size, storage) in &self.buffers {
            w.u64((*ep).into()).u64(*address).u64(*size);
            match storage {
                Some(buffer) => w.u64(1).u64(buffer.iova).u64(buffer.len as u64),
                None => w.u64(0),
            };
        }
        true
    }
    /// The RTKit session an earlier run handed over (`hand_over`), on a coprocessor that is still running:
    /// no handshake, no endpoint started again. `storage` gives back each buffer the earlier run allocated,
    /// from its device address and length. None if the handoff is not one this build reads. For a coprocessor
    /// whose buffers are all in its SRAM, `resumable` and `resume` need no storage.
    pub fn resume_owned(
        mailbox: u64,
        allocator: Option<Box<dyn DmaAllocator>>,
        sram: (u64, u64),
        r: &mut dross_rt::service::Reader,
        mut storage: impl FnMut(u64, usize) -> Option<DmaBuffer>,
    ) -> Option<Self> {
        let mut kit = Self::with_allocator(mailbox, allocator, sram);
        kit.ap = u16::try_from(r.u64()?).ok()?;
        kit.iop = u16::try_from(r.u64()?).ok()?;
        kit.started = r.u64()?;
        for word in &mut kit.endpoints {
            *word = u32::try_from(r.u64()?).ok()?;
        }
        let (size, count) = (r.u64()?, r.u64()?);
        if (size, count) != (u64::MAX, u64::MAX) {
            kit.syslog_layout = Some((usize::try_from(size).ok()?, usize::try_from(count).ok()?));
        }
        for _ in 0..r.u64()? {
            let (ep, address, size) = (u8::try_from(r.u64()?).ok()?, r.u64()?, r.u64()?);
            let owned = match r.u64()? {
                0 => None,
                1 => {
                    let (iova, len) = (r.u64()?, usize::try_from(r.u64()?).ok()?);
                    let buffer = storage(iova, len)?;
                    (buffer.iova == iova && buffer.len == len).then_some(buffer)?.into()
                }
                _ => return None,
            };
            kit.buffers.push((ep, address, size, owned));
        }
        Some(kit)
    }
    /// What a restarted owner needs to keep talking to a coprocessor that is already running,
    /// without a new boot handshake (DRIVER-RESTART.md): power states, started and announced
    /// endpoints, the syslog layout and the firmware's SRAM buffers. None if a buffer is
    /// owner-allocated DMA, which needs the allocator's handoff (`space`) instead.
    pub fn resumable(&self) -> Option<Vec<u64>> {
        let mut words = alloc::vec![self.ap as u64, self.iop as u64, self.started];
        words.extend(self.endpoints.chunks(2).map(|pair| pair[0] as u64 | (pair[1] as u64) << 32));
        let (size, count) = self.syslog_layout.map_or((u64::MAX, 0), |(size, count)| (size as u64, count as u64));
        words.extend([size, count, self.buffers.len() as u64]);
        for (ep, address, size, storage) in &self.buffers {
            if storage.is_some() {
                return None;
            }
            words.extend([*ep as u64, *address, *size]);
        }
        Some(words)
    }
    /// An owner for a coprocessor a previous run started, from its `resumable` words. None if
    /// they don't decode or a buffer lies outside the SRAM.
    pub fn resume(mailbox: u64, sram: (u64, u64), words: &[u64]) -> Option<Self> {
        let mut rt = Self::new(mailbox, None, sram);
        let (head, rest) = words.split_at_checked(10)?;
        rt.ap = u16::try_from(head[0]).ok()?;
        rt.iop = u16::try_from(head[1]).ok()?;
        rt.started = head[2];
        for (i, pair) in head[3..7].iter().enumerate() {
            rt.endpoints[2 * i] = *pair as u32;
            rt.endpoints[2 * i + 1] = (*pair >> 32) as u32;
        }
        rt.syslog_layout = (head[7] != u64::MAX).then_some((head[7] as usize, head[8] as usize));
        if rest.len() != usize::try_from(head[9]).ok()?.checked_mul(3)? {
            return None;
        }
        for buffer in rest.chunks(3) {
            let (ep, address, size) = (u8::try_from(buffer[0]).ok()?, buffer[1], buffer[2]);
            if address < sram.0 || address.checked_add(size)? > sram.0 + sram.1 {
                return None;
            }
            rt.buffers.push((ep, address, size, None));
        }
        Some(rt)
    }
    /// Forget a boot that has ended (the owner stopped the coprocessor), ready for the next one.
    /// Buffers stay: a firmware that asks again for the same ones gets the same ones.
    pub fn restarted(&mut self) {
        self.ap = 0;
        self.iop = 0;
        self.started = 0;
        self.endpoints = [0; 8];
        self.syslog_layout = None;
        self.messages.clear();
    }
    /// Whether firmware messages are queued and not yet handled: a handoff waits until they are.
    pub fn has_queued(&self) -> bool {
        !self.messages.is_empty()
    }
    /// The allocator's domain and next free device address, for a restart handoff.
    pub fn space(&self) -> Option<(dross_rt::Handle, u64)> {
        self.allocator.as_ref()?.space()
    }
    pub fn has_endpoint(&self, endpoint: u8) -> bool {
        self.endpoints[endpoint as usize / 32] & (1 << (endpoint % 32)) != 0
    }
    /// Starts an application endpoint the firmware announced.
    pub fn start_endpoint(&self, endpoint: u8) {
        self.send(0, (5 << 52) | ((endpoint as u64) << 32) | 2);
    }
    pub fn receive(&mut self) -> Option<(u8, u64)> {
        self.messages.pop_front()
    }
    pub fn allocate(&mut self, size: usize, access: u64) -> DmaBuffer {
        self.allocator
            .as_mut()
            .expect("coprocessor DMA authority")
            .allocate(size, access)
            .expect("coprocessor DMA buffer")
    }

    pub fn send(&self, ep: u8, message: u64) {
        let until = sys::after_ms(1000);
        while io::read32(self.mailbox + 0x110) & (1 << 16) != 0 {
            assert!(sys::clock() < until, "RTKit mailbox full");
            pause();
        }
        io::write64(self.mailbox + 0x800, message);
        io::device_fence();
        io::write64(self.mailbox + 0x808, ep as u64);
        io::device_fence();
    }
    fn buffer(&mut self, ep: u8, msg: u64) {
        let (address, size) = buffer_request(ep, msg).expect("RTKit buffer size/address fields");
        if let Some(old) = self.buffers.iter().find(|b| b.0 == ep) {
            assert!(ep != 1, "RTKit firmware crash, buffer {:#x}", old.1);
            assert!(
                size == old.2 && (address == old.1 || address == 0 && old.3.is_some()),
                "RTKit attempted buffer replacement"
            );
            if let Some(buffer) = &old.3 {
                let (reply, _) = buffer_reply(ep, buffer.iova, size, buffer.len as u64)
                    .expect("RTKit retained buffer address/extent");
                self.send(ep, reply);
            }
            return;
        }
        let (address, storage) = if address == 0 {
            let buffer = self
                .allocator
                .as_mut()
                .expect("no DMA authority for this coprocessor")
                .allocate(size as usize, dross_abi::dma::READ | dross_abi::dma::WRITE)
                .expect("RTKit isolated DMA buffer");
            let (reply, wire_address) = buffer_reply(ep, buffer.iova, size, buffer.len as u64)
                .expect("RTKit allocated buffer address/extent");
            self.send(ep, reply);
            (wire_address, Some(buffer))
        } else {
            assert!(
                address >= self.sram.0
                    && address
                        .checked_add(size)
                        .is_some_and(|end| end <= self.sram.0 + self.sram.1),
                "RTKit preallocated buffer outside delegated SRAM"
            );
            (address, None)
        };
        println!("RTKit buffer: endpoint {ep}, address {address:#x}, {size} bytes");
        self.buffers.push((ep, address, size, storage));
    }
    /// One syslog entry, as m1n1's rtkit.c reads it: header, unknown word,
    /// 24-byte context, then the message, in a buffer this owner allocated.
    fn print_syslog(&self, index: usize) {
        let (Some((size, count)), true) = (self.syslog_layout, self.syslog) else {
            return;
        };
        let Some(buffer) = self
            .buffers
            .iter()
            .find(|b| b.0 == 2)
            .and_then(|b| b.3.as_ref())
        else {
            return;
        };
        let entry = 8 + 24 + size;
        if index >= count || (index + 1) * entry > buffer.len {
            return;
        }
        let mut bytes = alloc::vec![0u8; entry];
        for (i, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: inside the syslog buffer's live mapping, checked above.
            *byte =
                unsafe { ((buffer.ptr as usize + index * entry + i) as *const u8).read_volatile() };
        }
        let text = |b: &[u8]| {
            let b = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
            alloc::string::String::from(alloc::string::String::from_utf8_lossy(b).trim_end())
        };
        println!(
            "RTKit syslog {}: {}",
            text(&bytes[8..32]),
            text(&bytes[32..])
        );
    }
    pub fn work(&mut self) {
        for _ in 0..256 {
            if io::read32(self.mailbox + 0x114) & (1 << 17) != 0 {
                break;
            }
            let msg = io::read64(self.mailbox + 0x830);
            let ep = io::read64(self.mailbox + 0x838) as u8;
            io::device_fence();
            let kind = (msg >> 52) & 255;
            if ep == 0 {
                match kind {
                    1 => {
                        let min = msg as u16;
                        let max = (msg >> 16) as u16;
                        let version = max.min(12);
                        assert!(min <= version, "RTKit protocol version");
                        self.send(0, (2 << 52) | ((version as u64) << 16) | version as u64);
                        println!("RTKit negotiated version {version}");
                    }
                    8 => {
                        let base = (msg >> 32) & 7;
                        let last = msg & (1 << 51) != 0;
                        let bitmap = msg as u32;
                        self.endpoints[base as usize] |= bitmap;
                        self.send(
                            0,
                            (8 << 52) | ((last as u64) << 51) | (base << 32) | (!last as u64),
                        );
                        for bit in 0..32 {
                            let endpoint = base * 32 + bit;
                            if bitmap & (1 << bit) != 0
                                && matches!(endpoint, 1 | 2 | 4 | 8)
                                && self.started & (1 << endpoint) == 0
                            {
                                self.send(0, (5 << 52) | (endpoint << 32) | 2);
                                self.started |= 1 << endpoint;
                            }
                        }
                        if last {
                            self.send(0, (0xb << 52) | 0x20);
                        }
                    }
                    7 => self.iop = msg as u16,
                    0xb => self.ap = msg as u16,
                    3 => self.send(0, 4 << 52),
                    4 => {}
                    _ => panic!("unsupported RTKit management message {msg:#x}"),
                }
            } else if matches!(ep, 1 | 2 | 4) && kind == 1 || ep == 8 && (msg >> 56) == 1 {
                self.buffer(ep, msg);
            } else if ep == 2 && kind == 5
                || ep == 4 && matches!(kind, 8 | 12)
                || ep == 8 && (msg >> 56) == 2
            {
                if ep == 2 {
                    self.print_syslog(msg as u8 as usize);
                }
                if ep == 8 {
                    assert_eq!(msg & 0x00ffffff00000000, 0, "unsupported OSLog channel");
                }
                self.send(ep, msg);
            } else if ep == 2 && kind == 8 {
                // Firmware publishes its log layout; no reply is required.
                self.syslog_layout =
                    Some((((msg >> 24) & 0xffff) as usize, (msg & 0xffff) as usize));
            } else if ep >= 0x20 {
                assert!(self.messages.len() < 32, "RTKit application mailbox limit");
                self.messages.push_back((ep, msg));
            } else {
                println!("RTKit unhandled endpoint {ep}: {msg:#x}");
            }
        }
    }
}
