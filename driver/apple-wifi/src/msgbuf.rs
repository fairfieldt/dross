//! Bounded host-only interpretation of pinned PCIe shared-ring metadata.
//!
//! Source: Aurora fc0a0695 pcie.c, msgbuf.c/h and commonring.c/h (UPSTREAM.json).
//! These types neither choose DMA addresses nor prove a live firmware ABI,
//! ownership, cache visibility, publication ordering, or device quiescence.
use crate::{Error, Result, le16, le32};
use core::ops::Range;

pub mod framing;
#[cfg(test)]
mod tests;

/// A source-supported advertised version, never a guessed board property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version(u8);
impl Version {
    pub fn from_advertised(value: u8) -> Result<Self> {
        match value {
            5..=7 => Ok(Self(value)),
            _ => Err(Error::Unsupported),
        }
    }
    pub const fn number(self) -> u8 {
        self.0
    }
}

/// Firmware TCM address space only; this is not a host mapping or DMA address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcmRegion {
    base: u32,
    size: u32,
}
impl TcmRegion {
    pub fn new(base: u32, size: u32) -> Result<Self> {
        if size == 0 || base.checked_add(size).is_none() {
            return Err(Error::Malformed);
        }
        Ok(Self { base, size })
    }
    /// Return a checked offset range for a copied TCM object. Null, unaligned,
    /// wrapping and partially out-of-RAM objects are refused before a read.
    pub fn object(self, address: u32, bytes: u32, alignment: u32) -> Result<Range<u32>> {
        if address == 0 || bytes == 0 || !alignment.is_power_of_two() || address % alignment != 0 {
            return Err(Error::Malformed);
        }
        let start = address.checked_sub(self.base).ok_or(Error::Malformed)?;
        let end = start.checked_add(bytes).ok_or(Error::Malformed)?;
        if end > self.size {
            return Err(Error::Malformed);
        }
        Ok(start..end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexLayout {
    Tcm,
    Dma16,
    Dma32,
}
impl IndexLayout {
    pub const fn stride(self) -> u32 {
        if matches!(self, Self::Dma16) { 2 } else { 4 }
    }
    /// pcie.c read_idx/read_tcm16 use the low 16 bits even with 4-byte spacing.
    pub fn decode(self, slot: &[u8], geometry: Geometry) -> Result<u16> {
        if slot.len() != self.stride() as usize {
            return Err(Error::Truncated);
        }
        let index = le16(slot, 0);
        if index >= geometry.depth {
            return Err(Error::Malformed);
        }
        Ok(index)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedInfo {
    pub version: Version,
    /// Raw capabilities are observations, not host acknowledgments.
    pub flags: u32,
    pub flags2: u32,
    pub flags3: u32,
    pub indices: IndexLayout,
    pub max_rxbufpost: u16,
    pub rx_dataoffset: u32,
    pub ring_info: Range<u32>,
    pub mailbox: Option<[Range<u32>; 2]>,
    span: Range<u32>,
}
impl SharedInfo {
    /// Decode a copied shared-info prefix from `address`. Require the complete
    /// source-read prefix (52 bytes for v5, 112 for v6/7), not host-written tails.
    pub fn decode(bytes: &[u8], address: u32, tcm: TcmRegion) -> Result<Self> {
        if bytes.len() < 4 {
            return Err(Error::Truncated);
        }
        let flags = le32(bytes, 0);
        let version = Version::from_advertised((flags & 0xff) as u8)?;
        let prefix = if version.0 == 5 { 52 } else { 112 };
        if bytes.len() < prefix {
            return Err(Error::Truncated);
        }
        let span = tcm.object(address, prefix as u32, 4)?;
        let indices = if flags & 0x10000 == 0 {
            // A width flag without DMA indices has no supported interpretation.
            if flags & 0x100000 != 0 {
                return Err(Error::Unsupported);
            }
            IndexLayout::Tcm
        } else if flags & 0x100000 != 0 {
            IndexLayout::Dma16
        } else {
            IndexLayout::Dma32
        };
        let advertised = le16(bytes, 34);
        let max_rxbufpost = if advertised == 0 { 255 } else { advertised };
        let rx_dataoffset = le32(bytes, 36);
        // Initial cohort uses the source's 2048-byte RX buffers/IDs. Refuse a
        // larger advertised requirement rather than truncate or overcommit it.
        if max_rxbufpost > 2048 || rx_dataoffset >= 2048 {
            return Err(Error::Limit);
        }
        let mailbox = if version.0 == 5 || flags & 0x2000000 != 0 {
            Some([tcm.object(le32(bytes, 40), 4, 4)?, tcm.object(le32(bytes, 44), 4, 4)?])
        } else {
            None
        };
        let ring_info = tcm.object(le32(bytes, 48), RingInfo::BYTES as u32, 4)?;
        let mut objects = [Some(span.clone()), Some(ring_info.clone()), None, None];
        if let Some(m) = &mailbox {
            objects[2] = Some(m[0].clone());
            objects[3] = Some(m[1].clone());
        }
        disjoint(&objects)?;
        Ok(Self {
            version,
            flags,
            indices,
            max_rxbufpost,
            rx_dataoffset,
            span,
            flags2: if version.0 >= 6 { le32(bytes, 80) } else { 0 },
            flags3: if version.0 >= 6 { le32(bytes, 108) } else { 0 },
            ring_info,
            mailbox,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RingInfo {
    pub flow_rings: u16,
    pub submission_rings: u16,
    pub completion_rings: u16,
    pub descriptors: Range<u32>,
    /// Only present for advertised TCM indices. DMA host address fields in the
    /// wire record are never imported as owned or usable addresses.
    pub tcm_indices: Option<[Range<u32>; 4]>,
    pub index_buffer_bytes: u32,
}
impl RingInfo {
    pub const BYTES: usize = 60; // sizeof(brcmf_pcie_dhi_ringinfo), including tail padding
    pub fn decode(bytes: &[u8], shared: &SharedInfo, tcm: TcmRegion) -> Result<Self> {
        if bytes.len() != Self::BYTES {
            return Err(Error::Truncated);
        }
        let raw_flow = le16(bytes, 52);
        let (flow_rings, submission_rings, completion_rings) = if shared.version.0 == 5 {
            (raw_flow.checked_sub(2).ok_or(Error::Malformed)?, raw_flow, 3)
        } else {
            (raw_flow, le16(bytes, 54), le16(bytes, 56))
        };
        if flow_rings > 512 {
            return Err(Error::Limit);
        }
        // This cohort only implements the five common rings. Extra advertised
        // ring classes need a source-qualified implementation before admission.
        if submission_rings != flow_rings + 2 || completion_rings != 3 {
            return Err(Error::Unsupported);
        }
        let descriptors = tcm.object(le32(bytes, 0), 5 * 16, 4)?;
        let tcm_indices = if shared.indices == IndexLayout::Tcm {
            Some([
                tcm.object(le32(bytes, 4), u32::from(submission_rings) * 4, 4)?,
                tcm.object(le32(bytes, 8), u32::from(submission_rings) * 4, 4)?,
                tcm.object(le32(bytes, 12), u32::from(completion_rings) * 4, 4)?,
                tcm.object(le32(bytes, 16), u32::from(completion_rings) * 4, 4)?,
            ])
        } else {
            None
        };
        let mut objects = [
            Some(shared.span.clone()),
            Some(shared.ring_info.clone()),
            Some(descriptors.clone()),
            None,
            None,
            None,
            None,
            None,
            None,
        ];
        if let Some(m) = &shared.mailbox {
            objects[3] = Some(m[0].clone());
            objects[4] = Some(m[1].clone());
        }
        if let Some(indices) = &tcm_indices {
            for (i, span) in indices.iter().enumerate() {
                objects[5 + i] = Some(span.clone());
            }
        }
        disjoint(&objects)?;
        let index_buffer_bytes = if shared.indices == IndexLayout::Tcm {
            0
        } else {
            (u32::from(submission_rings) + u32::from(completion_rings)) * shared.indices.stride() * 2
        };
        Ok(Self { flow_rings, submission_rings, completion_rings, descriptors, tcm_indices, index_buffer_bytes })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CommonRing {
    ControlSubmit,
    RxPost,
    ControlComplete,
    TxComplete,
    RxComplete,
}
impl CommonRing {
    pub fn from_id(id: u16) -> Result<Self> {
        match id {
            0 => Ok(Self::ControlSubmit),
            1 => Ok(Self::RxPost),
            2 => Ok(Self::ControlComplete),
            3 => Ok(Self::TxComplete),
            4 => Ok(Self::RxComplete),
            _ => Err(Error::Unsupported),
        }
    }
    pub const fn geometry(self, version: Version) -> Geometry {
        let (depth, item_bytes) = match self {
            Self::ControlSubmit => (64, 40),
            Self::RxPost => (2048, 32),
            Self::ControlComplete => (64, 24),
            Self::TxComplete => (1024, if version.0 < 7 { 16 } else { 24 }),
            Self::RxComplete => (2048, if version.0 < 7 { 32 } else { 40 }),
        };
        Geometry { depth, item_bytes }
    }
}

/// Only pinned common-ring geometry can be constructed. The firmware publishes
/// the descriptor location; the host supplies this geometry, not vice versa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    depth: u16,
    item_bytes: u16,
}
impl Geometry {
    pub const fn depth(self) -> u16 {
        self.depth
    }
    pub const fn item_bytes(self) -> u16 {
        self.item_bytes
    }
    pub const fn buffer_bytes(self) -> u32 {
        self.depth as u32 * self.item_bytes as u32
    }
    /// Only bytes 4..8 of the 16-byte descriptor. This deliberately excludes
    /// opaque bytes 0..4 and the transport-owned DMA address at bytes 8..16.
    pub fn descriptor_fields(self) -> [u8; 4] {
        let mut bytes = [0; 4];
        bytes[..2].copy_from_slice(&self.depth.to_le_bytes());
        bytes[2..].copy_from_slice(&self.item_bytes.to_le_bytes());
        bytes
    }
    pub fn check_descriptor(self, bytes: &[u8]) -> Result<()> {
        if bytes.len() != 16 {
            return Err(Error::Truncated);
        }
        if bytes[4..8] != self.descriptor_fields() {
            return Err(Error::Unsupported);
        }
        Ok(())
    }
}

/// Arithmetic on one validated index snapshot, with one empty slot as in
/// commonring.c. Advancing these host-only values does not publish or consume
/// hardware work. A transport must independently retain custody and order IO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indices {
    geometry: Geometry,
    read: u16,
    write: u16,
}
impl Indices {
    pub fn new(geometry: Geometry, read: u16, write: u16) -> Result<Self> {
        if read >= geometry.depth || write >= geometry.depth {
            return Err(Error::Malformed);
        }
        Ok(Self { geometry, read, write })
    }
    pub const fn read(self) -> u16 {
        self.read
    }
    pub const fn write(self) -> u16 {
        self.write
    }
    pub fn readable(self) -> u16 {
        if self.write >= self.read { self.write - self.read } else { self.geometry.depth - self.read + self.write }
    }
    pub fn writable(self) -> u16 {
        self.geometry.depth - 1 - self.readable()
    }
    pub fn read_span(self, max_items: u16) -> Range<u32> {
        self.span(self.read, max_items.min(self.readable()).min(self.geometry.depth - self.read))
    }
    pub fn write_span(self, max_items: u16) -> Range<u32> {
        self.span(self.write, max_items.min(self.writable()).min(self.geometry.depth - self.write))
    }
    fn span(self, start: u16, count: u16) -> Range<u32> {
        let begin = u32::from(start) * u32::from(self.geometry.item_bytes);
        begin..begin + u32::from(count) * u32::from(self.geometry.item_bytes)
    }
    pub fn advance_read(self, count: u16) -> Result<Self> {
        if count > self.readable().min(self.geometry.depth - self.read) {
            return Err(Error::Malformed);
        }
        Ok(Self { read: (self.read + count) % self.geometry.depth, ..self })
    }
    pub fn advance_write(self, count: u16) -> Result<Self> {
        if count > self.writable().min(self.geometry.depth - self.write) {
            return Err(Error::Malformed);
        }
        Ok(Self { write: (self.write + count) % self.geometry.depth, ..self })
    }
}

fn disjoint(objects: &[Option<Range<u32>>]) -> Result<()> {
    for (i, a) in objects.iter().enumerate() {
        if let Some(a) = a {
            for b in objects[i + 1..].iter().flatten() {
                if a.start < b.end && b.start < a.end {
                    return Err(Error::Malformed);
                }
            }
        }
    }
    Ok(())
}
