use dross_rt::{
    Error, Handle,
    abi::{CHANNEL_DEPTH, event, rights},
    deadline::Deadline,
    events::Events,
    owned::Channel,
    sys,
};
use std::{
    io::{self, Read, Write},
    thread,
    time::Duration,
};

fn native() {
    let (reader, writer) = Channel::pair().unwrap();
    let r = reader.as_handle().as_raw();
    let w = writer.as_handle().as_raw();
    let alias = reader.try_duplicate(rights::READ | rights::WAIT).unwrap();
    sys::channel_write(w, b"abcdef", &[]).unwrap();
    assert_eq!(sys::channel_read_bytes(r, &mut [], 0).unwrap(), 0);
    let mut bytes = [0; 8];
    assert_eq!(sys::channel_read_bytes(r, &mut bytes[..2], 0).unwrap(), 2);
    assert_eq!(&bytes[..2], b"ab");
    assert_eq!(sys::channel_progress(w).unwrap(), (0, 1));
    assert_eq!(
        sys::channel_read_bytes(alias.as_handle().as_raw(), &mut bytes[..1], 0).unwrap(),
        1
    );
    assert_eq!(bytes[0], b'c');
    assert_eq!(
        sys::channel_read(r, &mut bytes, &mut [], 0).unwrap(),
        (3, 0)
    );
    assert_eq!(&bytes[..3], b"def");
    assert_eq!(sys::channel_progress(w).unwrap(), (1, 0));
    assert_eq!(
        sys::channel_write(alias.as_handle().as_raw(), b"x", &[]),
        Err(Error::AccessDenied)
    );

    // A byte read must not discard a transferred capability or its message.
    let memory = sys::mem_create(4096, 0).unwrap();
    sys::channel_write(w, b"cap", &[memory]).unwrap();
    assert_eq!(
        sys::channel_read_bytes(r, &mut bytes, 0),
        Err(Error::WrongType)
    );
    let mut handles = [Handle(0)];
    assert_eq!(
        sys::channel_read(r, &mut bytes, &mut handles, 0).unwrap(),
        (3, 1)
    );
    assert_eq!(&bytes[..3], b"cap");
    assert_eq!(sys::mem_size(handles[0]).unwrap(), 4096);
    sys::close(handles[0]).unwrap();
    sys::channel_write(w, &[], &[]).unwrap();
    sys::channel_write(w, b"after empty", &[]).unwrap();
    assert_eq!(sys::channel_read_bytes(r, &mut bytes, 0).unwrap(), 0);
    assert_eq!(sys::channel_read_bytes(r, &mut bytes, 0).unwrap(), 8);
    assert_eq!(&bytes, b"after em");
    assert_eq!(sys::channel_read_bytes(r, &mut bytes, 0).unwrap(), 3);
    assert_eq!(&bytes[..3], b"pty");

    // A partial head keeps its queue slot. Only draining it wakes a writer.
    for _ in 0..CHANNEL_DEPTH {
        sys::channel_write(w, b"ab", &[]).unwrap();
    }
    assert_eq!(sys::channel_write(w, b"full", &[]), Err(Error::ShouldWait));
    let mut events = Events::new(1).unwrap();
    events
        .watch(writer.as_handle().as_untyped(), event::WRITABLE, 7)
        .unwrap();
    assert_eq!(sys::channel_read_bytes(r, &mut bytes[..1], 0).unwrap(), 1);
    assert_eq!(sys::channel_write(w, b"full", &[]), Err(Error::ShouldWait));
    assert!(matches!(
        events.wait(Deadline::IMMEDIATE),
        Err(Error::TimedOut)
    ));
    assert_eq!(sys::channel_read_bytes(r, &mut bytes[..1], 0).unwrap(), 1);
    assert_eq!(events.wait(Deadline::FOREVER).unwrap()[0].key, 7);
    sys::channel_write(w, b"tail", &[]).unwrap();
    drop(writer);
    let mut total = 0;
    loop {
        match sys::channel_read_bytes(r, &mut bytes, 0) {
            Ok(n) => total += n,
            Err(Error::PeerClosed) => break,
            other => panic!("queued tail: {other:?}"),
        }
    }
    assert_eq!(total, (CHANNEL_DEPTH - 1) * 2 + 4);
}

pub fn check() {
    native();
    // More than the bounded channel queue can hold; every byte value, small
    // reads, cloned endpoints and delayed reader exercise native backpressure.
    let payload: Vec<u8> = (0..3_000_003).map(|i| (i ^ (i >> 8)) as u8).collect();
    let (mut reader, mut writer) = io::pipe().unwrap();
    let mut clone = reader.try_clone().unwrap();
    let expected = payload.clone();
    let write = thread::spawn(move || {
        writer.write_all(&payload).unwrap();
        writer.try_clone().unwrap().write_all(b"end").unwrap();
    });
    thread::sleep(Duration::from_millis(10));
    assert_eq!(reader.read(&mut []).unwrap(), 0);
    let mut received = Vec::new();
    let mut part = [0; 997];
    loop {
        let n = if received.len() % 2 == 0 {
            reader.read(&mut part)
        } else {
            clone.read(&mut part)
        }
        .unwrap();
        if n == 0 {
            break;
        }
        received.extend_from_slice(&part[..n]);
    }
    write.join().unwrap();
    assert_eq!(&received[..expected.len()], expected);
    assert_eq!(&received[expected.len()..], b"end");
    assert_eq!(clone.read(&mut part).unwrap(), 0);
    let (reader, mut writer) = io::pipe().unwrap();
    let clone = reader.try_clone().unwrap();
    drop(reader);
    writer.write_all(b"still open").unwrap();
    drop(clone);
    assert_eq!(
        writer.write(b"closed").unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(writer.write(&[]).unwrap(), 0);
    let (mut reader, mut a) = io::pipe().unwrap();
    let mut b = a.try_clone().unwrap();
    let a = thread::spawn(move || {
        for _ in 0..48 {
            a.write_all(&[0x55; 4096]).unwrap();
        }
    });
    let b = thread::spawn(move || {
        for _ in 0..48 {
            b.write_all(&[0xaa; 4096]).unwrap();
        }
    });
    let (mut left, mut right) = (0, 0);
    for _ in 0..96 {
        let mut block = [0; 4096];
        reader.read_exact(&mut block).unwrap();
        match block[0] {
            0x55 => left += 1,
            0xaa => right += 1,
            n => panic!("writer byte {n}"),
        }
        assert!(block.iter().all(|&b| b == block[0]));
    }
    a.join().unwrap();
    b.join().unwrap();
    assert_eq!((left, right), (48, 48));
    println!(
        "std-smoke: native pipes, shared byte cursor, backpressure, binary payload, EOF, broken pipe and capability preservation passed"
    );
}
