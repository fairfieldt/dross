// SPDX-License-Identifier: GPL-2.0-or-later
// Offline vectors from actual-C UAPI input; no device or mappings are created.
pub use apple_agx::{bootstrap, event, render, uat};
#[path = "../src/render/fixture.rs"]
mod fixture;
use render::*;
fn emit(kind: &str, case: usize, bytes: &[u8]) {
    print!("{kind}\t{case}\t");
    for byte in bytes {
        print!("{byte:02x}");
    }
    println!();
}
fn main() {
    let input = std::fs::read(std::env::args_os().nth(1).expect("actual-C fixture path")).unwrap();
    assert_eq!(input.len(), 480);
    let attachments = fixture::attachments();
    for case in 0..2 {
        let params =
            Parameters::decode_qualified_mesa(&input[case * 240..(case + 1) * 240]).unwrap();
        assert_eq!(params, fixture::parameters(case));
        emit("mesa", case, &input[case * 240..(case + 1) * 240]);
        let mut job = fixture::job(case, &attachments);
        job.parameters = params;
        let plan = TilePlan::new(&params).unwrap();
        emit("tiling", case, &plan.encode_tiling());
        let encoded = job.encode().unwrap();
        emit("vertex", case, &encoded.vertex);
        emit("fragment", case, &encoded.fragment);
        emit("vertex-ms", case, &encoded.vertex_microsequence);
        emit("fragment-ms", case, &encoded.fragment_microsequence);
        emit("barrier", case, &encoded.fragment_barrier);
        emit(
            "submission-barrier",
            case,
            &Barrier {
                wait_stamp: job.vertex.firmware_stamp,
                wait_value: job.vertex.target,
                wait_slot: job.vertex.event,
                self_stamp: job.fragment.target,
                kind: BarrierKind::SubmissionDependency,
            }
            .encode()
            .unwrap(),
        );
        let cap = TvbCapacity::new(16, 5).unwrap();
        emit("block-control", case, &block_control(plan.min_tvb_blocks));
        emit("buffer-stats", case, &buffer_stats());
        emit(
            "tvb-info",
            case,
            &TvbInfo {
                capacity: cap,
                initial_blocks: plan.min_tvb_blocks,
                page_list: fixture::r(0x1900000000, 256),
                block_list: fixture::r(0x1900008000, 128),
                block_control: fixture::r(0xffffffa800050000, 64),
                counter: fixture::r(0xffffffa800054000, 64),
            }
            .encode()
            .unwrap(),
        );
        emit(
            "scene",
            case,
            &scene(
                fixture::r(0x1900010000, 128),
                fixture::r(0xffffffa800058000, 64),
            )
            .unwrap(),
        );
        emit(
            "init-buffer",
            case,
            &InitBuffer {
                vm: job.vm,
                slot: job.scene.slot,
                blocks: plan.min_tvb_blocks,
                info: job.scene.info,
                stamp: job.vertex.target,
            }
            .encode()
            .unwrap(),
        );
        emit(
            "grow-ack",
            case,
            &GrowAck {
                vm: job.vm,
                slot: job.scene.slot,
                counter: 19,
                halt_count: 0x1122334455667788,
            }
            .encode()
            .unwrap(),
        );
    }
}
