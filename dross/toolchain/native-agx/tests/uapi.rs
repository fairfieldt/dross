use apple_agx_service::wire::{self, Bind, Header, Op, Point, Request, SubmitSync};
use std::{path::PathBuf, process::Command};

/// Compile the actual C adapter with fixture-only copy/RPC functions, execute
/// its pointer-bearing ioctl callers, and decode every emitted request through
/// the owner's frozen codec. The fixture is never part of a native archive.
#[test]
fn actual_c_uapi_projects_into_the_frozen_service_codec() {
    let root = PathBuf::from(
        std::env::var_os("DROSS_AGX_MESA_ROOT")
            .expect("C UAPI fixture requires the qualified DROSS_AGX_MESA_ROOT"),
    );
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let generated =
        PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").expect("use a task Cargo target"))
            .join("uapi-fixture");
    std::fs::create_dir_all(&generated).unwrap();
    let executable = generated.join("uapi-fixture");
    let output = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-O2"])
        .arg("-I")
        .arg(here.join("include"))
        .arg("-I")
        .arg(root.join("source/mesa-26.1.6/include/drm-uapi"))
        .arg(here.join("uapi.c"))
        .arg(here.join("tests/uapi_fixture.c"))
        .arg("-o")
        .arg(&executable)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(executable).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut requests = Vec::new();
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let (op, body) = line.split_once(':').unwrap();
        let op: u16 = op.parse().unwrap();
        let ops = [
            Op::Hello,
            Op::GetCap,
            Op::GetParams,
            Op::GetTime,
            Op::VmCreate,
            Op::VmDestroy,
            Op::VmBind,
            Op::BoCreate,
            Op::BoMap,
            Op::BoClose,
            Op::ObjectBind,
            Op::ObjectUnbind,
            Op::QueueCreate,
            Op::QueueDestroy,
            Op::Submit,
            Op::SyncCreate,
            Op::SyncDestroy,
            Op::SyncReset,
            Op::SyncSignal,
            Op::SyncTransfer,
            Op::SyncWait,
            Op::SyncQuery,
        ];
        let op = ops.into_iter().find(|p| *p as u16 == op).unwrap();
        let body: Vec<u8> = body
            .as_bytes()
            .chunks_exact(2)
            .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect();
        let mut bytes = Header {
            op,
            request_id: 1,
            body_bytes: body.len() as u32,
            status: 0,
            reply: false,
            body_memory: false,
            bo_memory: false,
            import_memory: op == Op::BoImport,
        }
        .encode()
        .unwrap()
        .to_vec();
        bytes.extend(body);
        requests.push(wire::decode_request(&bytes, None).unwrap().request);
    }
    assert_eq!(requests.len(), 22);
    assert!(requests.contains(&Request::BoCreate {
        size: 256 << 20,
        flags: 2,
        vm: 23
    }));
    assert!(requests.contains(&Request::VmBind {
        vm: 23,
        binds: vec![
            Bind {
                flags: 6,
                bo: 55,
                offset: 16384,
                bytes: 32768,
                address: 0x200000000
            },
            Bind {
                flags: 1,
                bo: 0,
                offset: 0,
                bytes: 32768,
                address: 0x200008000
            }
        ]
    }));
    assert!(requests.contains(&Request::ObjectBind {
        bo: 55,
        offset: 64,
        bytes: 128
    }));
    assert!(requests.contains(&Request::QueueCreate {
        vm: 23,
        priority: 1,
        usc_base: 0x300000000
    }));
    assert!(requests.contains(&Request::SyncSignal {
        timeline: false,
        points: vec![
            Point {
                handle: 17,
                value: 0
            },
            Point {
                handle: 18,
                value: 0
            }
        ]
    }));
    assert!(requests.contains(&Request::SyncSignal {
        timeline: true,
        points: vec![
            Point {
                handle: 17,
                value: 99
            },
            Point {
                handle: 18,
                value: 101
            }
        ]
    }));
    assert!(requests.contains(&Request::SyncTransfer {
        source: Point {
            handle: 17,
            value: 99
        },
        destination: Point {
            handle: 18,
            value: 101
        }
    }));
    assert!(requests.contains(&Request::SyncWait {
        timeline: true,
        flags: 5,
        absolute_timeout_ns: i64::MAX,
        points: vec![
            Point {
                handle: 17,
                value: 99
            },
            Point {
                handle: 18,
                value: 101
            }
        ]
    }));
    let submit = requests
        .iter()
        .find(|r| matches!(r, Request::Submit { .. }))
        .unwrap();
    let Request::Submit {
        queue,
        in_sync_count,
        syncs,
        commands,
    } = submit
    else {
        unreachable!()
    };
    assert_eq!((*queue, *in_sync_count), (37, 1));
    assert_eq!(
        syncs,
        &vec![
            SubmitSync {
                timeline: false,
                point: Point {
                    handle: 17,
                    value: 0
                }
            },
            SubmitSync {
                timeline: true,
                point: Point {
                    handle: 18,
                    value: 99
                }
            }
        ]
    );
    let counts = wire::inspect_commands(commands).unwrap();
    assert_eq!((counts.render, counts.compute), (0, 1));
}
