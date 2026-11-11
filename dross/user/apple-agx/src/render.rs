// SPDX-License-Identifier: GPL-2.0-or-later
//! Passive T8112/G14 firmware13.5 render encodings from Aurora fc0a0695.
//! Parameters use the qualified Mesa26.1.6 240-byte UAPI, not firmware layouts.
//! No allocation, mapping, publication, submission or reclamation is performed.
//!
//! The caller must attest backing, permissions, VM ownership and lifetime; a
//! Region proves only address/length geometry. Upper command records use the
//! source GPU-RO/FW-private-RW mapping. Microsequences/TVB Info are FW-private;
//! Scene, manager control/counter/statistics and internal timestamps are FW
//! Shared. Scene is deliberately Shared because the reference documents a
//! firmware cache-coherency hazard for private scene records.
//!
//! Lower TVB page/block lists and TPC require GPU+FW RW Cached mappings. TVB
//! blocks, heapmeta, tilemaps, user buffer, preempt and auxFB require GPU RW
//! Shared mappings. These are UAT attribute indices; CPU views remain normal WB.
//! TVB block VAs must be32KiB-aligned even though UAT pages are16KiB.
//!
//! A fresh/grown buffer queues InitBuffer before RunVertex. The fragment queue
//! waits on the vertex FW stamp before RunFragment. Optional setup/barrier
//! records share the render's stage target; each pass advances two notifications
//! total. Publish the notifier threshold only when the prepared work is actually
//! committed, before queue pointers/doorbells. Grow events need real successful
//! block/list growth before GrowAck; these helpers never claim that growth ran.
//!
//! This module intentionally supports the exact240-byte Mesa26.1.6 record
//! (header SHA69fe416b...) and flags0x40007. Newer Aurora tails/features are not
//! silently accepted. queue/render.rs source unknown constants are retained,
//! including no_clear_pipeline_textures1 and msaa_zs0; they are not tuning knobs.
//! Qualified encodings do not imply renderer hardware acceptance or safe reuse.
#[path = "render/job.rs"]
mod job;
#[path = "render/layout.rs"]
mod layout;
#[path = "render/microseq.rs"]
mod microseq;
#[path = "render/tvb.rs"]
mod tvb;
use crate::{
    bootstrap::Region,
    uat::{GpuVa, HALF_SIZE},
};
pub use job::*;
pub use tvb::*;

pub const MESA_RENDER_BYTES: usize = 240;
pub const FLAGS_SUPPORTED: u32 = 0x40007;
pub const VERTEX_SCRATCH: u32 = 1;
pub const PROCESS_EMPTY_TILES: u32 = 2;
pub const NO_VERTEX_CLUSTERING: u32 = 4;
pub const DBIAS_IS_INT: u32 = 1 << 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderError {
    Wire(crate::Error),
    Length,
    Flags(u32),
    Dimensions,
    Layers,
    Utile,
    SampleCount,
    Overflow,
    Address,
    Capacity,
    Timestamp,
    Overlap,
}
impl From<crate::Error> for RenderError {
    fn from(error: crate::Error) -> Self {
        Self::Wire(error)
    }
}
pub type Result<T> = core::result::Result<T, RenderError>;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Helper {
    pub binary: u32,
    pub cfg: u32,
    pub data: u64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Zls {
    pub base: u64,
    pub comp_base: u64,
    pub stride: u32,
    pub comp_stride: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub usc: u32,
    pub rsrc_spec: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimestampBinding {
    pub handle: u32,
    pub offset: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimestampBindings {
    pub start: TimestampBinding,
    pub end: TimestampBinding,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameters {
    pub flags: u32,
    pub isp_zls_pixels: u32,
    pub vdm_ctrl_stream_base: u64,
    pub vertex_helper: Helper,
    pub fragment_helper: Helper,
    pub isp_scissor_base: u64,
    pub isp_dbias_base: u64,
    pub isp_oclqry_base: u64,
    pub depth: Zls,
    pub stencil: Zls,
    pub zls_ctrl: u64,
    pub ppp_multisamplectl: u64,
    pub sampler_heap: u64,
    pub ppp_ctrl: u32,
    pub width_px: u16,
    pub height_px: u16,
    pub layers: u16,
    pub sampler_count: u16,
    pub utile_width_px: u8,
    pub utile_height_px: u8,
    pub samples: u8,
    pub sample_size_b: u8,
    pub isp_merge_upper_x: u32,
    pub isp_merge_upper_y: u32,
    pub bg: Program,
    pub eot: Program,
    pub partial_bg: Program,
    pub partial_eot: Program,
    pub isp_bgobjdepth: u32,
    pub isp_bgobjvals: u32,
    pub ts_vtx: TimestampBindings,
    pub ts_frag: TimestampBindings,
}
impl Parameters {
    /// Exact qualified Mesa69fe416b header. Newer/shorter records are refused.
    /// Float/register and helper sideband bits are preserved without interpretation.
    pub fn decode_qualified_mesa(b: &[u8]) -> Result<Self> {
        if b.len() != MESA_RENDER_BYTES {
            return Err(RenderError::Length);
        }
        let u16at = |o| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u32at = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64at = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let helper = |o| Helper {
            binary: u32at(o),
            cfg: u32at(o + 4),
            data: u64at(o + 8),
        };
        let zls = |o| Zls {
            base: u64at(o),
            comp_base: u64at(o + 8),
            stride: u32at(o + 16),
            comp_stride: u32at(o + 20),
        };
        let program = |o| Program {
            usc: u32at(o),
            rsrc_spec: u32at(o + 4),
        };
        let ts = |o| TimestampBindings {
            start: TimestampBinding {
                handle: u32at(o),
                offset: u32at(o + 4),
            },
            end: TimestampBinding {
                handle: u32at(o + 8),
                offset: u32at(o + 12),
            },
        };
        let out = Self {
            flags: u32at(0),
            isp_zls_pixels: u32at(4),
            vdm_ctrl_stream_base: u64at(8),
            vertex_helper: helper(16),
            fragment_helper: helper(32),
            isp_scissor_base: u64at(48),
            isp_dbias_base: u64at(56),
            isp_oclqry_base: u64at(64),
            depth: zls(72),
            stencil: zls(96),
            zls_ctrl: u64at(120),
            ppp_multisamplectl: u64at(128),
            sampler_heap: u64at(136),
            ppp_ctrl: u32at(144),
            width_px: u16at(148),
            height_px: u16at(150),
            layers: u16at(152),
            sampler_count: u16at(154),
            utile_width_px: b[156],
            utile_height_px: b[157],
            samples: b[158],
            sample_size_b: b[159],
            isp_merge_upper_x: u32at(160),
            isp_merge_upper_y: u32at(164),
            bg: program(168),
            eot: program(176),
            partial_bg: program(184),
            partial_eot: program(192),
            isp_bgobjdepth: u32at(200),
            isp_bgobjvals: u32at(204),
            ts_vtx: ts(208),
            ts_frag: ts(224),
        };
        out.validate()?;
        Ok(out)
    }
    pub fn validate(&self) -> Result<()> {
        if self.flags & !FLAGS_SUPPORTED != 0 {
            return Err(RenderError::Flags(self.flags & !FLAGS_SUPPORTED));
        }
        TilePlan::new(self)?;
        for address in [
            self.vdm_ctrl_stream_base,
            self.isp_scissor_base,
            self.isp_dbias_base,
            self.isp_oclqry_base,
            self.depth.base,
            self.depth.comp_base,
            self.stencil.base,
            self.stencil.comp_base,
            self.sampler_heap,
        ] {
            if address >= HALF_SIZE {
                return Err(RenderError::Address);
            }
        }
        Ok(())
    }
}

fn align(value: u64, alignment: u64) -> Result<u64> {
    Ok(value
        .checked_add(alignment - 1)
        .ok_or(RenderError::Overflow)?
        & !(alignment - 1))
}
fn firmware(region: Region, size: usize, alignment: u64) -> Result<()> {
    crate::queue::firmware(region, size, alignment)?;
    Ok(())
}
fn lower(region: Region, size: usize, alignment: u64) -> Result<()> {
    region.require(size, alignment)?;
    if region.address().raw() >= HALF_SIZE {
        return Err(RenderError::Address);
    }
    Ok(())
}
fn addr(region: Region, offset: usize) -> Result<u64> {
    // Heap layer metadata uses a source-defined one-past pointer for one layer;
    // it is not dereferenced in that case. Other callers require actual extents.
    if offset as u64 > region.size() {
        return Err(RenderError::Length);
    }
    Ok(GpuVa::new(region.address().raw() + offset as u64)?.canonical())
}
struct W<'a>(&'a mut [u8]);
impl W<'_> {
    fn u16(&mut self, o: usize, v: u16) {
        self.0[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, o: usize, v: u32) {
        self.0[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, o: usize, v: u64) {
        self.0[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TilePlan {
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub tiles: u32,
    pub tiles_per_mtile_x: u32,
    pub tiles_per_mtile_y: u32,
    pub utiles_per_mtile_x: u32,
    pub utiles_per_mtile_y: u32,
    pub tilemap_bytes: u64,
    pub tpc_bytes: u64,
    pub tpc_allocation_bytes: u64,
    pub heapmeta_bytes: usize,
    pub min_tvb_blocks: u32,
    pub rgn_size: u32,
    pub tpc_stride: u32,
    pub utile_config: u32,
    pub tib_blocks: u32,
    pub tile_config: u64,
    tiling: [u8; layout::vertex_tiling_parameters::BYTES],
}
impl TilePlan {
    pub fn new(p: &Parameters) -> Result<Self> {
        let (width, height, layers) = (p.width_px as u32, p.height_px as u32, p.layers as u32);
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(RenderError::Dimensions);
        }
        if layers == 0 || layers > 2048 {
            return Err(RenderError::Layers);
        }
        if !matches!(
            (p.utile_width_px, p.utile_height_px),
            (32, 32) | (32, 16) | (16, 16)
        ) {
            return Err(RenderError::Utile);
        }
        let sample_shift = match p.samples {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => return Err(RenderError::SampleCount),
        };
        let utiles_x = 32 / p.utile_width_px as u32;
        let utiles_y = 32 / p.utile_height_px as u32;
        let utiles = utiles_x * utiles_y;
        let tiles_x = width.div_ceil(32);
        let tiles_y = height.div_ceil(32);
        let tiles = tiles_x * tiles_y;
        let mx = align(tiles_x.div_ceil(4) as u64, 4)? as u32;
        let my = align(tiles_y.div_ceil(4) as u64, 4)? as u32;
        let rgn_size = align((5 * mx * my * utiles) as u64, 4)? as u32 / 4;
        let tpc_stride = 8 * utiles * mx * my / 4;
        let tilemap_bytes = 4u64 * rgn_size as u64 * 16 * layers as u64;
        let tpc_bytes = 4u64 * tpc_stride as u64 * 16 * layers as u64;
        let utile_config = ((p.utile_width_px as u32 / 16) << 12)
            | ((p.utile_height_px as u32 / 16) << 14)
            | sample_shift;
        let tib_blocks = (p.sample_size_b as u32
            * p.utile_width_px as u32
            * p.utile_height_px as u32
            * (1 << sample_shift))
            .div_ceil(2048);
        let tile_config = 0x280
            | u64::from(layers > 1)
            | if p.flags & PROCESS_EMPTY_TILES != 0 {
                0x10000
            } else {
                0
            };
        let mut tiling = [0; layout::vertex_tiling_parameters::BYTES];
        let mut w = W(&mut tiling);
        use layout::vertex_tiling_parameters as o;
        w.u32(o::RGN_SIZE, rgn_size);
        w.u32(o::UNK_4, 0x88);
        w.u32(o::PPP_CTRL, p.ppp_ctrl);
        w.u16(o::X_MAX, (width - 1) as u16);
        w.u16(o::Y_MAX, (height - 1) as u16);
        w.u32(o::TE_SCREEN, ((tiles_y - 1) << 12) | (tiles_x - 1));
        w.u32(o::TE_MTILE1, 3 * mx | ((2 * mx) << 9) | (mx << 18));
        w.u32(o::TE_MTILE2, 3 * my | ((2 * my) << 9) | (my << 18));
        w.u32(o::TILES_PER_MTILE, mx * my);
        w.u32(o::TPC_STRIDE, tpc_stride);
        w.u32(o::UNK_24, 0x100);
        w.u32(
            o::UNK_28,
            if layers > 1 {
                0xe000 | (layers - 1)
            } else {
                0x8000
            },
        );
        w.u32(o::HELPER_CFG, p.vertex_helper.cfg);
        Ok(Self {
            tiles_x,
            tiles_y,
            tiles,
            tiles_per_mtile_x: mx,
            tiles_per_mtile_y: my,
            utiles_per_mtile_x: mx * utiles_x,
            utiles_per_mtile_y: my * utiles_y,
            tilemap_bytes,
            tpc_bytes,
            tpc_allocation_bytes: align(tpc_bytes, 16384)?,
            heapmeta_bytes: 0x200 + if layers > 1 { 0x100 } else { 0 },
            min_tvb_blocks: align(tiles.div_ceil(128) as u64, 8)? as u32,
            rgn_size,
            tpc_stride,
            utile_config,
            tib_blocks,
            tile_config,
            tiling,
        })
    }
    pub fn encode_tiling(self) -> [u8; layout::vertex_tiling_parameters::BYTES] {
        self.tiling
    }
}
#[cfg(test)]
#[path = "render/tests.rs"]
mod tests;
