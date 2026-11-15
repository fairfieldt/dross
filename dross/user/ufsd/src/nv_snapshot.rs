//! Fixed handset3563e30d feasibility qualification, not a block service or seal.
//! Unknown DMA ownership pins the actual inventory and staging until reset.
use super::{DmaMemory, Error, Hardware, Header, NvInventory, Refusal, Result};
use alloc::vec::Vec;
use core::mem::ManuallyDrop;
use qcom_rmtfs::{metadata, wire::Path};
pub const PAYLOAD_BLOCKS: u32 = 1568;
const SIZES: [usize; 4] = [2097152, 2097152, 2097152, 131072];
pub struct NvStaging {
    images: [Vec<u8>; 4],
    #[cfg(feature = "native")]
    native: Option<[NativeImage; 4]>,
}
#[cfg(feature = "native")]
struct NativeImage {
    memory: dross_rt::Handle,
    address: u64,
    bytes: usize,
}
#[cfg(feature = "native")]
impl NativeImage {
    fn allocate(bytes: usize) -> Result<Self> {
        use dross_abi::vm;
        use dross_rt::sys;
        let memory = sys::mem_create(bytes as u64, 0).map_err(|_| Error::BadMemory)?;
        match sys::vm_map(memory, 0, bytes as u64, 0, vm::READ | vm::WRITE) {
            Ok(address) => Ok(Self {
                memory,
                address,
                bytes,
            }),
            Err(_) => {
                let _ = sys::close(memory);
                Err(Error::BadMemory)
            }
        }
    }
    fn zero(&mut self) {
        for at in 0..self.bytes {
            unsafe { core::ptr::write_volatile((self.address as *mut u8).add(at), 0) }
        }
    }
}
#[cfg(feature = "native")]
impl Drop for NativeImage {
    fn drop(&mut self) {
        self.zero();
        let _ = dross_rt::sys::vm_unmap(self.address, self.bytes as u64);
        let _ = dross_rt::sys::close(self.memory);
    }
}

impl NvStaging {
    /// Ordinary CPU RAM only. No mapping, device address, output or digest API.
    pub fn allocate() -> Result<Self> {
        let mut images = core::array::from_fn(|_| Vec::new());
        for (image, size) in images.iter_mut().zip(SIZES) {
            image
                .try_reserve_exact(size)
                .map_err(|_| Error::BadMemory)?;
            image.resize(size, 0);
        }
        Ok(Self {
            images,
            #[cfg(feature = "native")]
            native: None,
        })
    }
    /// Four ordinary private Memory owners, mapped only as CPU staging. They
    /// are never members of the UFS DMA space and expose no payload API.
    #[cfg(feature = "native")]
    pub fn allocate_native() -> Result<Self> {
        let mut owners = Vec::new();
        owners.try_reserve_exact(4).map_err(|_| Error::BadMemory)?;
        for size in SIZES {
            owners.push(NativeImage::allocate(size)?);
        }
        Ok(Self {
            images: core::array::from_fn(|_| Vec::new()),
            native: Some(owners.try_into().map_err(|_| Error::BadMemory)?),
        })
    }
    fn len(&self, index: usize) -> usize {
        #[cfg(feature = "native")]
        if let Some(images) = &self.native {
            return images[index].bytes;
        }
        self.images[index].len()
    }
    fn write(&mut self, index: usize, at: usize, bytes: &[u8]) {
        #[cfg(feature = "native")]
        if let Some(images) = &self.native {
            assert!(at + bytes.len() <= images[index].bytes);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (images[index].address as *mut u8).add(at),
                    bytes.len(),
                );
            }
            return;
        }
        self.images[index][at..at + bytes.len()].copy_from_slice(bytes);
    }
    fn zero(&mut self) {
        #[cfg(feature = "native")]
        if let Some(images) = &mut self.native {
            for image in images {
                image.zero();
            }
            return;
        }
        for image in &mut self.images {
            for byte in image {
                unsafe { core::ptr::write_volatile(byte, 0) }
            }
        }
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Fresh,
    Capturing,
    Complete,
    Failed,
    Drained,
    Stopped,
}
pub struct NvSnapshot<H: Hardware, C: DmaMemory> {
    inventory: ManuallyDrop<NvInventory<H, C>>,
    staging: ManuallyDrop<NvStaging>,
    state: State,
    blocks: u32,
}
/// Before either entry-array read, reject a changed exact header policy. The
/// real parser additionally bounds entries outside this known usable region.
pub(super) fn check_header(h: &Header) -> Result<()> {
    let e = metadata::HANDSETS.iter().find(|e| e.disk == h.disk).copied().unwrap_or(metadata::CAPTURED);
    if h.entry_count != e.entry_count
        || h.entries_crc != e.entry_array_crc32
        || h.first_usable != e.usable_first
        || h.last_usable != e.usable_last
        || h.disk != e.disk
    {
        return Err(Error::Refused(Refusal::Gate));
    }
    Ok(())
}
fn policy(report: &super::NvReport) -> Result<metadata::Validated> {
    if report.identities.len() != report.table.partitions.len() {
        return Err(Error::Malformed);
    }
    let mut parts = Vec::new();
    parts
        .try_reserve_exact(report.identities.len())
        .map_err(|_| Error::BadMemory)?;
    for (p, g) in report.table.partitions.iter().zip(&report.identities) {
        parts.push(metadata::Partition {
            name: &p.name,
            first: p.first,
            last: p.last,
            attributes: g.attributes,
            kind: g.kind,
            unique: g.unique,
        });
    }
    let t = &report.table;
    metadata::validate(&metadata::Metadata {
        lun: 5,
        block_bytes: t.identification.block_bytes,
        blocks: t.identification.blocks,
        entry_count: t.header.entry_count,
        entry_array_crc32: t.header.entries_crc,
        usable_first: t.header.first_usable,
        usable_last: t.header.last_usable,
        disk: t.header.disk,
        partitions: &parts,
    })
    .map_err(|_| Error::Refused(Refusal::Gate))
}
impl<H: Hardware, C: DmaMemory> NvSnapshot<H, C> {
    /// Consumes the real fixed inventory. There is no caller report, LUN, path,
    /// offset, span or output window parameter. Allocating staging precedes DMA.
    pub fn new(inventory: NvInventory<H, C>, staging: NvStaging) -> Self {
        Self {
            inventory: ManuallyDrop::new(inventory),
            staging: ManuallyDrop::new(staging),
            state: State::Fresh,
            blocks: 0,
        }
    }
    pub fn blocks(&self) -> u32 {
        self.blocks
    }
    pub fn capture(&mut self) -> Result<()> {
        if self.state != State::Fresh {
            return Err(Error::Poisoned);
        }
        self.state = State::Capturing;
        let result = self.capture_inner();
        self.state = if result.is_ok() {
            State::Complete
        } else {
            State::Failed
        };
        result
    }
    fn capture_inner(&mut self) -> Result<()> {
        let id = self.inventory.identify()?;
        if id.blocks != metadata::CAPTURED.blocks || id.block_bytes != metadata::BLOCK_BYTES {
            return Err(Error::Refused(Refusal::Geometry));
        }
        let report = self.inventory.read_gpt_checked(true)?;
        let accepted = policy(&report)?;
        let probe = &mut self.inventory.0;
        if probe.nv_next.is_some() || probe.read_fence.is_some() {
            return Err(Error::Refused(Refusal::Gate));
        }
        probe.nv_next = Some(32);
        for path in Path::ALL {
            let span = accepted.span(path);
            let image_len = self.staging.len(path.index());
            if span.lun != 5
                || span.bytes as usize != image_len
                || probe.nv_next != Some(span.first)
            {
                return probe.fail(Error::Refused(Refusal::Gate));
            }
            for offset in 0..span.blocks {
                let lba = span.first + offset;
                let mut bytes = match probe.read_one(lba) {
                    Ok(v) => v,
                    Err(e) => return probe.fail(e),
                };
                let at = offset as usize * 4096;
                self.staging.write(path.index(), at, &bytes);
                for byte in &mut bytes {
                    unsafe { core::ptr::write_volatile(byte, 0) }
                }
                self.blocks += 1;
                probe.nv_next = Some(lba + 1);
            }
        }
        if self.blocks != PAYLOAD_BLOCKS {
            return probe.fail(Error::Malformed);
        }
        Ok(())
    }
    /// Trusted source-only publisher path. The real fixed driver must have
    /// completed capture before any handle is sealed. No payload returns.
    #[cfg(all(feature = "native", target_arch = "aarch64"))]
    pub fn seal_backing(
        &mut self,
        issuer: dross_rt::Handle,
    ) -> core::result::Result<dross_rt::Handle, dross_rt::Error> {
        use dross_abi::{Error as NativeError, rights};
        use dross_rt::sys;
        if self.state != State::Complete || self.staging.native.is_none() {
            return Err(NativeError::AccessDenied);
        }
        self.inventory.finish().map_err(|_| NativeError::Busy)?;
        self.inventory
            .0
            .control
            .write(0, &[0; super::CONTROL_BYTES]);
        self.inventory.0.control.flush(0, super::CONTROL_BYTES);
        self.state = State::Drained;
        let mut sources = [dross_rt::Handle(0); 4];
        for (i, image) in self.staging.native.as_ref().unwrap().iter().enumerate() {
            sources[i] = sys::dup(image.memory, rights::READ | rights::DUPLICATE)?;
        }
        let result = sys::rmtfs_backing_seal(issuer, sources);
        if result.is_ok() {
            self.staging.zero();
            self.state = State::Stopped;
        } else {
            self.state = State::Failed;
        }
        result
    }
    /// The modem service's files (5.3): after a complete capture, stop the probe and hand the four images over
    /// as Memory handles (modemst1, modemst2, fsg, fsc; READ, MAP, TRANSFER, DUPLICATE), unzeroed, instead of
    /// sealing them in the kernel. The caller sends them on and closes its handles.
    #[cfg(all(feature = "native", target_arch = "aarch64"))]
    pub fn publish(&mut self) -> core::result::Result<[dross_rt::Handle; 4], dross_rt::Error> {
        use dross_abi::{Error as NativeError, rights};
        use dross_rt::sys;
        if self.state != State::Complete || self.staging.native.is_none() {
            return Err(NativeError::AccessDenied);
        }
        self.inventory.finish().map_err(|_| NativeError::Busy)?;
        self.inventory.0.control.write(0, &[0; super::CONTROL_BYTES]);
        self.inventory.0.control.flush(0, super::CONTROL_BYTES);
        let mut out = [dross_rt::Handle(0); 4];
        for (i, image) in self.staging.native.as_ref().unwrap().iter().enumerate() {
            out[i] = sys::dup(image.memory, rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE)?;
        }
        // The images now belong to whoever receives the handles: unmap ours without zeroing them.
        for image in self.staging.native.take().unwrap() {
            let _ = sys::vm_unmap(image.address, image.bytes as u64);
            let _ = sys::close(image.memory);
            core::mem::forget(image);
        }
        self.state = State::Stopped;
        Ok(out)
    }
    /// May stop a known metadata refusal, but never clears/retries uncertainty.
    /// No successful zero/release is reported until the actual lists are stopped.
    pub fn stop_and_zero(&mut self) -> Result<()> {
        if self.state == State::Stopped {
            return Err(Error::Poisoned);
        }
        self.inventory.finish()?;
        self.inventory
            .0
            .control
            .write(0, &[0; super::CONTROL_BYTES]);
        self.inventory.0.control.flush(0, super::CONTROL_BYTES);
        self.staging.zero();
        self.state = State::Stopped;
        Ok(())
    }
}
impl<H: Hardware, C: DmaMemory> Drop for NvSnapshot<H, C> {
    fn drop(&mut self) {
        if self.state == State::Stopped {
            unsafe {
                ManuallyDrop::drop(&mut self.staging);
                ManuallyDrop::drop(&mut self.inventory);
            }
        }
        // Otherwise retain every owner; native caller waits for independent reset.
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fake::{self, Bus, Event, Fault, Match, Rig},
        gpt,
        hci::reg,
        scsi,
    };
    // A reproducible SYNTHETIC table. Unknown real unused bytes are not inferred.
    // Patch four bytes in an unused entry solely to match captured CRC32 and
    // exercise the real strict parser+policy without any production bypass.
    fn patch_crc(table: &mut [u8], target: u32) {
        let at = table.len() - 4;
        table[at..].fill(0);
        let base = gpt::crc32(table);
        let mut basis = [(0u32, 0u32); 32];
        for bit in 0..32 {
            table[at + bit / 8] ^= 1 << (bit % 8);
            let mut v = gpt::crc32(table) ^ base;
            table[at + bit / 8] ^= 1 << (bit % 8);
            let mut mask = 1u32 << bit;
            while v != 0 {
                let i = v.ilog2() as usize;
                if basis[i].0 == 0 {
                    basis[i] = (v, mask);
                    break;
                }
                v ^= basis[i].0;
                mask ^= basis[i].1;
            }
        }
        let mut delta = target ^ base;
        let mut mask = 0;
        while delta != 0 {
            let i = delta.ilog2() as usize;
            assert_ne!(basis[i].0, 0);
            delta ^= basis[i].0;
            mask ^= basis[i].1;
        }
        table[at..].copy_from_slice(&mask.to_le_bytes());
        assert_eq!(gpt::crc32(table), target);
    }
    fn rig(changed_kind: bool) -> Rig {
        let r = Rig::phone();
        r.bring_up().unwrap().into_parts();
        let mut h = r.hci();
        h.write(reg::UTRLRSR, 0);
        h.write(reg::UTMRLRSR, 0);
        let mut unit = fake::Lu::new(4096, 8192);
        for lba in 32..1600 {
            unit.data[lba * 4096..(lba + 1) * 4096].fill((lba % 251 + 1) as u8);
        }
        let mut table = alloc::vec![0;4096];
        for (i, p) in metadata::PARTITIONS.iter().enumerate() {
            let e = &mut table[i * 128..(i + 1) * 128];
            e[..16].copy_from_slice(&p.kind);
            e[16..32].copy_from_slice(&p.unique);
            e[32..40].copy_from_slice(&p.first.to_le_bytes());
            e[40..48].copy_from_slice(&p.last.to_le_bytes());
            e[48..56].copy_from_slice(&p.attributes.to_le_bytes());
            for (j, c) in p.name.encode_utf16().enumerate() {
                e[56 + j * 2..58 + j * 2].copy_from_slice(&c.to_le_bytes());
            }
        }
        if changed_kind {
            table[128] ^= 1
        }
        patch_crc(&mut table, metadata::CAPTURED.entry_array_crc32);
        for (at, alternate, entries_at) in [(1, 8191, 2), (8191, 1, 8190)] {
            let mut h = gpt::image::header(at, alternate, entries_at, 8186, &table);
            h[56..72].copy_from_slice(&metadata::CAPTURED.disk);
            h[80..84].copy_from_slice(&32u32.to_le_bytes());
            gpt::image::reseal(&mut h);
            unit.data[at as usize * 4096..][..92].copy_from_slice(&h);
            unit.data[entries_at as usize * 4096..][..4096].copy_from_slice(&table);
        }
        unit.stable = unit.data.clone();
        {
            let mut f = r.fake.borrow_mut();
            f.luns.insert(5, unit);
            f.capabilities = 0x1587031f;
            f.hcs = 0x10f;
            f.is = 0x400;
            f.vendor.insert(reg::VERSION, 0x210);
            f.log.clear();
            f.trace.borrow_mut().clear();
        }
        r
    }
    fn snapshot(r: &Rig) -> NvSnapshot<Bus, fake::Shared> {
        NvSnapshot::new(
            NvInventory::attach(r.hci(), r.control.clone()).unwrap(),
            NvStaging::allocate().unwrap(),
        )
    }
    fn reads(r: &Rig) -> Vec<(u8, u64, u32)> {
        r.fake
            .borrow()
            .log
            .iter()
            .filter_map(|e| match e {
                Event::Scsi {
                    lun,
                    opcode: scsi::READ_10,
                    lba,
                    count,
                } => Some((*lun, *lba, *count)),
                _ => None,
            })
            .collect()
    }
    fn no_media_writes(r: &Rig) {
        for e in &r.fake.borrow().log {
            if let Event::Scsi { lun, opcode, .. } = e {
                assert_eq!(*lun, 5);
                assert!(
                    [
                        scsi::TEST_UNIT_READY,
                        scsi::REQUEST_SENSE,
                        scsi::INQUIRY,
                        scsi::READ_CAPACITY_10,
                        scsi::READ_10
                    ]
                    .contains(opcode)
                );
            }
        }
    }
    #[test]
    fn actual_parser_policy_full1568_block_fence_and_zero_only_after_stop() {
        let r = rig(false);
        let before = r.fake.borrow().luns[&5].data.clone();
        let mut s = snapshot(&r);
        s.capture().unwrap();
        assert_eq!(s.blocks(), 1568);
        assert_eq!(
            reads(&r),
            [1, 8191, 2, 8190]
                .into_iter()
                .chain(32..1600)
                .map(|l| (5, l, 1))
                .collect::<Vec<_>>()
        );
        for (path, first, last) in [
            (Path::Fs1, 32, 543),
            (Path::Fs2, 544, 1055),
            (Path::Fsg, 1056, 1567),
            (Path::Fsc, 1568, 1599),
        ] {
            let image = &s.staging.images[path.index()];
            assert_eq!(image[0], (first % 251 + 1) as u8);
            assert_eq!(*image.last().unwrap(), (last % 251 + 1) as u8);
        }
        let doors = r.fake.borrow().doorbells;
        for l in [0, 1, 2, 6, 31, 32, 543, 1599, 1600, 8191] {
            assert_eq!(
                s.inventory.0.read_one(l),
                Err(Error::Refused(Refusal::Gate))
            );
        }
        assert_eq!(
            s.inventory
                .0
                .scsi_raw(&scsi::read_write_10(scsi::WRITE_10, 32, 1).unwrap(), 4096),
            Err(Error::Refused(Refusal::Gate))
        );
        assert_eq!(s.capture(), Err(Error::Poisoned));
        assert_eq!(r.fake.borrow().doorbells, doors);
        no_media_writes(&r);
        s.stop_and_zero().unwrap();
        assert!(s.staging.images.iter().all(|i| i.iter().all(|b| *b == 0)));
        let mut control = [1; super::super::CONTROL_BYTES];
        r.control.read(0, &mut control);
        assert_eq!(control, [0; super::super::CONTROL_BYTES]);
        assert_eq!(r.fake.borrow().luns[&5].data, before);
        assert_eq!(r.hci().read(reg::UTRLRSR), 0);
        assert_eq!(s.stop_and_zero(), Err(Error::Poisoned));
        r.assert_clean();
    }
    #[test]
    fn geometry_and_header_mismatch_refuse_before_payload_or_untrusted_array_reads() {
        for kind in 0..3 {
            let r = rig(false);
            if kind == 0 {
                r.fake.borrow_mut().luns.get_mut(&5).unwrap().capacity_lie = Some(8190);
            } else {
                let mut f = r.fake.borrow_mut();
                let at = if kind == 1 { 4096 } else { 8191 * 4096 };
                f.luns.get_mut(&5).unwrap().data[at + 56] ^= 1;
                gpt::image::reseal(&mut f.luns.get_mut(&5).unwrap().data[at..at + 92]);
            }
            let mut s = snapshot(&r);
            assert!(s.capture().is_err());
            assert_eq!(s.blocks(), 0);
            assert_eq!(
                reads(&r),
                match kind {
                    0 => alloc::vec![],
                    1 => alloc::vec![(5, 1, 1)],
                    _ => alloc::vec![(5, 1, 1), (5, 8191, 1)],
                }
            );
            s.stop_and_zero().unwrap();
            no_media_writes(&r);
            r.assert_clean();
        }
    }
    #[test]
    fn corrupted_backup_and_sound_but_wrong_partition_policy_never_read_payload() {
        for corrupt in [false, true] {
            let r = rig(!corrupt);
            if corrupt {
                r.fake.borrow_mut().luns.get_mut(&5).unwrap().data[8191 * 4096 + 16] ^= 1;
            }
            let mut s = snapshot(&r);
            assert!(s.capture().is_err());
            assert_eq!(s.blocks(), 0);
            assert_eq!(reads(&r).len(), if corrupt { 2 } else { 4 });
            assert!(
                reads(&r)
                    .iter()
                    .all(|(_, l, _)| ![32u64, 544, 1056, 1568].contains(l))
            );
            s.stop_and_zero().unwrap();
            r.assert_clean();
        }
    }
    #[test]
    fn payload_timeout_is_terminal_no_retry_no_stop_no_zero_no_media_write() {
        let r = rig(false);
        let mut s = snapshot(&r);
        {
            let mut f = r.fake.borrow_mut();
            for _ in 0..5 {
                f.inject(Match::Scsi(scsi::READ_10), Fault::Slow(0));
            }
            f.inject(Match::Scsi(scsi::READ_10), Fault::Hang);
        }
        assert_eq!(s.capture(), Err(Error::Timeout));
        assert_eq!(s.blocks(), 1);
        assert_eq!(&reads(&r)[4..], &[(5, 32, 1)]);
        let mut request = [0; 32];
        r.control.read(super::super::UCD, &mut request);
        assert_eq!((request[2], request[16]), (5, scsi::READ_10));
        assert_eq!(&request[18..22], &33u32.to_be_bytes());
        assert_eq!(s.staging.images[0][0], 33);
        let doors = r.fake.borrow().doorbells;
        assert_eq!(s.capture(), Err(Error::Poisoned));
        assert_eq!(s.stop_and_zero(), Err(Error::Poisoned));
        assert_eq!(s.staging.images[0][0], 33);
        assert_eq!(r.fake.borrow().doorbells, doors);
        assert_eq!(r.hci().read(reg::UTRLRSR), 1);
        no_media_writes(&r);
    }
    #[test]
    fn four_second_whole_deadline_is_not_renewed_per_partition_or_command() {
        let r = rig(false);
        let mut s = snapshot(&r);
        {
            let mut f = r.fake.borrow_mut();
            for _ in 0..4 {
                f.inject(Match::Scsi(scsi::READ_10), Fault::Slow(0));
            }
            for _ in 0..60 {
                f.inject(Match::Scsi(scsi::READ_10), Fault::Slow(100));
            }
        }
        let start = r.fake.borrow().time_us;
        assert_eq!(s.capture(), Err(Error::Timeout));
        assert!(s.blocks() > 0 && s.blocks() < 60);
        assert!(r.fake.borrow().time_us - start <= 4_001_000);
        assert_eq!(s.stop_and_zero(), Err(Error::Poisoned));
        no_media_writes(&r);
    }
}
