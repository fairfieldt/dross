// SPDX-License-Identifier: GPL-2.0-or-later
//! Fresh TVB/scene records and checked append data. No live manager updates.
use super::*;
use crate::{
    event::{Slot, StampValue},
    uat::ContextId,
};
pub const TVB_PAGE_BYTES: u64 = 0x8000;
pub const TVB_BLOCK_BYTES: u64 = 4 * TVB_PAGE_BYTES;
pub const RENDER_PREEMPT_BYTES: usize = 0x540 + 0x280 + 0x20;
pub const AUX_FB_BYTES: usize = 0x8000;
pub const TYPICAL_MAX_BLOCKS: u32 = 6579;
pub const TVB_INFO_BYTES: usize = layout::buffer_info::BYTES;
pub const TVB_CONTROL_BYTES: usize = layout::buffer_block_control::BYTES;
pub const SCENE_RECORD_BYTES: usize = layout::buffer_scene::BYTES;
pub const SCENE_USER_BYTES: usize = 0x80;
pub const KERNEL_BUFFER_BYTES: usize = 0x40;
pub const INIT_BUFFER_BYTES: usize = layout::buffer_init_buffer::BYTES;
pub const RENDER_BARRIER_BYTES: usize = layout::workqueue_barrier::BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferSlot(u8);
impl BufferSlot {
    pub fn new(slot: u32) -> Result<Self> {
        if slot < 127 {
            Ok(Self(slot as u8))
        } else {
            Err(RenderError::Capacity)
        }
    }
    pub const fn number(self) -> u32 {
        self.0 as u32
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TvbCapacity {
    max_blocks: u32,
    max_nomemless: u32,
}
impl TvbCapacity {
    /// A resource bound chosen by the owner; no backing is allocated here.
    pub fn new(max_blocks: u32, max_nomemless: u32) -> Result<Self> {
        if max_blocks == 0 || max_nomemless > max_blocks || max_blocks.checked_mul(16).is_none() {
            return Err(RenderError::Capacity);
        }
        Ok(Self {
            max_blocks,
            max_nomemless,
        })
    }
    pub const fn max_blocks(self) -> u32 {
        self.max_blocks
    }
    pub const fn page_list_bytes(self) -> u64 {
        self.max_blocks as u64 * 16
    }
    pub const fn block_list_bytes(self) -> u64 {
        self.max_blocks as u64 * 8
    }
    pub fn encode_fresh_lists(
        self,
        blocks: &[Region],
        pages: &mut [u8],
        list: &mut [u8],
    ) -> Result<()> {
        if blocks.len() > self.max_blocks as usize
            || pages.len() as u64 != self.page_list_bytes()
            || list.len() as u64 != self.block_list_bytes()
        {
            return Err(RenderError::Capacity);
        }
        for block in blocks {
            lower(*block, TVB_BLOCK_BYTES as usize, TVB_PAGE_BYTES)?;
        }
        crate::queue::disjoint(blocks)?;
        pages.fill(0);
        list.fill(0);
        for (index, block) in blocks.iter().enumerate() {
            let page = (block.address().raw() >> 15) as u32;
            W(list).u32(index * 8, page);
            for part in 0..4 {
                W(pages).u32(index * 16 + part * 4, page + part as u32);
            }
        }
        Ok(())
    }
    /// Encodes only new list suffixes. The owner must publish data before shared
    /// control counts, and must not overwrite FW-owned Info counts during use.
    pub fn encode_append(
        self,
        old_blocks: u32,
        blocks: &[Region],
        pages: &mut [u8],
        list: &mut [u8],
    ) -> Result<()> {
        if old_blocks as usize > self.max_blocks as usize
            || blocks.len() > self.max_blocks as usize - old_blocks as usize
            || pages.len() != blocks.len() * 16
            || list.len() != blocks.len() * 8
        {
            return Err(RenderError::Capacity);
        }
        if blocks.is_empty() {
            return Ok(());
        }
        let short = Self::new(
            blocks.len().try_into().map_err(|_| RenderError::Capacity)?,
            0,
        )?;
        short.encode_fresh_lists(blocks, pages, list)
    }
}

pub struct TvbInfo {
    pub capacity: TvbCapacity,
    pub initial_blocks: u32,
    pub page_list: Region,
    pub block_list: Region,
    pub block_control: Region,
    pub counter: Region,
}
impl TvbInfo {
    pub fn encode(&self) -> Result<[u8; layout::buffer_info::BYTES]> {
        if self.initial_blocks > self.capacity.max_blocks {
            return Err(RenderError::Capacity);
        }
        lower(
            self.page_list,
            self.capacity
                .page_list_bytes()
                .try_into()
                .map_err(|_| RenderError::Overflow)?,
            4,
        )?;
        lower(
            self.block_list,
            self.capacity
                .block_list_bytes()
                .try_into()
                .map_err(|_| RenderError::Overflow)?,
            4,
        )?;
        firmware(self.block_control, layout::buffer_block_control::BYTES, 4)?;
        firmware(self.counter, layout::buffer_counter::BYTES, 4)?;
        crate::queue::disjoint(&[
            self.page_list,
            self.block_list,
            self.block_control,
            self.counter,
        ])?;
        let mut out = [0; layout::buffer_info::BYTES];
        let mut w = W(&mut out);
        use layout::buffer_info as o;
        w.u32(o::CUR_ID, u32::MAX);
        w.u64(o::PAGE_LIST, addr(self.page_list, 0)?);
        w.u32(o::PAGE_LIST_SIZE, self.capacity.page_list_bytes() as u32);
        let pages = self.initial_blocks * 4;
        w.u32(o::PAGE_COUNT, pages);
        w.u32(o::MAX_BLOCKS, self.capacity.max_blocks);
        w.u32(o::BLOCK_COUNT, self.initial_blocks);
        w.u64(o::BLOCK_LIST, addr(self.block_list, 0)?);
        w.u64(o::BLOCK_CTL, addr(self.block_control, 0)?);
        w.u32(o::LAST_PAGE, if pages == 0 { 0 } else { pages - 1 });
        w.u32(o::BLOCK_SIZE, TVB_BLOCK_BYTES as u32);
        w.u64(o::COUNTER, addr(self.counter, 0)?);
        w.u32(o::UNK_80, 1);
        w.u32(o::MAX_PAGES, self.capacity.max_blocks * 4);
        w.u32(o::MAX_PAGES_NOMEMLESS, self.capacity.max_nomemless * 4);
        Ok(out)
    }
}
pub fn block_control(blocks: u32) -> [u8; layout::buffer_block_control::BYTES] {
    let mut out = [0; layout::buffer_block_control::BYTES];
    W(&mut out).u32(layout::buffer_block_control::TOTAL, blocks);
    W(&mut out).u32(layout::buffer_block_control::WPTR, blocks);
    out
}
pub fn buffer_stats() -> [u8; layout::buffer_stats::BYTES] {
    let mut out = [0; layout::buffer_stats::BYTES];
    W(&mut out).u32(layout::buffer_stats::RESET, 1);
    out
}
pub fn scene(user_buffer: Region, stats: Region) -> Result<[u8; layout::buffer_scene::BYTES]> {
    lower(user_buffer, 0x80, 8)?;
    firmware(stats, layout::buffer_stats::BYTES, 4)?;
    let mut out = [0; layout::buffer_scene::BYTES];
    W(&mut out).u64(layout::buffer_scene::USER_BUFFER, addr(user_buffer, 0)?);
    W(&mut out).u64(layout::buffer_scene::STATS, addr(stats, 0)?);
    Ok(out)
}
pub struct InitBuffer {
    pub vm: ContextId,
    pub slot: BufferSlot,
    pub blocks: u32,
    pub info: Region,
    pub stamp: StampValue,
}
impl InitBuffer {
    pub fn encode(&self) -> Result<[u8; layout::buffer_init_buffer::BYTES]> {
        if self.vm.number() == 0 || self.blocks == 0 {
            return Err(RenderError::Capacity);
        }
        firmware(self.info, layout::buffer_info::BYTES, 4)?;
        let mut out = [0; layout::buffer_init_buffer::BYTES];
        let mut w = W(&mut out);
        use layout::buffer_init_buffer as o;
        w.u32(o::TAG, 6);
        w.u32(o::VM_SLOT, self.vm.number() as u32);
        w.u32(o::BUFFER_SLOT, self.slot.number());
        w.u32(o::BLOCK_COUNT, self.blocks);
        w.u64(o::BUFFER, addr(self.info, 0)?);
        w.u32(o::STAMP_VALUE, self.stamp.raw());
        Ok(out)
    }
}
pub struct Barrier {
    pub wait_stamp: Region,
    pub wait_value: StampValue,
    pub wait_slot: Slot,
    pub self_stamp: StampValue,
    pub kind: BarrierKind,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarrierKind {
    VertexToFragment,
    SubmissionDependency,
}
impl Barrier {
    pub fn encode(&self) -> Result<[u8; layout::workqueue_barrier::BYTES]> {
        firmware(self.wait_stamp, 4, 4)?;
        let mut out = [0; layout::workqueue_barrier::BYTES];
        let mut w = W(&mut out);
        use layout::workqueue_barrier as o;
        w.u32(o::TAG, 4);
        w.u64(o::WAIT_STAMP, addr(self.wait_stamp, 0)?);
        w.u32(o::WAIT_VALUE, self.wait_value.raw());
        w.u32(o::WAIT_SLOT, self.wait_slot.number());
        w.u32(o::STAMP_SELF, self.self_stamp.raw());
        if self.kind == BarrierKind::SubmissionDependency {
            w.u32(o::UUID, 0xffffbbbb);
            w.u32(o::INTERNAL_BARRIER_TYPE, 1);
        }
        Ok(out)
    }
}
pub struct GrowAck {
    pub vm: ContextId,
    pub slot: BufferSlot,
    pub counter: u32,
    pub halt_count: u64,
}
impl GrowAck {
    pub fn encode(&self) -> Result<[u8; 0x40]> {
        if self.vm.number() == 0 {
            return Err(RenderError::Address);
        }
        let mut out = [0; 0x40];
        let mut w = W(&mut out);
        w.u32(0, 0xe);
        w.u32(4, 1);
        w.u32(8, self.slot.number());
        w.u32(0xc, self.vm.number() as u32);
        w.u32(0x10, self.counter);
        w.u64(0x18, self.halt_count);
        Ok(out)
    }
}
