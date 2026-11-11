//! Consume host C-generated UAPI bytes; never opens a GPU or executes commands.
use apple_agx_service::wire::*;
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    assert_eq!(args.len(), 3);
    let bind = std::fs::read(&args[0]).unwrap();
    let sync = std::fs::read(&args[1]).unwrap();
    let commands = std::fs::read(&args[2]).unwrap();
    let b = RequestPacket {
        request_id: 1,
        request: Request::VmBind {
            vm: 1,
            binds: vec![Bind {
                flags: 6,
                bo: 7,
                offset: 16384,
                bytes: 32768,
                address: 0x200000000,
            }],
        },
    };
    let e = encode_request(&b).unwrap();
    assert_eq!(&e.body[8..], bind);
    let s = RequestPacket {
        request_id: 2,
        request: Request::Submit {
            queue: 2,
            in_sync_count: 1,
            syncs: vec![SubmitSync {
                timeline: true,
                point: Point {
                    handle: 9,
                    value: 123,
                },
            }],
            commands: commands.clone(),
        },
    };
    let e = encode_request(&s).unwrap();
    assert_eq!(&e.body[12..28], sync);
    assert_eq!(
        decode_request(&e.channel_bytes().unwrap(), None).unwrap(),
        s
    );
    let counts = inspect_commands(&commands).unwrap();
    assert_eq!(counts.compute, 1);
    assert_eq!(counts.render, 0);
    println!(
        "pinned Mesa bind/sync bytes and typed compute command projection PASS; hardware operations0"
    );
}
