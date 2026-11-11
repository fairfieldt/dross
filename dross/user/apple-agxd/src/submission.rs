// SPDX-License-Identifier: GPL-2.0-or-later
//! Immutable, host-only Mesa26.1.6 typed submission plan. No DMA/UAT allocation,
//! publication, hardware execution or completion is performed here.
//!
//! Input mappings must be this queue's authoritative VM snapshot, frozen by a
//! lifetime Job before the backend prepares this plan. Address coverage proves
//! only currently mapped direct spans/initial pointers. Dynamic stream/shader
//! references are ultimately confined by the real UAT; this is not a shader or
//! complete indirect-access verifier. Helper data/cfg are opaque sidebands.
use alloc::vec::Vec;
use apple_agx::{compute, render, uat::HALF_SIZE};
use apple_agx_service::{
    lifetime::{Id, Mapping},
    wire,
};

const READ: u32 = 2;
const WRITE: u32 = 4;
const SINGLE_PAGE: u32 = 8;
const MAX_STAGE_ATTACHMENTS: usize = compute::MAX_ATTACHMENTS;
/// Qualified cmdbuf.xml Sampler size8; hk_device.c creates its heap table with
/// AGX_SAMPLER_LENGTH, and Gallium agx_sampler_heap_add uses that same stride.
const SAMPLER_BYTES: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Wire(wire::Error),
    Compute(compute::ParameterError),
    Render(render::RenderError),
    Mapping,
    Address,
    Permission,
    Extent,
    NoMemory,
}
impl Error {
    pub fn errno(self) -> i32 {
        if self == Self::NoMemory { -12 } else { -22 }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attachment {
    address: u64,
    bytes: u64,
}
impl Attachment {
    pub fn address(self) -> u64 {
        self.address
    }
    pub fn bytes(self) -> u64 {
        self.bytes
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attachments {
    entries: [Attachment; MAX_STAGE_ATTACHMENTS],
    len: u8,
}
impl Attachments {
    const EMPTY: Self = Self {
        entries: [Attachment {
            address: 0,
            bytes: 0,
        }; MAX_STAGE_ATTACHMENTS],
        len: 0,
    };
    pub fn as_slice(&self) -> &[Attachment] {
        &self.entries[..self.len as usize]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timestamp {
    /// None means the qualified handle0 disable value. Offset is preserved
    /// even when disabled; nonzero IDs require Resources::timestamp later.
    pub object: Option<Id>,
    pub offset: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timestamps {
    pub start: Timestamp,
    pub end: Timestamp,
}
impl From<render::TimestampBindings> for Timestamps {
    fn from(value: render::TimestampBindings) -> Self {
        let one = |binding: render::TimestampBinding| Timestamp {
            object: (binding.handle != 0).then(|| Id::from_raw(binding.handle)),
            offset: binding.offset,
        };
        Self {
            start: one(value.start),
            end: one(value.end),
        }
    }
}
/// Original UAPI values: FFFF means none,0 waits on this subqueue's prior
/// submissions, N waits on its Nth preceding hardware command in this submit.
/// The real serializer must honor these after actual predecessor completion;
/// conservatively serializing commands does not erase the prior-submit case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Barriers {
    pub render: u16,
    pub compute: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Compute {
        parameters: compute::Parameters,
        attachments: Attachments,
        timestamps: Timestamps,
    },
    Render {
        parameters: render::Parameters,
        vertex: Attachments,
        fragment: Attachments,
        timestamps: [Timestamps; 2],
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Command {
    /// Zero-based source record, including synthetic attachment updates.
    record: u32,
    /// One-based hardware command ordinal across both subqueues.
    index: u16,
    /// One-based ordinal in this command's own render or compute subqueue.
    stage_index: u16,
    barriers: Barriers,
    operation: Operation,
}
impl Command {
    pub fn record(&self) -> u32 {
        self.record
    }
    pub fn index(&self) -> u16 {
        self.index
    }
    pub fn stage_index(&self) -> u16 {
        self.stage_index
    }
    pub fn barriers(&self) -> Barriers {
        self.barriers
    }
    pub fn operation(&self) -> &Operation {
        &self.operation
    }
}
pub(crate) struct Plan {
    usc_base: u64,
    commands: Vec<Command>,
}
impl Plan {
    pub fn usc_base(&self) -> u64 {
        self.usc_base
    }
    pub fn commands(&self) -> &[Command] {
        &self.commands
    }
    /// Exact first cohort: hardware64B compute/240B render, <=64 hardware
    /// commands and <=16 attachments per stage list. Unlike Linux's extensible
    /// reader, shorter/longer hardware records are explicitly refused.
    pub fn prepare(bytes: &[u8], mappings: &[Mapping], usc_base: u64) -> Result<Self, Error> {
        let counts = wire::inspect_commands(bytes).map_err(Error::Wire)?;
        if usc_base == 0
            || usc_base % wire::GRANULE != 0
            || usc_base
                .checked_add(1 << 32)
                .is_none_or(|end| end > HALF_SIZE)
        {
            return Err(Error::Address);
        }
        let vm = Vm::new(mappings)?;
        let mut commands = Vec::new();
        commands
            .try_reserve_exact(counts.render + counts.compute)
            .map_err(|_| Error::NoMemory)?;
        let mut vertex = Attachments::EMPTY;
        let mut fragment = Attachments::EMPTY;
        let mut compute = Attachments::EMPTY;
        let (mut at, mut record, mut render_index, mut compute_index) = (0, 0, 0, 0);
        while at < bytes.len() {
            // inspect_commands checked every header/extent/MBZ and backward
            // barrier before this pass; no source byte is accessed unchecked.
            let kind = u16at(bytes, at);
            let size = u16at(bytes, at + 2) as usize;
            let barriers = Barriers {
                render: u16at(bytes, at + 4),
                compute: u16at(bytes, at + 6),
            };
            at += 8;
            let body = &bytes[at..at + size];
            let operation = match kind {
                0 => {
                    let p =
                        render::Parameters::decode_qualified_mesa(body).map_err(Error::Render)?;
                    vm.render(&p, usc_base)?;
                    render_index += 1;
                    Some((
                        render_index,
                        Operation::Render {
                            parameters: p,
                            vertex,
                            fragment,
                            timestamps: [p.ts_vtx.into(), p.ts_frag.into()],
                        },
                    ))
                }
                1 => {
                    let p =
                        compute::Parameters::decode_qualified_mesa(body).map_err(Error::Compute)?;
                    vm.compute(&p, usc_base)?;
                    compute_index += 1;
                    Some((
                        compute_index,
                        Operation::Compute {
                            parameters: p,
                            attachments: compute,
                            timestamps: p.timestamps.into(),
                        },
                    ))
                }
                2..=4 => {
                    let list = vm.attachments(body)?;
                    match kind {
                        2 => vertex = list,
                        3 => fragment = list,
                        4 => compute = list,
                        _ => unreachable!(),
                    }
                    None
                }
                _ => unreachable!(),
            };
            if let Some((stage_index, operation)) = operation {
                commands.push(Command {
                    record,
                    index: commands.len() as u16 + 1,
                    stage_index,
                    barriers,
                    operation,
                });
            }
            at += size;
            record += 1;
        }
        Ok(Self { usc_base, commands })
    }
}

/// Temporary sorted read view, accepting the lifetime core's unsorted batches.
/// No client-selected global address lookup, PA query or linear BO assumption.
struct Vm<'a> {
    mappings: Vec<&'a Mapping>,
}
impl<'a> Vm<'a> {
    fn new(source: &'a [Mapping]) -> Result<Self, Error> {
        if source.len() > wire::MAX_ARRAY {
            return Err(Error::Mapping);
        }
        let mut mappings = Vec::new();
        mappings
            .try_reserve_exact(source.len())
            .map_err(|_| Error::NoMemory)?;
        for map in source {
            if map.bo.raw() == 0
                || map.bytes == 0
                || (map.address | map.bytes | map.offset) % wire::GRANULE != 0
                || map.flags & !(READ | WRITE | SINGLE_PAGE) != 0
                || map.flags & (READ | WRITE) == 0
                || map
                    .address
                    .checked_add(map.bytes)
                    .is_none_or(|end| end > HALF_SIZE)
                || map
                    .offset
                    .checked_add(if map.flags & SINGLE_PAGE != 0 {
                        wire::GRANULE
                    } else {
                        map.bytes
                    })
                    .is_none()
            {
                return Err(Error::Mapping);
            }
            mappings.push(map);
        }
        mappings.sort_unstable_by_key(|map| map.address);
        if mappings
            .windows(2)
            .any(|pair| pair[0].address + pair[0].bytes > pair[1].address)
        {
            return Err(Error::Mapping);
        }
        Ok(Self { mappings })
    }
    fn span(&self, address: u64, bytes: u64, required: u32) -> Result<(), Error> {
        let end = address.checked_add(bytes).ok_or(Error::Extent)?;
        if address == 0 || bytes == 0 || end > HALF_SIZE {
            return Err(Error::Address);
        }
        let mut index = self
            .mappings
            .partition_point(|map| map.address <= address)
            .checked_sub(1)
            .ok_or(Error::Address)?;
        let mut cursor = address;
        loop {
            let map = self.mappings.get(index).ok_or(Error::Address)?;
            if map.address > cursor || map.address + map.bytes <= cursor {
                return Err(Error::Address);
            }
            if map.flags & required != required {
                return Err(Error::Permission);
            }
            cursor = end.min(map.address + map.bytes);
            if cursor == end {
                return Ok(());
            }
            // SINGLE_PAGE repeats one source granule over this entire virtual
            // interval. Its offset never grows with cursor; no PA is inferred.
            index += 1;
        }
    }
    fn optional(&self, address: u64, required: u32) -> Result<(), Error> {
        if address == 0 {
            Ok(())
        } else {
            self.span(address, 1, required)
        }
    }
    fn usc(&self, base: u64, tagged: u32, mask: u32) -> Result<(), Error> {
        if tagged == 0 {
            return Ok(());
        }
        let address = base
            .checked_add(u64::from(tagged & !mask))
            .ok_or(Error::Extent)?;
        self.span(address, 1, READ)
    }
    fn samplers(&self, base: u64, count: u32) -> Result<(), Error> {
        if count == 0 {
            return self.optional(base, READ);
        }
        self.span(
            base,
            u64::from(count)
                .checked_mul(SAMPLER_BYTES)
                .ok_or(Error::Extent)?,
            READ,
        )
    }
    fn compute(&self, p: &compute::Parameters, usc_base: u64) -> Result<(), Error> {
        self.span(p.cdm_base, (p.cdm_end - p.cdm_base).max(4), READ)?;
        self.samplers(p.sampler_heap, p.sampler_count)?;
        // Qualified decode.c masks helper bit0. The UAPI data and cfg fields
        // are opaque; preserve them, not guessed ranges or pointer formats.
        self.usc(usc_base, p.helper.binary, 1)
    }
    fn render(&self, p: &render::Parameters, usc_base: u64) -> Result<(), Error> {
        self.span(p.vdm_ctrl_stream_base, 4, READ)?;
        for address in [p.isp_scissor_base, p.isp_dbias_base] {
            self.optional(address, READ)?;
        }
        self.optional(p.isp_oclqry_base, WRITE)?;
        for address in [
            p.depth.base,
            p.depth.comp_base,
            p.stencil.base,
            p.stencil.comp_base,
        ] {
            self.optional(address, READ | WRITE)?;
        }
        self.samplers(p.sampler_heap, p.sampler_count.into())?;
        self.usc(usc_base, p.vertex_helper.binary, 1)?;
        self.usc(usc_base, p.fragment_helper.binary, 1)?;
        // Qualified decode.c uses ~0x7 for these tagged USC stream pointers;
        // all original low bits remain untouched in Parameters for encoding.
        for program in [p.bg, p.eot, p.partial_bg, p.partial_eot] {
            self.usc(usc_base, program.usc, 7)?;
        }
        Ok(())
    }
    fn attachments(&self, bytes: &[u8]) -> Result<Attachments, Error> {
        // The generic wire accepts64, but qualified firmware stage arrays
        // contain16. Reject excess before zip; never silently truncate a list.
        if bytes.len() % 24 != 0 || bytes.len() / 24 > MAX_STAGE_ATTACHMENTS {
            return Err(Error::Extent);
        }
        let mut list = Attachments::EMPTY;
        for (entry, raw) in list.entries.iter_mut().zip(bytes.chunks_exact(24)) {
            let address = u64at(raw, 0);
            let length = u64at(raw, 8);
            if length
                .checked_add(127)
                .is_none_or(|n| n >> 7 > u64::from(u32::MAX))
            {
                return Err(Error::Extent);
            }
            self.span(address, length, WRITE)?;
            *entry = Attachment {
                address,
                bytes: length,
            };
            list.len += 1;
        }
        Ok(list)
    }
}
fn u16at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}
fn u64at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

#[cfg(test)]
#[path = "submission_tests.rs"]
mod tests;
