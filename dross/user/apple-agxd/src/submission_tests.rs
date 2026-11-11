// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
const USC: u64 = 0x1100000000;
const DATA: u64 = 0x1500000000;
const G: u64 = wire::GRANULE;
fn map(address: u64, bytes: u64, flags: u32) -> Mapping {
    Mapping {
        bo: Id::from_raw(1),
        address,
        bytes,
        offset: 0,
        flags,
    }
}
fn maps() -> [Mapping; 2] {
    [map(DATA, 0x100000, READ | WRITE), map(USC, 0x100000, READ)]
}
fn w(bytes: &mut [u8], at: usize, v: u32) {
    bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn d(bytes: &mut [u8], at: usize, v: u64) {
    bytes[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
fn record(out: &mut Vec<u8>, kind: u16, body: &[u8], r: u16, c: u16) {
    for v in [kind, body.len() as u16, r, c] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(body);
}
fn compute_bytes() -> [u8; 64] {
    let mut b = [0; 64];
    d(&mut b, 8, DATA);
    d(&mut b, 16, DATA + 44);
    b
}
fn one_compute(p: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    record(&mut b, 1, p, u16::MAX, u16::MAX);
    b
}
fn render_bytes() -> [u8; 240] {
    let mut b = [0; 240];
    d(&mut b, 8, DATA);
    for (at, v) in [(148, 640u16), (150, 480), (152, 1)] {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    b[156..160].copy_from_slice(&[32, 32, 1, 4]);
    b
}
fn one_render(p: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    record(&mut b, 0, p, u16::MAX, u16::MAX);
    b
}
fn attachment(address: u64, bytes: u64) -> [u8; 24] {
    let mut b = [0; 24];
    d(&mut b, 0, address);
    d(&mut b, 8, bytes);
    b
}

#[test]
fn actual_c_qualified_records_preserve_all_fields_stage_lists_timestamps_and_barriers() {
    let mut bytes = std::fs::read(env!("AGX_SUBMISSION_FIXTURE")).unwrap();
    let mut source = maps();
    let plan = Plan::prepare(&bytes, &source, USC).ok().unwrap();
    assert_eq!(plan.usc_base(), USC);
    assert_eq!(plan.commands().len(), 6);
    let saved = plan.commands().to_vec();
    assert_eq!(
        saved.iter().map(Command::record).collect::<Vec<_>>(),
        [3, 4, 5, 7, 8, 10]
    );
    assert_eq!(
        saved.iter().map(Command::index).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6]
    );
    assert_eq!(
        saved.iter().map(Command::stage_index).collect::<Vec<_>>(),
        [1, 1, 2, 3, 2, 3]
    );
    assert_eq!(
        saved.iter().map(Command::barriers).collect::<Vec<_>>(),
        [
            Barriers {
                render: 0,
                compute: 0
            },
            Barriers {
                render: 1,
                compute: 0
            },
            Barriers {
                render: 1,
                compute: 1
            },
            Barriers {
                render: u16::MAX,
                compute: 1
            },
            Barriers {
                render: 3,
                compute: 1
            },
            Barriers {
                render: 3,
                compute: 2
            }
        ]
    );
    let Operation::Render {
        parameters: p,
        vertex,
        fragment,
        timestamps,
    } = *saved[0].operation()
    else {
        panic!()
    };
    assert_eq!(
        p,
        render::Parameters {
            flags: render::FLAGS_SUPPORTED,
            isp_zls_pixels: 0x400040,
            vdm_ctrl_stream_base: DATA,
            vertex_helper: render::Helper {
                binary: 0x10001,
                cfg: 0x40,
                data: 0x123456789abcdef0
            },
            fragment_helper: render::Helper {
                binary: 0x20001,
                cfg: 0x80,
                data: 0xfedcba9876543210
            },
            isp_scissor_base: DATA + 0x40000,
            isp_dbias_base: DATA + 0x50000,
            isp_oclqry_base: DATA + 0x60000,
            depth: render::Zls {
                base: DATA + 0x10000,
                comp_base: DATA + 0x20000,
                stride: 0x123400,
                comp_stride: 0x5678
            },
            stencil: render::Zls {
                base: DATA + 0x30000,
                comp_base: DATA + 0x70000,
                stride: 0x456700,
                comp_stride: 0x9876
            },
            zls_ctrl: 0x1122334455667788,
            ppp_multisamplectl: 0x8877665544332211,
            sampler_heap: DATA + 0x80000,
            ppp_ctrl: 0x10203040,
            width_px: 1367,
            height_px: 769,
            layers: 6,
            sampler_count: 8,
            utile_width_px: 16,
            utile_height_px: 16,
            samples: 4,
            sample_size_b: 16,
            isp_merge_upper_x: 0x3f800000,
            isp_merge_upper_y: 0x40000000,
            bg: render::Program {
                usc: 0x18004,
                rsrc_spec: 0x12345
            },
            eot: render::Program {
                usc: 0x20008,
                rsrc_spec: 0x23456
            },
            partial_bg: render::Program {
                usc: 0x24004,
                rsrc_spec: 0x34567
            },
            partial_eot: render::Program {
                usc: 0x28008,
                rsrc_spec: 0x45678
            },
            isp_bgobjdepth: 0x3f000000,
            isp_bgobjvals: 0x789abcde,
            ts_vtx: render::TimestampBindings {
                start: render::TimestampBinding {
                    handle: 7,
                    offset: 0
                },
                end: render::TimestampBinding {
                    handle: 8,
                    offset: 8
                }
            },
            ts_frag: render::TimestampBindings {
                start: render::TimestampBinding {
                    handle: 9,
                    offset: 16
                },
                end: render::TimestampBinding {
                    handle: 10,
                    offset: 24
                }
            },
        }
    );
    assert_eq!(
        vertex.as_slice(),
        [Attachment {
            address: DATA + 0x90000,
            bytes: 65537
        }]
    );
    assert_eq!(
        fragment.as_slice(),
        [Attachment {
            address: DATA + 0xb0000,
            bytes: 16384
        }]
    );
    assert_eq!(timestamps[0].start.object, Some(Id::from_raw(7)));
    assert_eq!(timestamps[1].end.offset, 24);
    assert_eq!(saved[0].operation(), saved[2].operation());
    let Operation::Render {
        vertex: cleared,
        fragment: kept,
        ..
    } = saved[3].operation()
    else {
        panic!()
    };
    assert!(cleared.as_slice().is_empty());
    assert_eq!(kept, &fragment);
    let Operation::Compute {
        parameters: p,
        attachments,
        timestamps,
    } = *saved[1].operation()
    else {
        panic!()
    };
    assert_eq!(
        p,
        compute::Parameters {
            sampler_count: 7,
            cdm_base: DATA + 0x4000,
            cdm_end: DATA + 0x402c,
            sampler_heap: DATA + 0x80000,
            helper: render::Helper {
                binary: 0x30001,
                cfg: 0x10040,
                data: 0xfedcba9876543210
            },
            timestamps: render::TimestampBindings {
                start: render::TimestampBinding {
                    handle: 11,
                    offset: 32
                },
                end: render::TimestampBinding {
                    handle: 12,
                    offset: 40
                }
            }
        }
    );
    assert_eq!(timestamps.start.object, Some(Id::from_raw(11)));
    assert_eq!(timestamps.end.offset, 40);
    assert_eq!(
        attachments.as_slice(),
        [Attachment {
            address: DATA + 0xc0000,
            bytes: 128
        }]
    );
    assert_eq!(saved[1].operation(), saved[4].operation());
    let Operation::Compute {
        parameters: p,
        attachments,
        timestamps,
    } = saved[5].operation()
    else {
        panic!()
    };
    assert_eq!(p.helper.data, 0x8877665544332211);
    assert_eq!(p.helper.cfg, 0xdeadbeef);
    assert_eq!(
        timestamps.end,
        Timestamp {
            object: None,
            offset: 1234
        }
    );
    assert_eq!(
        attachments.as_slice(),
        [Attachment {
            address: DATA + 0xd0000,
            bytes: 16
        }]
    );
    assert_eq!(
        (
            attachments.as_slice()[0].address(),
            attachments.as_slice()[0].bytes()
        ),
        (DATA + 0xd0000, 16)
    );
    bytes.fill(0xff);
    source[0].flags = 0;
    source[1].address = 0;
    assert_eq!((source[0].flags, source[1].address), (0, 0));
    assert_eq!(plan.commands(), saved); // No source byte/map alias retained.
}
#[test]
fn exact_hardware_sizes_flags_and_structural_barriers_are_refused_before_a_plan() {
    let p = compute_bytes();
    let r = render_bytes();
    for size in [0, 1, 63, 65, 128] {
        let mut b = p.to_vec();
        b.resize(size, 0);
        assert!(Plan::prepare(&one_compute(&b), &maps(), USC).is_err());
    }
    for size in [0, 239, 241, 256] {
        let mut b = r.to_vec();
        b.resize(size, 0);
        assert!(Plan::prepare(&one_render(&b), &maps(), USC).is_err());
    }
    let mut bad = p;
    w(&mut bad, 0, 1);
    assert_eq!(
        Plan::prepare(&one_compute(&bad), &maps(), USC).err(),
        Some(Error::Compute(compute::ParameterError::Flags))
    );
    let mut bad = r;
    w(&mut bad, 0, 8);
    assert!(matches!(
        Plan::prepare(&one_render(&bad), &maps(), USC).err(),
        Some(Error::Render(render::RenderError::Flags(8)))
    ));
    let mut b = one_compute(&p);
    b[4..6].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        Plan::prepare(&b, &maps(), USC).err(),
        Some(Error::Wire(wire::Error::Malformed))
    );
    b = one_compute(&p);
    b[6..8].copy_from_slice(&1u16.to_le_bytes());
    assert!(Plan::prepare(&b, &maps(), USC).is_err());
}
#[test]
fn complete_cdm_span_walks_unsorted_adjacent_maps_but_never_a_hole_or_wrong_rights() {
    let mut p = compute_bytes();
    d(&mut p, 8, DATA + G - 4);
    d(&mut p, 16, DATA + G + 8);
    let b = one_compute(&p);
    let mut vm = [map(DATA + G, G, READ), map(DATA, G, READ)];
    assert!(Plan::prepare(&b, &vm, USC).is_ok());
    assert_eq!(Plan::prepare(&b, &vm[..1], USC).err(), Some(Error::Address));
    vm[0].flags = WRITE;
    assert_eq!(Plan::prepare(&b, &vm, USC).err(), Some(Error::Permission));
    vm[0] = map(DATA + 2 * G, G, READ);
    assert_eq!(Plan::prepare(&b, &vm, USC).err(), Some(Error::Address));
    d(&mut p, 16, DATA + G);
    assert!(Plan::prepare(&one_compute(&p), &vm, USC).is_ok()); // End is exclusive.
}
#[test]
fn single_page_virtual_coverage_does_not_require_linear_source_bo_extent() {
    let mut p = compute_bytes();
    d(&mut p, 8, DATA + G - 4);
    d(&mut p, 16, DATA + 2 * G + 4);
    let mut vm = [map(DATA, 4 * G, READ | SINGLE_PAGE)];
    vm[0].offset = (u64::MAX & !(G - 1)) - G;
    assert!(Plan::prepare(&one_compute(&p), &vm, USC).is_ok());
    vm[0].flags = READ;
    assert_eq!(
        Plan::prepare(&one_compute(&p), &vm, USC).err(),
        Some(Error::Mapping)
    );
}
#[test]
fn sampler_heap_uses_actual_eight_byte_entries_and_checks_the_last_byte() {
    let mut p = compute_bytes();
    w(&mut p, 4, 2);
    d(&mut p, 24, DATA + G - 8);
    let mut vm = [map(DATA, G, READ), map(DATA + G, G, READ)];
    assert!(Plan::prepare(&one_compute(&p), &vm, USC).is_ok());
    assert_eq!(
        Plan::prepare(&one_compute(&p), &vm[..1], USC).err(),
        Some(Error::Address)
    );
    w(&mut p, 4, 1);
    assert!(Plan::prepare(&one_compute(&p), &vm[..1], USC).is_ok());
    vm[0].flags = WRITE;
    assert_eq!(
        Plan::prepare(&one_compute(&p), &vm, USC).err(),
        Some(Error::Permission)
    );
}
#[test]
fn stage_attachment_updates_are_bounded_exact_write_spans_and_mbz_not_dropped() {
    let a = attachment(DATA + G - 1, 2);
    let mut b = Vec::new();
    record(&mut b, 4, &a, u16::MAX, u16::MAX);
    record(&mut b, 1, &compute_bytes(), u16::MAX, u16::MAX);
    assert!(Plan::prepare(&b, &[map(DATA, 2 * G, READ | WRITE)], USC).is_ok());
    assert_eq!(
        Plan::prepare(&b, &[map(DATA, G, READ | WRITE)], USC).err(),
        Some(Error::Address)
    );
    assert_eq!(
        Plan::prepare(&b, &[map(DATA, 2 * G, READ)], USC).err(),
        Some(Error::Permission)
    );
    for at in [8 + 16, 8 + 20] {
        let mut bad = b.clone();
        bad[at] = 1;
        assert!(Plan::prepare(&bad, &maps(), USC).is_err());
    }
    let mut bad = b.clone();
    bad[4..6].copy_from_slice(&0u16.to_le_bytes());
    assert!(Plan::prepare(&bad, &maps(), USC).is_err());
    for n in [16, 17] {
        let mut b = Vec::new();
        record(&mut b, 4, &a.repeat(n), u16::MAX, u16::MAX);
        record(&mut b, 1, &compute_bytes(), u16::MAX, u16::MAX);
        assert_eq!(Plan::prepare(&b, &maps(), USC).is_ok(), n == 16);
    }
    for a in [
        attachment(DATA, 0),
        attachment(0, 1),
        attachment(DATA, u64::MAX),
    ] {
        let mut b = Vec::new();
        record(&mut b, 2, &a, u16::MAX, u16::MAX);
        record(&mut b, 1, &compute_bytes(), u16::MAX, u16::MAX);
        assert!(Plan::prepare(&b, &maps(), USC).is_err());
    }
}
#[test]
fn optional_direct_render_pointers_require_their_real_read_or_write_access() {
    for (at, required) in [
        (48, READ),
        (56, READ),
        (64, WRITE),
        (72, READ | WRITE),
        (80, READ | WRITE),
        (96, READ | WRITE),
        (104, READ | WRITE),
    ] {
        let mut r = render_bytes();
        d(&mut r, at, DATA + G);
        assert!(
            Plan::prepare(
                &one_render(&r),
                &[map(DATA, G, READ), map(DATA + G, G, required)],
                USC
            )
            .is_ok()
        );
        assert!(Plan::prepare(&one_render(&r), &[map(DATA, G, READ)], USC).is_err());
        let wrong = if required == READ { WRITE } else { READ };
        assert_eq!(
            Plan::prepare(
                &one_render(&r),
                &[map(DATA, G, READ), map(DATA + G, G, wrong)],
                USC
            )
            .err(),
            Some(Error::Permission)
        );
    }
}
#[test]
fn tagged_usc_pointers_use_this_queue_base_while_opaque_helpers_and_ids_are_preserved() {
    let mut p = compute_bytes();
    w(&mut p, 32, 0x4001);
    w(&mut p, 36, 0xdeadbeef);
    d(&mut p, 40, u64::MAX);
    w(&mut p, 48, 0xffffffff);
    w(&mut p, 52, u32::MAX);
    let vm = [map(DATA, G, READ), map(USC + G, G, READ)];
    let plan = Plan::prepare(&one_compute(&p), &vm, USC).ok().unwrap();
    let Operation::Compute {
        parameters,
        timestamps,
        ..
    } = plan.commands()[0].operation()
    else {
        panic!()
    };
    assert_eq!(parameters.helper.data, u64::MAX);
    assert_eq!(parameters.helper.cfg, 0xdeadbeef);
    assert_eq!(
        timestamps.start,
        Timestamp {
            object: Some(Id::from_raw(u32::MAX)),
            offset: u32::MAX
        }
    );
    assert_eq!(
        Plan::prepare(&one_compute(&p), &vm, USC + G).err(),
        Some(Error::Address)
    );
    let mut r = render_bytes();
    w(&mut r, 168, 0x4004);
    w(&mut r, 176, 0x4008);
    assert!(Plan::prepare(&one_render(&r), &vm, USC).is_ok());
    assert!(Plan::prepare(&one_render(&r), &vm[..1], USC).is_err());
}
#[test]
fn mapping_snapshot_rejects_overlap_unknown_flags_overflow_and_foreign_address_sets() {
    let b = one_compute(&compute_bytes());
    for vm in [
        alloc::vec![map(DATA, G, READ), map(DATA, G, READ)],
        alloc::vec![map(DATA, G, READ | 1)],
        alloc::vec![map(DATA + 1, G, READ)],
        alloc::vec![map(HALF_SIZE - G, 2 * G, READ)],
        alloc::vec![map(DATA + G, G, READ)],
    ] {
        assert!(Plan::prepare(&b, &vm, USC).is_err());
    }
    for base in [0, USC + 1, HALF_SIZE - (1 << 32) + G, u64::MAX] {
        assert!(Plan::prepare(&b, &maps(), base).is_err());
    }
    let many = alloc::vec![map(DATA,G,READ);wire::MAX_ARRAY+1];
    assert_eq!(Plan::prepare(&b, &many, USC).err(), Some(Error::Mapping));
}
#[test]
fn command_limit_and_bounded_arbitrary_records_never_publish_or_panic() {
    for n in [64, 65] {
        let b = one_compute(&compute_bytes()).repeat(n);
        assert_eq!(Plan::prepare(&b, &maps(), USC).is_ok(), n == 64);
    }
    let mut seed = 9u64;
    for n in 0..2048 {
        let mut b = alloc::vec![0;n];
        for v in &mut b {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = (seed >> 32) as u8;
        }
        let _ = Plan::prepare(&b, &maps(), USC);
    }
}
