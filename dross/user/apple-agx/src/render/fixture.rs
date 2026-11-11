// SPDX-License-Identifier: GPL-2.0-or-later
//! Shared offline fixture. No backing allocation or hardware admission.
use crate::{
    bootstrap::Region,
    event::{Slot, StampValue},
    render::*,
    uat::{ContextId, GpuVa},
};
pub fn r(address: u64, size: u64) -> Region {
    Region::new(GpuVa::new(address).unwrap(), size).unwrap()
}
pub fn parameters(case: usize) -> Parameters {
    let many = case != 0;
    Parameters {
        flags: if many { FLAGS_SUPPORTED } else { 0 },
        isp_zls_pixels: 0x400040,
        vdm_ctrl_stream_base: 0x1500000000,
        vertex_helper: Helper {
            binary: if many { 0x10001 } else { 0 },
            cfg: if many { 0x40 } else { 0 },
            data: if many { 0x123456789abcdef0 } else { 0 },
        },
        fragment_helper: Helper {
            binary: if many { 0x20001 } else { 0 },
            cfg: if many { 0x80 } else { 0 },
            data: if many { 0xfedcba9876543210 } else { 0 },
        },
        isp_scissor_base: 0x1500040000,
        isp_dbias_base: 0x1500050000,
        isp_oclqry_base: 0x1500060000,
        depth: if many {
            Zls {
                base: 0x1510000000,
                comp_base: 0x1511000000,
                stride: 0x123400,
                comp_stride: 0x5678,
            }
        } else {
            Zls::default()
        },
        stencil: if many {
            Zls {
                base: 0x1520000000,
                comp_base: 0x1521000000,
                stride: 0x456700,
                comp_stride: 0x9876,
            }
        } else {
            Zls::default()
        },
        zls_ctrl: if many { 0x1122334455667788 } else { 0 },
        ppp_multisamplectl: 0x8877665544332211,
        sampler_heap: if many { 0x1500080000 } else { 0 },
        ppp_ctrl: 0x10203040,
        width_px: if many { 1367 } else { 640 },
        height_px: if many { 769 } else { 480 },
        layers: if many { 6 } else { 1 },
        sampler_count: if many { 8 } else { 0 },
        utile_width_px: if many { 16 } else { 32 },
        utile_height_px: if many { 16 } else { 32 },
        samples: if many { 4 } else { 1 },
        sample_size_b: if many { 16 } else { 4 },
        isp_merge_upper_x: 0x3f800000,
        isp_merge_upper_y: 0x40000000,
        bg: Program {
            usc: 0x18004,
            rsrc_spec: 0x12345,
        },
        eot: Program {
            usc: 0x20008,
            rsrc_spec: 0x23456,
        },
        partial_bg: Program {
            usc: 0x24004,
            rsrc_spec: 0x34567,
        },
        partial_eot: Program {
            usc: 0x28008,
            rsrc_spec: 0x45678,
        },
        isp_bgobjdepth: 0x3f000000,
        isp_bgobjvals: 0x789abcde,
        ts_vtx: if many {
            TimestampBindings {
                start: TimestampBinding {
                    handle: 7,
                    offset: 0,
                },
                end: TimestampBinding {
                    handle: 8,
                    offset: 8,
                },
            }
        } else {
            TimestampBindings::default()
        },
        ts_frag: if many {
            TimestampBindings {
                start: TimestampBinding {
                    handle: 9,
                    offset: 16,
                },
                end: TimestampBinding {
                    handle: 10,
                    offset: 24,
                },
            }
        } else {
            TimestampBindings::default()
        },
    }
}
pub fn attachments() -> [Region; 2] {
    [r(0x1800000000, 65537), r(0x1800020000, 16384)]
}
pub fn job(case: usize, attachments: &[Region]) -> Job<'_> {
    let parameters = parameters(case);
    let plan = TilePlan::new(&parameters).unwrap();
    let vslot = Slot::new(if case == 0 { 3 } else { 127 }).unwrap();
    let fslot = Slot::new(if case == 0 { 5 } else { 126 }).unwrap();
    let stage = |fragment: bool| Stage {
        command: r(
            if fragment {
                0xffffffa600008000
            } else {
                0xffffffa600004000
            },
            if fragment {
                FRAGMENT_COMMAND_BYTES
            } else {
                VERTEX_COMMAND_BYTES
            } as u64,
        ),
        microsequence: r(
            if fragment {
                0xffffffa000014000
            } else {
                0xffffffa000004000
            },
            if fragment {
                FRAGMENT_MICROSEQUENCE_BYTES
            } else {
                VERTEX_MICROSEQUENCE_BYTES
            } as u64,
        ),
        queue: r(
            if fragment {
                0xffffffa000010000
            } else {
                0xffffffa00000c000
            },
            0xb8,
        ),
        stats: r(
            if fragment {
                0xffffffa000028000
            } else {
                0xffffffa000020000
            },
            if fragment { 0x1124 } else { 0x3004 },
        ),
        shared_stamp: r(
            if fragment {
                0xffffffa800008000
            } else {
                0xffffffa800004000
            },
            4,
        ),
        firmware_stamp: r(
            if fragment {
                0xffffffa00001c000
            } else {
                0xffffffa000018000
            },
            4,
        ),
        event: if fragment { fslot } else { vslot },
        target: StampValue::from_raw(if fragment {
            fslot.initial_stamp().next().raw()
        } else {
            vslot.initial_stamp().next().raw()
        }),
        event_sequence: if case == 0 {
            if fragment { 9 } else { 7 }
        } else {
            if fragment {
                0xfedcba9876543210
            } else {
                0x1122334455667788
            }
        },
        counter: if fragment { 1 } else { 2 },
        attachments: if fragment {
            attachments
        } else {
            &attachments[..1]
        },
    };
    let object = |index: u32| {
        if case == 0 {
            None
        } else {
            Some(TimestampObject {
                handle: 7 + index,
                firmware_mapping: r(0xffffffae10000000 + index as u64 * 0x4000, 0x100),
            })
        }
    };
    Job {
        parameters,
        vm: ContextId::new(if case == 0 { 1 } else { 63 }).unwrap(),
        notifier: r(0xffffffa000008000, 0xb0),
        usc_base: GpuVa::new(0x1100000000).unwrap(),
        vdm: r(0x1500000000, 0x100),
        scene: SceneResources {
            info: r(0xffffffa000040000, TVB_INFO_BYTES as u64),
            scene: r(0xffffffa800040000, SCENE_RECORD_BYTES as u64),
            kernel_buffer: r(0xffffffa800044000, 0x40),
            tilemap: r(0x1600040000, plan.tilemap_bytes),
            heapmeta: r(0x1600000000, plan.heapmeta_bytes as u64),
            tpc: r(0x1700000000, plan.tpc_allocation_bytes),
            preempt: r(0x1600010000, RENDER_PREEMPT_BYTES as u64),
            aux_fb: r(0x1600020000, AUX_FB_BYTES as u64),
            slot: BufferSlot::new(if case == 0 { 0 } else { 126 }).unwrap(),
            blocks: plan.min_tvb_blocks,
        },
        vertex: stage(false),
        fragment: stage(true),
        generation: 0x11223344,
        timestamps: r(0xffffffa80000c000, 32),
        vertex_timestamps: [object(0), object(1)],
        fragment_timestamps: [object(2), object(3)],
        flush_stamps: true,
    }
}
