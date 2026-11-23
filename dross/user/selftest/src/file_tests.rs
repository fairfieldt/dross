//! Native filesystem checks using a real directory grant and an adverse channel peer.
use super::*;
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::{Channel, Message},
    protocol::{
        filesystem::{Directory, File, FileError, code, file_ops, open_flags},
        frame::Frame,
        rpc::{RpcError, reply_message},
        schema::{KIND_REQUEST, PROTOCOL_FILE},
    },
};

pub fn adverse(t: &mut Tally) {
    let (client, server) = Channel::pair().unwrap();
    let mut file = File::new(client.into_untyped()).unwrap();
    assert_eq!(
        file.write(0, b"expired", Deadline::IMMEDIATE),
        Err(FileError::Service(RpcError::NotSent(Error::TimedOut)))
    );
    assert_eq!(
        server.receive(Deadline::IMMEDIATE).unwrap_err(),
        Error::TimedOut
    );

    let deadline = Deadline::from_now(Duration::from_secs(5));
    let worker = thread::spawn_joinable(FOREVER, move || {
        let request = |offset: u64, bytes: &[u8]| {
            let message = server.receive(deadline).unwrap();
            let frame = Frame::parse(message.bytes(), message.handle_count()).unwrap();
            assert!(frame.header.supported(PROTOCOL_FILE, 1));
            assert_eq!(frame.header.kind, KIND_REQUEST);
            assert_eq!(frame.header.ordinal, file_ops::WRITE);
            assert_eq!(frame.header.handle_count, 0);
            assert_eq!(&frame.body[..8], &deadline.as_monotonic_ns().to_le_bytes());
            assert_eq!(&frame.body[8..16], &offset.to_le_bytes());
            assert_eq!(&frame.body[16..], bytes);
            frame.header.request_id
        };
        let reply = |id, payload: &[u8]| {
            let reply: Message =
                reply_message(PROTOCOL_FILE, file_ops::WRITE, id, 0, payload, 0).unwrap();
            server.try_send(reply).unwrap();
        };

        reply(request(0, b"denied"), &code::DENIED.to_le_bytes());
        let mut accepted = [0; 12];
        accepted[4..].copy_from_slice(&2u64.to_le_bytes());
        reply(request(10, b"abcdef"), &accepted);
        request(12, b"cdef");
        // Lose the reply after accepting the request by closing this endpoint.
    })
    .unwrap();
    assert_eq!(file.write(0, b"denied", deadline), Err(FileError::Denied));
    assert_eq!(
        file.write_all(10, b"abcdef", deadline),
        Err(FileError::Service(RpcError::OutcomeUnknown(
            Error::PeerClosed
        )))
    );
    assert_eq!(
        file.write(12, b"cdef", deadline),
        Err(FileError::Service(RpcError::Retired))
    );
    worker.join().unwrap();
    t.check(
        "native file deadlines, denial and uncertain write",
        true,
        "",
    );
}

pub fn real(t: &mut Tally, boot: &Bootstrap) {
    let deadline = Deadline::from_now(Duration::from_secs(20));
    let mut files = Directory::from_bootstrap(boot, "files").expect("native files grant");
    files.create_directory("protocol-check", deadline).unwrap();
    let mut dir = files
        .open_directory("protocol-check", true, deadline)
        .unwrap();
    let mut file = dir
        .open(
            "check",
            open_flags::READ | open_flags::WRITE | open_flags::CREATE,
            deadline,
        )
        .unwrap();
    file.write_all(0, b"native files\0through fsd", deadline)
        .unwrap();
    file.sync(deadline).unwrap();
    assert_eq!(
        file.read(0, 64, deadline).unwrap(),
        b"native files\0through fsd"
    );
    let mut ro = files
        .open_directory("protocol-check", false, deadline)
        .unwrap();
    assert!(matches!(
        ro.open("check", open_flags::WRITE, deadline),
        Err(FileError::Denied)
    ));
    let mut ro_file = ro.open("check", open_flags::READ, deadline).unwrap();
    assert_eq!(
        ro_file.write(0, b"denied", deadline),
        Err(FileError::Denied)
    );
    assert!(
        matches!(ro_file.read(0, 64, deadline), Ok(bytes) if bytes == b"native files\0through fsd")
    );
    assert!(matches!(
        ro.open("absent", open_flags::READ, deadline),
        Err(FileError::NotFound)
    ));
    drop((file, dir, ro, ro_file));
    files.remove("protocol-check/check", deadline).unwrap();
    files.remove("protocol-check", deadline).unwrap();
    files.sync(deadline).unwrap();
    t.check(
        "native fsd read, write, sync and attenuated rights",
        true,
        "",
    );
}
