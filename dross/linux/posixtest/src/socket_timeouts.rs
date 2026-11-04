//! `SO_RCVTIMEO` and `SO_SNDTIMEO` on Unix sockets. TCP's are checked by `unix/probe`, with a network.
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_millis(200);

fn on_time(started: Instant) -> bool {
    (Duration::from_millis(150)..Duration::from_secs(2)).contains(&started.elapsed())
}

pub fn check() {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    a.set_read_timeout(Some(TIMEOUT)).unwrap();
    assert_eq!(a.read_timeout().unwrap(), Some(TIMEOUT));
    let started = Instant::now();
    let error = a.read(&mut [0; 4]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}");
    assert!(on_time(started), "read took {:?}", started.elapsed());

    // Data still arrives, and an empty timeout waits again.
    b.write_all(b"ok").unwrap();
    assert_eq!(a.read(&mut [0; 4]).unwrap(), 2);
    a.set_read_timeout(None).unwrap();
    assert_eq!(a.read_timeout().unwrap(), None);
    let mut c = b.try_clone().unwrap();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(TIMEOUT * 2);
        c.write_all(b"late").unwrap();
    });
    assert_eq!(a.read(&mut [0; 4]).unwrap(), 4);
    writer.join().unwrap();

    // A full socket stops a writer the same way.
    b.set_write_timeout(Some(TIMEOUT)).unwrap();
    let chunk = [0u8; 64 * 1024];
    let started = Instant::now();
    let error = loop {
        match b.write(&chunk) {
            Ok(_) => assert!(started.elapsed() < Duration::from_secs(10), "the socket never filled"),
            Err(error) => break error,
        }
    };
    assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}");

    let bad = libc::timeval { tv_sec: 0, tv_usec: 1_000_000 };
    // SAFETY: a valid option of the size given, on an open socket.
    let result = unsafe {
        libc::setsockopt(
            a.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const bad).cast(),
            size_of::<libc::timeval>() as u32,
        )
    };
    assert_eq!((result, std::io::Error::last_os_error().raw_os_error()), (-1, Some(libc::EDOM)));
}
