// SPDX-License-Identifier: GPL-2.0-only
//! Bounded read-only host0/2 metadata capture. No lock acquisition, mapping,
//! allocation publication, FIFO payload access or ADSP lifecycle inference.
use alloc::vec::Vec;
use core::ops::Range;
use dross_abi::Error;
use qcom_platform::cmd_db::Database;
use wcn3990::smem::Smem;
#[path = "../../../../../driver/qcom-audio/src/inventory.rs"]
pub(super) mod wire;
#[derive(Clone, Copy, Debug)]
pub(super) struct ReadScope { start: usize, end: usize }
impl ReadScope {
    pub(super) fn permits(self, offset: usize) -> bool {
        offset & 3 == 0 && offset >= self.start && offset.checked_add(4).is_some_and(|end| end <= self.end)
    }
}
pub(super) trait ReadOnly {
    /// Actual backend retains the accepted guard and shared hardware lock.
    fn verify(&self) -> Result<(), Error>;
    fn read32(&mut self, scope: ReadScope, offset: usize) -> Result<u32, Error>;
}
pub(super) fn commands(bytes: &[u8]) -> Result<[wire::Command; 8], Error> {
    let db = Database::parse(bytes).map_err(|_| Error::InvalidArgs)?;
    let mut result = [wire::Command::default(); 8];
    for (index, name) in wire::COMMAND_NAMES.iter().enumerate() {
        let name = core::str::from_utf8(name).map_err(|_| Error::InvalidArgs)?;
        let r = db.find(name).map_err(|_| Error::NotSupported)?;
        if r.kind != if index < 2 { 3 } else { 5 } || r.auxiliary.len() > 32
            || r.address & 3 != 0 || result[..index].iter().any(|old| old.address == r.address) {
            return Err(Error::NotSupported);
        }
        let c = &mut result[index]; c.address = r.address; c.kind = r.kind; c.auxiliary_len = r.auxiliary.len() as u16;
        c.auxiliary[..r.auxiliary.len()].copy_from_slice(r.auxiliary);
    }
    Ok(result)
}
/// Cached diagnostics only. Recording never reads target memory; the caller
/// prints it only after the existing shared lock has been dropped.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Phase {
    #[default] Admission, Lock, Allocation, Global, Footer, Geometry, Isolation,
    PartitionHeader, PartitionValidation, UncachedHeader, CachedHeader,
    ItemLookup, Recheck, AfterRelease, LockRelease, Complete,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Diagnostic {
    pub phase: Phase,
    pub offset: usize, pub length: usize, pub words: u32,
    pub headers: u32, pub captured: u32,
    pub partition: usize, pub size: usize, pub cacheline: usize,
    pub low: usize, pub high: usize,
    pub toc_count: usize, pub toc_index: usize,
    pub entry_offset: usize, pub entry_size: usize,
    pub entry_hosts: (u16, u16), pub entry_flags: u32,
    pub header: [u32; 4], pub released: bool,
}
struct Capture {
    data: Vec<u8>,
    valid: Vec<Range<usize>>,
    bytes: u32,
    headers: u32,
    diagnostic: Diagnostic,
}
impl Capture {
    fn new() -> Result<Self, Error> {
        let mut data = Vec::new(); data.try_reserve_exact(wire::SMEM_BYTES).map_err(|_| Error::NoMemory)?;
        data.resize(wire::SMEM_BYTES, 0);
        let mut valid = Vec::new(); valid.try_reserve_exact(wire::MAX_HEADERS as usize + 4).map_err(|_| Error::NoMemory)?;
        Ok(Self { data, valid, bytes: 0, headers: 0, diagnostic: Diagnostic { phase: Phase::Allocation, ..Diagnostic::default() } })
    }
    fn read(&mut self, io: &mut impl ReadOnly, at: usize, n: usize) -> Result<(), Error> {
        self.diagnostic.offset = at; self.diagnostic.length = n;
        let end = at.checked_add(n).ok_or(Error::OutOfRange)?;
        if at & 3 != 0 || n & 3 != 0 || end > wire::SMEM_BYTES
            || self.bytes.checked_add(n as u32).is_none_or(|v| v > wire::MAX_CAPTURED_BYTES) {
            return Err(Error::OutOfRange);
        }
        let scope = ReadScope { start: at, end };
        for offset in (at..end).step_by(4) {
            self.diagnostic.offset = offset;
            io.verify()?;
            self.data[offset..offset + 4].copy_from_slice(&io.read32(scope, offset)?.to_le_bytes());
            self.diagnostic.words += 1;
        }
        self.bytes += n as u32; self.diagnostic.captured = self.bytes;
        self.valid.push(at..end);
        Ok(())
    }
    fn header(&mut self, io: &mut impl ReadOnly, at: usize) -> Result<(), Error> {
        self.diagnostic.offset = at; self.diagnostic.length = 16;
        if self.headers >= wire::MAX_HEADERS { return Err(Error::OutOfRange); }
        self.read(io, at, 16)?; self.headers += 1; self.diagnostic.headers = self.headers;
        self.diagnostic.header = core::array::from_fn(|n| word(&self.data, at + n * 4));
        if half(&self.data, at) != 0xa5a5 { return Err(Error::InvalidArgs); }
        Ok(())
    }
    fn view(&self) -> Result<Smem<'_>, Error> {
        Smem::parse_sparse(&self.data, &self.valid).map_err(|_| Error::InvalidArgs)
    }
}
fn word(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }
fn half(b: &[u8], at: usize) -> u16 { u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) }
// Geometry is copied already: prove the selected host pair cannot alias any
// other declared partition before reading its first header. The generic sparse
// parser selects a pair but deliberately does not establish this isolation.
fn isolated_partition(data: &[u8], selected: wcn3990::smem::Partition, diagnostic: &mut Diagnostic) -> Result<(), Error> {
    let footer = wire::SMEM_BYTES - 4096;
    let end = selected.offset.checked_add(selected.size).ok_or(Error::OutOfRange)?;
    if selected.offset < 208 || end > footer { return Err(Error::OutOfRange); }
    let count = word(data, footer + 8) as usize; diagnostic.toc_count = count;
    if count > (4096 - 32) / 48 { return Err(Error::OutOfRange); }
    let mut matching = 0;
    for index in 0..count {
        let at = footer + 32 + index * 48;
        let start = word(data, at) as usize;
        let bytes = word(data, at + 4) as usize;
        diagnostic.toc_index = index; diagnostic.offset = at; diagnostic.length = 48;
        diagnostic.entry_offset = start; diagnostic.entry_size = bytes;
        diagnostic.entry_hosts = (half(data, at + 12), half(data, at + 14));
        diagnostic.entry_flags = word(data, at + 8);
        if start == 0 || bytes == 0 { continue; }
        // Other declarations may describe the TOC footer itself. Bound them
        // by the complete SMEM reservation, while the selected readable host
        // partition above must still end before the footer. No host exception.
        let limit = start.checked_add(bytes).filter(|&n| n <= wire::SMEM_BYTES).ok_or(Error::OutOfRange)?;
        let hosts = (half(data, at + 12), half(data, at + 14));
        if start == selected.offset && bytes == selected.size && hosts == (selected.host0, selected.host1) {
            matching += 1;
        } else if start < end && limit > selected.offset { return Err(Error::AccessDenied); }
    }
    if matching != 1 { return Err(Error::AccessDenied); }
    Ok(())
}
pub(super) fn capture(io: &mut impl ReadOnly, diagnostic: &mut Diagnostic) -> Result<wire::Snapshot, Error> {
    io.verify()?;
    diagnostic.phase = Phase::Allocation;
    let mut c = Capture::new()?;
    let result = capture_inner(io, &mut c);
    *diagnostic = c.diagnostic;
    result
}
fn capture_inner(io: &mut impl ReadOnly, c: &mut Capture) -> Result<wire::Snapshot, Error> {
    c.diagnostic.phase = Phase::Global;
    c.read(io, 0, 208)?;
    c.diagnostic.phase = Phase::Footer;
    c.read(io, wire::SMEM_BYTES - 4096, 4096)?;
    c.diagnostic.toc_count = word(&c.data, wire::SMEM_BYTES - 4096 + 8) as usize;
    c.diagnostic.phase = Phase::Geometry;
    let part = c.view()?.partition_geometry(2).map_err(|_| Error::InvalidArgs)?.ok_or(Error::NotSupported)?;
    if !matches!((part.host0, part.host1), (0, 2) | (2, 0)) { return Err(Error::NotSupported); }
    c.diagnostic.partition = part.offset; c.diagnostic.size = part.size; c.diagnostic.cacheline = part.cacheline;
    c.diagnostic.phase = Phase::Isolation;
    isolated_partition(&c.data, part, &mut c.diagnostic)?;
    c.diagnostic.phase = Phase::PartitionHeader;
    c.read(io, part.offset, 32)?;
    c.diagnostic.low = word(&c.data, part.offset + 12) as usize;
    c.diagnostic.high = word(&c.data, part.offset + 16) as usize;
    c.diagnostic.phase = Phase::PartitionValidation;
    c.view()?.partition(2).map_err(|_| Error::InvalidArgs)?.ok_or(Error::NotSupported)?;
    let low = word(&c.data, part.offset + 12) as usize;
    let high = word(&c.data, part.offset + 16) as usize;
    c.diagnostic.low = low; c.diagnostic.high = high;
    let low_end = part.offset.checked_add(low).ok_or(Error::OutOfRange)?;
    let high_start = part.offset.checked_add(high).ok_or(Error::OutOfRange)?;
    let end = part.offset.checked_add(part.size).ok_or(Error::OutOfRange)?;
    let mut at = part.offset + 32;
    c.diagnostic.phase = Phase::UncachedHeader;
    while at < low_end {
        if low_end - at < 16 { return Err(Error::InvalidArgs); }
        c.header(io, at)?;
        let size = word(&c.data, at + 4) as usize;
        let pad = half(&c.data, at + 8) as usize;
        let hpad = half(&c.data, at + 10) as usize;
        let next = at.checked_add(16).and_then(|n| n.checked_add(hpad)).and_then(|n| n.checked_add(size)).ok_or(Error::OutOfRange)?;
        if pad > size || next <= at || next > low_end || next & 7 != 0 { return Err(Error::InvalidArgs); }
        at = next;
    }
    let hsize = (16usize + part.cacheline - 1) & !(part.cacheline - 1);
    let mut at = end.checked_sub(hsize).ok_or(Error::OutOfRange)?;
    c.diagnostic.phase = Phase::CachedHeader;
    while at > high_start {
        if at < part.offset || at.checked_add(16).is_none_or(|n| n > end) { return Err(Error::OutOfRange); }
        c.header(io, at)?;
        let size = word(&c.data, at + 4) as usize;
        let pad = half(&c.data, at + 8) as usize;
        let start = at.checked_sub(size).ok_or(Error::OutOfRange)?;
        if pad > size || start < high_start { return Err(Error::InvalidArgs); }
        let next = start.checked_sub(hsize).ok_or(Error::OutOfRange)?;
        if next >= at { return Err(Error::InvalidArgs); }
        at = next;
    }
    let mut result = wire::Snapshot { partition_offset: part.offset as u32, partition_bytes: part.size as u32,
        cacheline: part.cacheline as u32, host0: part.host0, host1: part.host1, low: low as u32, high: high as u32,
        ..wire::Snapshot::default() };
    c.diagnostic.phase = Phase::ItemLookup;
    for (index, id) in wire::ITEM_IDS.into_iter().enumerate() {
        if let Some(item) = part.item_sparse(&c.data, &c.valid, id).map_err(|_| Error::InvalidArgs)? {
            result.items[index] = wire::Item { present: true, cached: item.cached, offset: item.offset as u32, bytes: item.size as u32 };
        }
    }
    c.diagnostic.phase = Phase::Recheck;
    // Do not overwrite the original captured frontier before comparing it.
    if c.bytes.checked_add(32).is_none_or(|n| n > wire::MAX_CAPTURED_BYTES) { return Err(Error::OutOfRange); }
    let scope = ReadScope { start: part.offset, end: part.offset + 32 };
    for offset in (part.offset..part.offset + 32).step_by(4) {
        c.diagnostic.offset = offset; c.diagnostic.length = 4;
        io.verify()?;
        let value = io.read32(scope, offset)?; c.diagnostic.words += 1;
        if value != word(&c.data, offset) { return Err(Error::Busy); }
    }
    io.verify()?;
    result.captured_bytes = c.bytes + 32; result.headers = c.headers;
    c.diagnostic.captured = result.captured_bytes; c.diagnostic.phase = Phase::Complete;
    Ok(result)
}

/// Same bounded sparse metadata parser/read set as readonly inventory. Returned
/// bytes remain kernel-private and carry no payload/lock/allocation authority.
pub(super) fn partition_snapshot(io:&mut impl ReadOnly)->Result<(Vec<u8>,Vec<Range<usize>>,wcn3990::smem::Partition),Error>{
    let mut capture=Capture::new()?;
    capture_inner(io,&mut capture)?;
    let part=capture.view()?.partition(2).map_err(|_|Error::InvalidArgs)?.ok_or(Error::NotSupported)?;
    Ok((capture.data,capture.valid,part))
}
