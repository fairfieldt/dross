use apple_agx_service::wire::*;

fn compute() -> Vec<u8> {
    // Short hardware payloads are allowed by the pinned extensible UAPI.
    vec![1, 0, 0, 0, 255, 255, 255, 255]
}
#[test]
fn all_mesa_request_shapes_round_trip_without_cpu_pointers() {
    let point = Point {
        handle: 7,
        value: 3,
    };
    let requests = vec![
        Request::Hello,
        Request::GetCap { capability: 0x13 },
        Request::GetParams { size: 600 },
        Request::GetTime,
        Request::VmCreate {
            kernel_start: 1 << 38,
            kernel_end: 1 << 39,
        },
        Request::VmDestroy { vm: 1 },
        Request::VmBind {
            vm: 1,
            binds: vec![Bind {
                flags: 6,
                bo: 2,
                offset: 0,
                bytes: GRANULE,
                address: 1 << 33,
            }],
        },
        Request::BoCreate {
            size: 256 << 20,
            flags: 3,
            vm: 1,
        },
        Request::BoMap { bo: 2 },
        Request::BoClose { bo: 2 },
        Request::ObjectBind {
            bo: 2,
            offset: 8,
            bytes: 16,
        },
        Request::ObjectUnbind { object: 3 },
        Request::QueueCreate {
            vm: 1,
            priority: 1,
            usc_base: 1 << 32,
        },
        Request::QueueDestroy { queue: 4 },
        Request::Submit {
            queue: 4,
            in_sync_count: 1,
            syncs: vec![SubmitSync {
                timeline: true,
                point,
            }],
            commands: compute(),
        },
        Request::SyncCreate { signaled: true },
        Request::SyncDestroy { sync: 7 },
        Request::SyncReset {
            handles: vec![7, 8],
        },
        Request::SyncSignal {
            timeline: true,
            points: vec![point],
        },
        Request::SyncTransfer {
            source: point,
            destination: Point {
                handle: 8,
                value: 4,
            },
        },
        Request::SyncWait {
            timeline: true,
            points: vec![point],
            flags: 7,
            absolute_timeout_ns: i64::MAX,
        },
        Request::SyncQuery {
            handles: vec![7, 8],
            last_submitted: true,
        },
    ];
    for (i, request) in requests.into_iter().enumerate() {
        let packet = RequestPacket {
            request_id: i as u64 + 1,
            request,
        };
        let encoded = encode_request(&packet).unwrap();
        assert_eq!(encoded.header.attachment_count(), 1);
        assert_eq!(
            decode_request(&encoded.channel_bytes().unwrap(), None).unwrap(),
            packet
        );
    }
}
#[test]
fn large_bind_batches_use_one_copied_data_memory_and_exact_lengths() {
    let packet = RequestPacket {
        request_id: 1,
        request: Request::VmBind {
            vm: 1,
            binds: (0..MAX_ARRAY)
                .map(|i| Bind {
                    flags: 6,
                    bo: 2,
                    offset: 0,
                    bytes: GRANULE,
                    address: (i as u64 + 1) * GRANULE,
                })
                .collect(),
        },
    };
    let encoded = encode_request(&packet).unwrap();
    assert!(encoded.header.body_memory);
    assert_eq!(encoded.header.attachment_count(), 2);
    let channel = encoded.channel_bytes().unwrap();
    assert_eq!(channel.len(), HEADER_BYTES);
    assert_eq!(decode_request(&channel, None), Err(Error::Attachment));
    assert_eq!(
        decode_request(&channel, Some(&encoded.body[..encoded.body.len() - 1])),
        Err(Error::Malformed)
    );
    let mut snapshot = encoded.body.clone();
    let decoded = decode_request(&channel, Some(&snapshot)).unwrap();
    snapshot.fill(0xff);
    assert_eq!(decoded, packet);
}
#[test]
fn malformed_reserved_flags_sizes_and_attachment_shapes_are_refused() {
    let encoded = encode_request(&RequestPacket {
        request_id: 1,
        request: Request::SyncCreate { signaled: false },
    })
    .unwrap();
    let frame = encoded.channel_bytes().unwrap();
    for end in 0..frame.len() {
        assert!(decode_request(&frame[..end], None).is_err());
    }
    let mut extra = frame.clone();
    extra.push(0);
    assert_eq!(decode_request(&extra, None), Err(Error::Malformed));
    let mut pad = frame.clone();
    pad[28] = 1;
    assert_eq!(decode_request(&pad, None), Err(Error::Malformed));
    let mut boolean = frame.clone();
    boolean[32] = 2;
    assert_eq!(decode_request(&boolean, None), Err(Error::Malformed));
    let mut flags = frame.clone();
    flags[24] = 4;
    assert_eq!(decode_request(&flags, None), Err(Error::Malformed));
    assert_eq!(decode_request(&frame, Some(&[])), Err(Error::Attachment));
    assert!(
        encode_request(&RequestPacket {
            request_id: 1,
            request: Request::BoCreate {
                size: u64::MAX,
                flags: 0,
                vm: 0
            }
        })
        .is_err()
    );
    assert!(
        encode_request(&RequestPacket {
            request_id: 1,
            request: Request::QueueCreate {
                vm: 1,
                priority: 2,
                usc_base: 0
            }
        })
        .is_err()
    );
    assert!(
        encode_request(&RequestPacket {
            request_id: 1,
            request: Request::SyncReset {
                handles: vec![1; MAX_ARRAY + 1]
            }
        })
        .is_err()
    );
}
#[test]
fn every_reply_preserves_id_and_status_and_only_bo_map_grants_memory() {
    let hello = Hello {
        uapi_sha256: MESA_UAPI_SHA256,
        features: REQUIRED_MESA_FEATURES,
        major: 1,
        minor: 0,
        patch: 0,
        name: "asahi".into(),
        date: "test fixture".into(),
        description: "codec fixture, no device".into(),
        compatible: "apple,agx-t8112".into(),
    };
    hello.require_mesa_contract().unwrap();
    let mut incomplete = hello.clone();
    incomplete.features &= !FEATURE_TIMELINE;
    assert_eq!(incomplete.require_mesa_contract(), Err(Error::Unsupported));
    let replies = vec![
        (Op::Hello, Reply::Hello(hello)),
        (Op::GetCap, Reply::Cap(1)),
        (
            Op::GetParams,
            Reply::Params {
                reported_size: 3,
                bytes: vec![1, 2, 3],
            },
        ),
        (Op::GetTime, Reply::Time(u64::MAX)),
        (Op::VmCreate, Reply::VmCreated(1)),
        (
            Op::BoCreate,
            Reply::BoCreated {
                bo: 2,
                size: GRANULE,
            },
        ),
        (Op::BoMap, Reply::BoMap { size: GRANULE }),
        (Op::ObjectBind, Reply::ObjectBound(3)),
        (Op::QueueCreate, Reply::QueueCreated(4)),
        (Op::SyncCreate, Reply::SyncCreated(5)),
        (Op::SyncWait, Reply::Wait { first_signaled: 1 }),
        (Op::SyncQuery, Reply::Query(vec![1, 2])),
        (Op::Submit, Reply::Empty),
    ];
    for (op, reply) in replies {
        let p = ReplyPacket {
            request_id: 9,
            op,
            result: Ok(reply),
        };
        let encoded = encode_reply(&p).unwrap();
        assert_eq!(
            encoded.header.attachment_count(),
            usize::from(op == Op::BoMap)
        );
        assert_eq!(decode_reply(&encoded.channel_bytes().unwrap()).unwrap(), p);
    }
    let p = ReplyPacket {
        request_id: 1,
        op: Op::BoMap,
        result: Err(-5),
    };
    let e = encode_reply(&p).unwrap();
    assert_eq!(e.header.attachment_count(), 0);
    assert_eq!(decode_reply(&e.channel_bytes().unwrap()).unwrap(), p);
    assert!(
        encode_reply(&ReplyPacket {
            request_id: 1,
            op: Op::Hello,
            result: Ok(Reply::Empty)
        })
        .is_err()
    );
    assert!(
        encode_reply(&ReplyPacket {
            request_id: 1,
            op: Op::SyncWait,
            result: Err(i32::MIN)
        })
        .is_err()
    );
    let timeout = ReplyPacket {
        request_id: 1,
        op: Op::SyncWait,
        result: Err(-62),
    };
    assert_eq!(
        decode_reply(&encode_reply(&timeout).unwrap().channel_bytes().unwrap()).unwrap(),
        timeout
    );
}
#[test]
fn typed_flat_commands_have_bounded_counts_and_backward_barriers() {
    let one = compute();
    let counts = inspect_commands(&one).unwrap();
    assert_eq!(counts.compute, 1);
    let mut forward = one.clone();
    forward[6] = 1;
    forward[7] = 0;
    assert!(inspect_commands(&forward).is_err());
    let mut truncated = one.clone();
    truncated[2] = 8;
    assert!(inspect_commands(&truncated).is_err());
    let mut unknown = one.clone();
    unknown[0] = 99;
    assert_eq!(inspect_commands(&unknown), Err(Error::Unsupported));
    assert!(inspect_commands(&[]).is_err());
    let mut batch = Vec::new();
    for _ in 0..MAX_COMMANDS {
        batch.extend_from_slice(&one)
    }
    assert_eq!(inspect_commands(&batch).unwrap().compute, MAX_COMMANDS);
    batch.extend_from_slice(&one);
    assert_eq!(inspect_commands(&batch), Err(Error::TooLarge));
    let mut attachment = vec![2, 0, 24, 0, 255, 255, 255, 255];
    attachment.extend_from_slice(&[0; 24]);
    attachment.extend_from_slice(&one);
    assert_eq!(inspect_commands(&attachment).unwrap().attachments, 1);
    attachment[24] = 1;
    assert!(inspect_commands(&attachment).is_err());
}
#[test]
fn bounded_arbitrary_headers_and_command_bytes_never_panic() {
    let mut state = 0x12345678u32;
    for size in 0..256 {
        for _ in 0..16 {
            let mut bytes = vec![0; size];
            for byte in &mut bytes {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                *byte = (state >> 24) as u8;
            }
            let _ = decode_request(&bytes, None);
            let _ = decode_reply(&bytes);
            let _ = inspect_commands(&bytes);
        }
    }
}
#[test]
fn concurrent_rpc_ids_need_not_arrive_in_numeric_order() {
    for request_id in [9, 1, 8] {
        let p = RequestPacket {
            request_id,
            request: Request::GetTime,
        };
        let e = encode_request(&p).unwrap();
        assert_eq!(
            decode_request(&e.channel_bytes().unwrap(), None).unwrap(),
            p
        );
    }
}
#[test]
fn bo_import_carries_whole_granules_and_flags_its_memory_attachment() {
    let packet = RequestPacket {
        request_id: 9,
        request: Request::BoImport {
            offset: GRANULE,
            size: 4 * GRANULE,
            flags: 2,
            vm: 3,
        },
    };
    let encoded = encode_request(&packet).unwrap();
    assert!(encoded.header.import_memory && !encoded.header.body_memory);
    assert_eq!(encoded.header.attachment_count(), 2);
    let bytes = encoded.channel_bytes().unwrap();
    assert_eq!(decode_request(&bytes, None).unwrap(), packet);
    // The import flag belongs to BoImport requests alone.
    let mut missing = bytes.clone();
    missing[24] &= !8;
    assert_eq!(decode_request(&missing, None), Err(Error::Malformed));
    let create = encode_request(&RequestPacket {
        request_id: 9,
        request: Request::BoCreate {
            size: GRANULE,
            flags: 0,
            vm: 0,
        },
    })
    .unwrap()
    .channel_bytes()
    .unwrap();
    let mut stray = create.clone();
    stray[24] |= 8;
    assert_eq!(decode_request(&stray, None), Err(Error::Malformed));
    for (offset, size) in [(1, GRANULE), (0, GRANULE + 1), (0, 0)] {
        let mut bad = bytes.clone();
        bad[32..40].copy_from_slice(&u64::to_le_bytes(offset));
        bad[40..48].copy_from_slice(&u64::to_le_bytes(size));
        assert_eq!(decode_request(&bad, None), Err(Error::Malformed));
    }
    let reply = ReplyPacket {
        request_id: 9,
        op: Op::BoImport,
        result: Ok(Reply::BoCreated {
            bo: 5,
            size: 4 * GRANULE,
        }),
    };
    let encoded = encode_reply(&reply).unwrap();
    assert!(!encoded.header.bo_memory && !encoded.header.import_memory);
    assert_eq!(
        decode_reply(&encoded.channel_bytes().unwrap()).unwrap(),
        reply
    );
}
