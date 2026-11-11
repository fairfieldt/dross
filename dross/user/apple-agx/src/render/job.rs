// SPDX-License-Identifier: GPL-2.0-or-later
//! Full G14/13.5 vertex/fragment records from pinned queue/render.rs.
use super::*;
use crate::{
    event::{Slot, StampValue},
    uat::ContextId,
};
pub const VERTEX_COMMAND_BYTES: usize = layout::vertex_run_vertex::BYTES;
pub const FRAGMENT_COMMAND_BYTES: usize = layout::fragment_run_fragment::BYTES;
pub const VERTEX_MICROSEQUENCE_BYTES: usize = 0x290;
pub const FRAGMENT_MICROSEQUENCE_BYTES: usize = 0x2e0;

#[derive(Clone, Copy, Debug)]
pub struct TimestampObject {
    pub handle: u32,
    pub firmware_mapping: Region,
}
#[derive(Clone, Copy, Debug)]
pub struct Stage<'a> {
    pub command: Region,
    pub microsequence: Region,
    pub queue: Region,
    pub stats: Region,
    pub shared_stamp: Region,
    pub firmware_stamp: Region,
    pub event: Slot,
    pub target: StampValue,
    pub event_sequence: u64,
    pub counter: u64,
    pub attachments: &'a [Region],
}
#[derive(Clone, Copy, Debug)]
pub struct SceneResources {
    pub info: Region,
    pub scene: Region,
    pub kernel_buffer: Region,
    pub tilemap: Region,
    pub heapmeta: Region,
    pub tpc: Region,
    pub preempt: Region,
    pub aux_fb: Region,
    pub slot: BufferSlot,
    pub blocks: u32,
}
pub struct Job<'a> {
    pub parameters: Parameters,
    pub vm: ContextId,
    pub notifier: Region,
    pub usc_base: GpuVa,
    pub vdm: Region,
    pub scene: SceneResources,
    pub vertex: Stage<'a>,
    pub fragment: Stage<'a>,
    pub generation: u32,
    pub timestamps: Region,
    pub vertex_timestamps: [Option<TimestampObject>; 2],
    pub fragment_timestamps: [Option<TimestampObject>; 2],
    pub flush_stamps: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedRender {
    pub vertex: [u8; VERTEX_COMMAND_BYTES],
    pub fragment: [u8; FRAGMENT_COMMAND_BYTES],
    pub vertex_microsequence: [u8; VERTEX_MICROSEQUENCE_BYTES],
    pub fragment_microsequence: [u8; FRAGMENT_MICROSEQUENCE_BYTES],
    pub fragment_barrier: [u8; layout::workqueue_barrier::BYTES],
}
fn timestamp(binding: TimestampBinding, object: Option<TimestampObject>) -> Result<u64> {
    if binding.handle == 0 {
        return if object.is_none() {
            Ok(0)
        } else {
            Err(RenderError::Timestamp)
        };
    }
    let object = object.ok_or(RenderError::Timestamp)?;
    if object.handle != binding.handle
        || (binding.offset as u64)
            .checked_add(8)
            .is_none_or(|end| end > object.firmware_mapping.size())
    {
        return Err(RenderError::Timestamp);
    }
    let address = addr(object.firmware_mapping, binding.offset as usize)?;
    // Only timestamp objects mapped through the source's separate FW arena.
    if address < 0xffffffae10000000
        || address
            .checked_add(8)
            .is_none_or(|end| end > 0xffffffae14000000)
    {
        return Err(RenderError::Timestamp);
    }
    Ok(address)
}
fn encoder(out: &mut [u8], p: &Parameters) {
    use layout::job_encoder_params as o;
    let mut w = W(out);
    w.u32(o::UNK_MASK, u32::MAX);
    w.u64(o::SAMPLER_ARRAY, p.sampler_heap);
    w.u32(o::SAMPLER_COUNT, p.sampler_count as u32);
    w.u32(o::SAMPLER_MAX, p.sampler_count as u32 + 1);
}
fn meta(out: &mut [u8], stage: Stage<'_>, flush: bool) -> Result<()> {
    use layout::job_job_meta as o;
    let mut w = W(out);
    w.u64(o::STAMP, addr(stage.shared_stamp, 0)?);
    w.u64(o::FW_STAMP, addr(stage.firmware_stamp, 0)?);
    w.u32(o::STAMP_VALUE, stage.target.raw());
    w.u32(o::STAMP_SLOT, stage.event.number());
    w.u32(o::FLUSH_STAMPS, u32::from(flush));
    w.u32(o::EVENT_SEQ, stage.event_sequence as u32);
    Ok(())
}
impl Job<'_> {
    pub fn encode(&self) -> Result<EncodedRender> {
        self.parameters.validate()?;
        let plan = TilePlan::new(&self.parameters)?;
        let scene = self.scene;
        if self.vm.number() == 0
            || self.usc_base.raw() == 0
            || self.usc_base.raw() >= HALF_SIZE
            || self.vertex.event == self.fragment.event
        {
            return Err(RenderError::Address);
        }
        firmware(self.notifier, crate::queue::NOTIFIER_BYTES, 4)?;
        firmware(self.timestamps, 32, 8)?;
        firmware(scene.info, layout::buffer_info::BYTES, 4)?;
        firmware(scene.scene, layout::buffer_scene::BYTES, 4)?;
        firmware(scene.kernel_buffer, 0x40, 8)?;
        lower(
            scene.tilemap,
            plan.tilemap_bytes
                .try_into()
                .map_err(|_| RenderError::Overflow)?,
            8,
        )?;
        lower(scene.heapmeta, plan.heapmeta_bytes, 8)?;
        lower(
            scene.tpc,
            plan.tpc_allocation_bytes
                .try_into()
                .map_err(|_| RenderError::Overflow)?,
            8,
        )?;
        lower(scene.preempt, RENDER_PREEMPT_BYTES, 8)?;
        lower(scene.aux_fb, AUX_FB_BYTES, 8)?;
        lower(self.vdm, 4, 4)?;
        if self.vdm.address().raw() != self.parameters.vdm_ctrl_stream_base
            || scene.blocks < plan.min_tvb_blocks
        {
            return Err(RenderError::Capacity);
        }
        for (stage, command_bytes, micro_bytes, stats_bytes) in [
            (
                self.vertex,
                VERTEX_COMMAND_BYTES,
                VERTEX_MICROSEQUENCE_BYTES,
                0x3004,
            ),
            (
                self.fragment,
                FRAGMENT_COMMAND_BYTES,
                FRAGMENT_MICROSEQUENCE_BYTES,
                0x1124,
            ),
        ] {
            firmware(stage.command, command_bytes, 4)?;
            firmware(stage.microsequence, micro_bytes, 4)?;
            firmware(stage.queue, crate::queue::QUEUE_INFO_BYTES, 4)?;
            firmware(stage.stats, stats_bytes, 4)?;
            firmware(stage.shared_stamp, 4, 4)?;
            firmware(stage.firmware_stamp, 4, 4)?;
            if stage.attachments.len() > 16 {
                return Err(RenderError::Length);
            }
        }
        crate::queue::disjoint(&[
            self.vertex.command,
            self.fragment.command,
            self.vertex.microsequence,
            self.fragment.microsequence,
            self.vertex.queue,
            self.fragment.queue,
            self.vertex.stats,
            self.fragment.stats,
            self.vertex.shared_stamp,
            self.fragment.shared_stamp,
            self.vertex.firmware_stamp,
            self.fragment.firmware_stamp,
            self.notifier,
            self.timestamps,
            scene.info,
            scene.scene,
            scene.kernel_buffer,
            scene.tilemap,
            scene.heapmeta,
            scene.tpc,
            scene.preempt,
            scene.aux_fb,
            self.vdm,
        ])?;
        let mut vertex = self.encode_vertex(plan)?;
        let mut fragment = self.encode_fragment(plan)?;
        use layout::{fragment_run_fragment as f, vertex_run_vertex as v};
        self.timestamps_into(
            &mut vertex,
            v::TIMESTAMP_POINTERS,
            v::USER_TIMESTAMP_POINTERS,
            0,
            self.parameters.ts_vtx,
            self.vertex_timestamps,
        )?;
        self.timestamps_into(
            &mut fragment,
            f::TIMESTAMP_POINTERS,
            f::USER_TIMESTAMP_POINTERS,
            16,
            self.parameters.ts_frag,
            self.fragment_timestamps,
        )?;
        let (vertex_microsequence, fragment_microsequence) = super::microseq::encode(self)?;
        let fragment_barrier = Barrier {
            wait_stamp: self.vertex.firmware_stamp,
            wait_value: self.vertex.target,
            wait_slot: self.vertex.event,
            self_stamp: self.fragment.target,
            kind: BarrierKind::VertexToFragment,
        }
        .encode()?;
        Ok(EncodedRender {
            vertex,
            fragment,
            vertex_microsequence,
            fragment_microsequence,
            fragment_barrier,
        })
    }
    fn timestamps_into(
        &self,
        out: &mut [u8],
        internal: usize,
        user: usize,
        offset: usize,
        bindings: TimestampBindings,
        objects: [Option<TimestampObject>; 2],
    ) -> Result<()> {
        let mut w = W(out);
        w.u64(internal, addr(self.timestamps, offset)?);
        w.u64(internal + 8, addr(self.timestamps, offset + 8)?);
        w.u64(user, timestamp(bindings.start, objects[0])?);
        w.u64(user + 8, timestamp(bindings.end, objects[1])?);
        Ok(())
    }
    fn encode_vertex(&self, plan: TilePlan) -> Result<[u8; VERTEX_COMMAND_BYTES]> {
        use layout::vertex_run_vertex as o;
        let p = &self.parameters;
        let s = self.scene;
        let stage = self.vertex;
        let mut out = [0; VERTEX_COMMAND_BYTES];
        let mut w = W(&mut out);
        w.u32(o::TAG, 0);
        w.u64(o::COUNTER, stage.counter);
        w.u32(o::VM_SLOT, self.vm.number() as u32);
        w.u64(o::NOTIFIER, addr(self.notifier, 0)?);
        w.u32(o::BUFFER_SLOT, s.slot.number());
        w.u64(o::BUFFER, addr(s.info, 0)?);
        w.u64(o::SCENE, addr(s.scene, 0)?);
        w.u64(o::UNK_BUFFER_BUF, addr(s.kernel_buffer, 0)?);
        w.u64(o::TPC, addr(s.tpc, 0)?);
        w.u64(o::TPC_SIZE, plan.tpc_bytes);
        w.u64(o::MICROSEQUENCE, addr(stage.microsequence, 0)?);
        w.u32(o::MICROSEQUENCE_SIZE, VERTEX_MICROSEQUENCE_BYTES as u32);
        w.u32(o::FRAGMENT_STAMP_SLOT, self.fragment.event.number());
        w.u32(o::FRAGMENT_STAMP_VALUE, self.fragment.target.raw());
        w.u32(o::USES_SCRATCH, u32::from(p.flags & VERTEX_SCRATCH != 0));
        out[o::CLIENT_SEQUENCE] = self.generation as u8;
        let p1 = &mut out[o::JOB_PARAMS1..o::JOB_PARAMS1 + layout::vertex_job_parameters1::BYTES];
        use layout::vertex_job_parameters1 as a;
        let mut w = W(p1);
        w.u64(a::UNK_0, 0x200);
        w.u32(a::UNK_8, 0x1e3ce508);
        w.u32(a::UNK_C, 0x1e3ce508); // Source fixed1e-20 float bits.
        w.u64(a::TVB_TILEMAP, addr(s.tilemap, 0)?);
        w.u64(a::TPC, addr(s.tpc, 0)?);
        w.u64(a::TVB_HEAPMETA, addr(s.heapmeta, 0)? | 0x8000000000000000);
        w.u64(a::IOGPU_UNK_54, 0x3a0012006b0003);
        w.u64(a::IOGPU_UNK_56, 1);
        w.u32(a::UTILE_CONFIG, plan.utile_config);
        w.u64(a::PPP_MULTISAMPLECTL, p.ppp_multisamplectl);
        w.u64(a::TVB_LAYERMETA, addr(s.heapmeta, 0x200)?);
        w.u64(a::PREEMPT_BUF1, addr(s.preempt, 0)?);
        w.u64(a::PREEMPT_BUF2, addr(s.preempt, 0x540)?);
        w.u64(a::UNK_80, 1);
        w.u64(a::PREEMPT_BUF3, addr(s.preempt, 0x7c0)? | 0x4000000000000);
        w.u64(a::VDM_CTRL_STREAM_BASE, p.vdm_ctrl_stream_base);
        w.u64(a::USC_EXEC_BASE_TA, self.usc_base.canonical());
        w.u64(a::UNK_F8, 0x8c60);
        w.u32(a::HELPER_PROGRAM, p.vertex_helper.binary);
        w.u64(a::HELPER_ARG, p.vertex_helper.data);
        w.u32(a::UNK_118, 0x1c);
        out[o::TILING_PARAMS..o::TILING_PARAMS + layout::vertex_tiling_parameters::BYTES]
            .copy_from_slice(&plan.encode_tiling());
        W(&mut out[o::JOB_PARAMS2..]).u64(
            layout::vertex_job_parameters2::PREEMPT_BUF1,
            addr(s.preempt, 0)?,
        );
        encoder(&mut out[o::ENCODER_PARAMS..], p);
        meta(&mut out[o::META..], stage, self.flush_stamps)?;
        Ok(out)
    }
    fn encode_fragment(&self, plan: TilePlan) -> Result<[u8; FRAGMENT_COMMAND_BYTES]> {
        use layout::fragment_run_fragment as o;
        let p = &self.parameters;
        let s = self.scene;
        let stage = self.fragment;
        let mut out = [0; FRAGMENT_COMMAND_BYTES];
        let mut w = W(&mut out);
        w.u32(o::TAG, 1);
        w.u64(o::COUNTER, stage.counter);
        w.u32(o::VM_SLOT, self.vm.number() as u32);
        w.u64(o::MICROSEQUENCE, addr(stage.microsequence, 0)?);
        w.u32(o::MICROSEQUENCE_SIZE, FRAGMENT_MICROSEQUENCE_BYTES as u32);
        w.u64(o::NOTIFIER, addr(self.notifier, 0)?);
        w.u64(o::BUFFER, addr(s.info, 0)?);
        w.u64(o::SCENE, addr(s.scene, 0)?);
        w.u64(o::UNK_BUFFER_BUF, addr(s.kernel_buffer, 0)?);
        w.u64(o::TVB_TILEMAP, addr(s.tilemap, 0)?);
        w.u64(o::PPP_MULTISAMPLECTL, p.ppp_multisamplectl);
        w.u32(o::SAMPLES, p.samples as u32);
        w.u16(o::TILES_PER_MTILE_Y, plan.tiles_per_mtile_y as u16);
        w.u16(o::TILES_PER_MTILE_X, plan.tiles_per_mtile_x as u16);
        w.u32(o::ISP_MERGE_UPPER_X, p.isp_merge_upper_x);
        w.u32(o::ISP_MERGE_UPPER_Y, p.isp_merge_upper_y);
        w.u64(o::TILE_COUNT, plan.tiles as u64);
        w.u32(
            o::PROCESS_EMPTY_TILES,
            u32::from(p.flags & PROCESS_EMPTY_TILES != 0),
        );
        w.u32(o::NO_CLEAR_PIPELINE_TEXTURES, 1);
        w.u64(o::UNK_BUF_10, 1);
        out[o::CLIENT_SEQUENCE] = self.generation as u8;
        fragment_parameters1(
            &mut out[o::JOB_PARAMS1..o::JOB_PARAMS1 + layout::fragment_job_parameters1::BYTES],
            self,
            plan,
        )?;
        fragment_parameters2(
            &mut out[o::JOB_PARAMS2..o::JOB_PARAMS2 + layout::fragment_job_parameters2::BYTES],
            p,
            plan,
        );
        fragment_parameters3(
            &mut out[o::JOB_PARAMS3..o::JOB_PARAMS3 + layout::fragment_job_parameters3::BYTES],
            p,
            plan,
        );
        encoder(&mut out[o::ENCODER_PARAMS..], p);
        meta(&mut out[o::META..], stage, self.flush_stamps)?;
        Ok(out)
    }
}
fn aux(out: &mut [u8], p: &Parameters) {
    use layout::fragment_aux_f_b_info as o;
    let mut w = W(out);
    w.u32(o::ISP_CTL, 0xc000 | (p.flags & DBIAS_IS_INT));
    w.u32(o::WIDTH, p.width_px as u32);
    w.u32(o::HEIGHT, p.height_px as u32);
    w.u64(o::UNK3, 0x100000);
}
fn background(out: &mut [u8], p: Program) {
    use layout::fragment_background_program as o;
    let mut w = W(out);
    w.u64(o::RSRC_SPEC, p.rsrc_spec as u64);
    w.u64(o::ADDRESS, p.usc as u64);
}
fn eot(out: &mut [u8], p: Program) {
    use layout::fragment_eot_program as o;
    let mut w = W(out);
    w.u32(o::RSRC_SPEC, p.rsrc_spec);
    w.u32(o::ADDRESS, p.usc);
}
fn fragment_parameters1(out: &mut [u8], job: &Job<'_>, plan: TilePlan) -> Result<()> {
    use layout::fragment_job_parameters1 as o;
    let p = &job.parameters;
    let s = job.scene;
    let mut w = W(out);
    w.u32(o::UTILE_CONFIG, plan.utile_config);
    w.u64(o::PPP_MULTISAMPLECTL, p.ppp_multisamplectl);
    w.u64(o::ISP_SCISSOR_BASE, p.isp_scissor_base);
    w.u64(o::ISP_DBIAS_BASE, p.isp_dbias_base);
    w.u64(o::ISP_OCLQRY_BASE, p.isp_oclqry_base);
    w.u64(o::ISP_ZLS_PIXELS, p.isp_zls_pixels as u64);
    w.u64(o::ZLS_CTRL, p.zls_ctrl);
    w.u64(o::UNK_58_G14_0, 0x4040404);
    for (offset, value) in [
        (o::Z_LOAD, p.depth.base),
        (o::Z_STORE, p.depth.base),
        (o::S_LOAD, p.stencil.base),
        (o::S_STORE, p.stencil.base),
        (o::Z_LOAD_STRIDE, p.depth.stride as u64),
        (o::Z_STORE_STRIDE, p.depth.stride as u64),
        (o::S_LOAD_STRIDE, p.stencil.stride as u64),
        (o::S_STORE_STRIDE, p.stencil.stride as u64),
        (o::Z_LOAD_COMP, p.depth.comp_base),
        (o::Z_LOAD_COMP_STRIDE, p.depth.comp_stride as u64),
        (o::Z_STORE_COMP, p.depth.comp_base),
        (o::Z_STORE_COMP_STRIDE, p.depth.comp_stride as u64),
        (o::S_LOAD_COMP, p.stencil.comp_base),
        (o::S_LOAD_COMP_STRIDE, p.stencil.comp_stride as u64),
        (o::S_STORE_COMP, p.stencil.comp_base),
        (o::S_STORE_COMP_STRIDE, p.stencil.comp_stride as u64),
    ] {
        w.u64(offset, value);
    }
    w.u64(o::TVB_TILEMAP, addr(s.tilemap, 0)?);
    w.u64(o::TVB_LAYERMETA, addr(s.heapmeta, 0x200)?);
    w.u64(o::MTILE_STRIDE_DWORDS, (4 * plan.rgn_size as u64) << 24);
    w.u64(o::TVB_HEAPMETA, addr(s.heapmeta, 0)?);
    w.u64(o::TILE_CONFIG, plan.tile_config);
    w.u64(o::AUX_FB, addr(s.aux_fb, 0)?);
    w.u64(o::USC_EXEC_BASE_ISP, job.usc_base.canonical());
    w.u64(o::UNK_140, 0x8c60);
    w.u32(o::HELPER_PROGRAM, p.fragment_helper.binary);
    w.u64(o::HELPER_ARG, p.fragment_helper.data);
    w.u64(o::UNK_158, 0x1c);
    background(&mut out[o::BG..], p.bg);
    aux(&mut out[o::AUX_FB_INFO..], p);
    Ok(())
}
fn fragment_parameters2(out: &mut [u8], p: &Parameters, plan: TilePlan) {
    use layout::fragment_job_parameters2 as o;
    let mut w = W(out);
    w.u32(o::EOT_RSRC_SPEC, p.eot.rsrc_spec);
    w.u32(o::EOT_USC, p.eot.usc);
    w.u32(o::ISP_MERGE_UPPER_X, p.isp_merge_upper_x);
    w.u32(o::ISP_MERGE_UPPER_Y, p.isp_merge_upper_y);
    w.u16(o::UTILES_PER_MTILE_Y, plan.utiles_per_mtile_y as u16);
    w.u16(o::UTILES_PER_MTILE_X, plan.utiles_per_mtile_x as u16);
    w.u32(
        o::TILE_COUNTS,
        ((plan.tiles_y - 1) << 12) | (plan.tiles_x - 1),
    );
    w.u32(o::TIB_BLOCKS, plan.tib_blocks);
    w.u32(o::ISP_BGOBJDEPTH, p.isp_bgobjdepth);
    w.u32(o::ISP_BGOBJVALS, p.isp_bgobjvals);
    w.u32(o::UNK_3C, 1);
    w.u32(o::HELPER_CFG, p.fragment_helper.cfg);
}
fn fragment_parameters3(out: &mut [u8], p: &Parameters, plan: TilePlan) {
    use layout::fragment_job_parameters3 as o;
    let mut w = W(out);
    w.u64(o::ISP_DBIAS_BASE, p.isp_dbias_base);
    w.u64(o::ISP_SCISSOR_BASE, p.isp_scissor_base);
    w.u64(o::ISP_OCLQRY_BASE, p.isp_oclqry_base);
    w.u64(o::ZLS_CTRL, p.zls_ctrl);
    w.u64(o::UNK_290, 0x4040404);
    for (offset, value) in [
        (o::Z_LOAD, p.depth.base),
        (o::Z_PARTIAL_STRIDE, p.depth.stride as u64),
        (o::Z_PARTIAL_COMP_STRIDE, p.depth.comp_stride as u64),
        (o::Z_STORE, p.depth.base),
        (o::Z_PARTIAL, p.depth.base),
        (o::Z_PARTIAL_COMP, p.depth.comp_base),
        (o::S_LOAD, p.stencil.base),
        (o::S_PARTIAL_STRIDE, p.stencil.stride as u64),
        (o::S_PARTIAL_COMP_STRIDE, p.stencil.comp_stride as u64),
        (o::S_STORE, p.stencil.base),
        (o::S_PARTIAL, p.stencil.base),
        (o::S_PARTIAL_COMP, p.stencil.comp_base),
    ] {
        w.u64(offset, value);
    }
    w.u32(o::TIB_BLOCKS, plan.tib_blocks);
    w.u64(o::TILE_CONFIG, plan.tile_config);
    w.u32(o::ISP_BGOBJDEPTH, p.isp_bgobjdepth);
    w.u32(o::ISP_BGOBJVALS, p.isp_bgobjvals);
    w.u32(o::SAMPLE_SIZE, p.sample_size_b as u32);
    w.u64(o::ISP_ZLS_PIXELS, p.isp_zls_pixels as u64);
    background(&mut out[o::UNK_PARTIAL_BG..], p.partial_bg);
    background(&mut out[o::PARTIAL_BG..], p.partial_bg);
    aux(&mut out[o::AUX_FB_INFO..], p);
    eot(&mut out[o::UNK_PARTIAL_EOT..], p.partial_eot);
    eot(&mut out[o::PARTIAL_EOT..], p.partial_eot);
}
