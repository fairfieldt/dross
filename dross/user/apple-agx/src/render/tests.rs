// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
#[path = "fixture.rs"]
mod fixture;
use fixture::{parameters, r};
fn u64at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn u32at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
#[test]
fn tiling_handles_boundary_geometry_layers_msaa_and_depth_only() {
    let mut p = parameters(0);
    p.width_px = 1;
    p.height_px = 1;
    p.sample_size_b = 0;
    let t = TilePlan::new(&p).unwrap();
    assert_eq!(
        (
            t.tiles,
            t.min_tvb_blocks,
            t.tilemap_bytes,
            t.tpc_allocation_bytes,
            t.tib_blocks
        ),
        (1, 8, 0x500, 0x4000, 0)
    );
    p.width_px = 16384;
    p.height_px = 16384;
    p.layers = 2048;
    p.samples = 4;
    p.utile_width_px = 16;
    p.utile_height_px = 16;
    let t = TilePlan::new(&p).unwrap();
    assert_eq!(t.tpc_bytes, 1 << 34);
    assert_eq!(t.min_tvb_blocks, 2048);
    assert_eq!(t.heapmeta_bytes, 0x300);
    p.width_px = 0;
    assert_eq!(TilePlan::new(&p), Err(RenderError::Dimensions));
    p.width_px = 1;
    p.layers = 0;
    assert_eq!(TilePlan::new(&p), Err(RenderError::Layers));
    p.layers = 1;
    p.samples = 8;
    assert_eq!(TilePlan::new(&p), Err(RenderError::SampleCount));
}
#[test]
fn unsupported_flags_and_unqualified_payload_extents_are_explicit() {
    assert_eq!(
        Parameters::decode_qualified_mesa(&[0; 239]),
        Err(RenderError::Length)
    );
    let mut p = parameters(0);
    p.flags = 8;
    assert_eq!(p.validate(), Err(RenderError::Flags(8)));
    p.flags = DBIAS_IS_INT;
    assert!(p.validate().is_ok());
    p.depth.base = 1 << 39;
    assert_eq!(p.validate(), Err(RenderError::Address));
}
#[test]
fn tvb_lists_require_32k_alignment_and_validate_before_mutation() {
    let c = TvbCapacity::new(2, 1).unwrap();
    let blocks = [
        r(0x1500000000, TVB_BLOCK_BYTES),
        r(0x1500040000, TVB_BLOCK_BYTES),
    ];
    let mut pages = [0x55; 32];
    let mut list = [0x66; 16];
    c.encode_fresh_lists(&blocks, &mut pages, &mut list)
        .unwrap();
    assert_eq!(u32at(&pages, 0), (0x1500000000u64 >> 15) as u32);
    assert_eq!(u32at(&pages, 12), u32at(&pages, 0) + 3);
    assert_eq!(u32at(&list, 8), (0x1500040000u64 >> 15) as u32);
    assert_eq!(u32at(&list, 12), 0);
    let old_pages = pages;
    let old_list = list;
    let bad = [r(0x1500004000, TVB_BLOCK_BYTES)];
    assert!(c.encode_fresh_lists(&bad, &mut pages, &mut list).is_err());
    assert_eq!(pages, old_pages);
    assert_eq!(list, old_list);
    let mut suffix_pages = [0; 16];
    let mut suffix_list = [0; 8];
    c.encode_append(1, &blocks[1..], &mut suffix_pages, &mut suffix_list)
        .unwrap();
    assert_eq!(suffix_pages, pages[16..]);
    assert_eq!(suffix_list, list[8..]);
    assert!(TvbCapacity::new(u32::MAX, 0).is_err());
    assert!(BufferSlot::new(127).is_err());
}
#[test]
fn real_helper_depth_sampler_and_compression_fields_survive_encoding() {
    let attachments = fixture::attachments();
    let j = fixture::job(1, &attachments);
    let e = j.encode().unwrap();
    use layout::{
        fragment_job_parameters1 as b, fragment_run_fragment as f, vertex_job_parameters1 as a,
        vertex_run_vertex as v,
    };
    assert_eq!(
        u64at(&e.vertex, v::JOB_PARAMS1 + a::HELPER_ARG),
        j.parameters.vertex_helper.data
    );
    assert_eq!(
        u64at(&e.fragment, f::JOB_PARAMS1 + b::HELPER_ARG),
        j.parameters.fragment_helper.data
    );
    assert_eq!(
        u64at(&e.fragment, f::JOB_PARAMS1 + b::Z_STORE_COMP),
        j.parameters.depth.comp_base
    );
    assert_eq!(
        u64at(&e.fragment, f::JOB_PARAMS1 + b::S_STORE_COMP_STRIDE),
        j.parameters.stencil.comp_stride as u64
    );
    assert_eq!(
        u64at(
            &e.vertex,
            v::ENCODER_PARAMS + layout::job_encoder_params::SAMPLER_ARRAY
        ),
        j.parameters.sampler_heap
    );
    assert_eq!(
        u64at(&e.vertex, v::JOB_PARAMS1 + a::TVB_HEAPMETA),
        j.scene.heapmeta.address().raw() | 1 << 63
    );
}
#[test]
fn requested_timestamps_cannot_be_silently_dropped_or_rebound() {
    let attachments = fixture::attachments();
    let mut j = fixture::job(1, &attachments);
    j.vertex_timestamps[0] = None;
    assert_eq!(j.encode(), Err(RenderError::Timestamp));
    j.vertex_timestamps[0] = Some(TimestampObject {
        handle: 8,
        firmware_mapping: r(0xffffffae10000000, 0x100),
    });
    assert_eq!(j.encode(), Err(RenderError::Timestamp));
    j.vertex_timestamps[0] = Some(TimestampObject {
        handle: 7,
        firmware_mapping: r(0xffffffa800100000, 0x100),
    });
    assert_eq!(j.encode(), Err(RenderError::Timestamp));
    j.vertex_timestamps[0] = Some(TimestampObject {
        handle: 7,
        firmware_mapping: r(0xffffffae10000000, 0x100),
    });
    j.parameters.ts_vtx.start.offset = 0xfc;
    assert_eq!(j.encode(), Err(RenderError::Timestamp));
}
#[test]
fn missing_owner_backing_and_overlap_are_refused() {
    let attachments = fixture::attachments();
    let mut j = fixture::job(0, &attachments);
    j.scene.tpc = r(0x1700000000, 1);
    assert!(j.encode().is_err());
    j = fixture::job(0, &attachments);
    j.fragment.command = r(
        j.vertex.command.address().canonical(),
        FRAGMENT_COMMAND_BYTES as u64,
    );
    assert!(j.encode().is_err());
    j = fixture::job(0, &attachments);
    j.scene.blocks = 0;
    assert_eq!(j.encode(), Err(RenderError::Capacity));
}
#[test]
fn microsequences_use_separate_stamps_bounded_self_pointers_and_backward_restart() {
    let attachments = fixture::attachments();
    let j = fixture::job(0, &attachments);
    let e = j.encode().unwrap();
    use layout::{
        microseq_finalize_fragment as ff, microseq_finalize_vertex as vf,
        microseq_start_fragment as f, microseq_start_vertex as v,
    };
    assert_eq!(
        u64at(&e.vertex_microsequence, v::STATS),
        j.vertex.stats.address().canonical() + 4
    );
    assert_eq!(
        u64at(&e.fragment_microsequence, f::STATS),
        j.fragment.stats.address().canonical() + 8
    );
    assert_eq!(
        u32at(&e.vertex_microsequence, 0x208 + vf::RESTART_BRANCH_OFFSET) as i32,
        -0x208
    );
    assert_eq!(
        u32at(&e.fragment_microsequence, 0x228 + ff::RESTART_BRANCH_OFFSET) as i32,
        -0x228
    );
    assert_eq!(
        u64at(&e.fragment_barrier, layout::workqueue_barrier::WAIT_STAMP),
        j.vertex.firmware_stamp.address().canonical()
    );
    assert_eq!(
        u32at(&e.fragment_barrier, layout::workqueue_barrier::STAMP_SELF),
        j.fragment.target.raw()
    );
}
