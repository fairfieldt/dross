//! Native and legacy log reads of the same live kernel stream.
use super::*;
use dross_rt::owned::Channel;

pub fn run(boot: &Bootstrap) -> i32 {
    use alloc::format;
    let system = boot.handle("system").expect("System grant");
    let (mut cursor, mut old_cursor) = (0, 0);
    let mut native = alloc::vec![0; 16 << 10];
    let mut legacy = alloc::vec![0; 16 << 10];

    assert_eq!(
        sys::log_read_record(system, &mut cursor, &mut []),
        Err(Error::OutOfRange)
    );
    assert_eq!(
        sys::log_read_kmsg(system, &mut old_cursor, &mut []),
        Err(Error::OutOfRange)
    );
    assert_eq!((cursor, old_cursor), (0, 0));

    let no_read = sys::dup(system, 0).unwrap();
    assert_eq!(
        sys::log_read_record(no_read, &mut cursor, &mut native),
        Err(Error::AccessDenied)
    );
    sys::close(no_read).unwrap();
    let (wrong, _) = Channel::pair().unwrap();
    assert_eq!(
        sys::log_read_record(wrong.as_handle().as_raw(), &mut cursor, &mut native),
        Err(Error::WrongType)
    );

    sys::log_stream(b"log-parity: ");
    sys::log_stream(b"joined pieces\n");
    sys::log_stream(b"log-parity: flush without newline");
    sys::log_written();
    let image = sys::dup(boot.handle("image").expect("fault fixture"), rights::ALL).unwrap();
    let fault = bootstrap::spawn(
        image,
        "log-parity-fault",
        Builder::default().value("mode", "page-fault"),
        FOREVER,
    )
    .unwrap();
    assert!(sys::process_wait(fault, sys::after_ms(5000)).unwrap() < 0);
    sys::close(fault).unwrap();
    sys::log("log-parity: end");

    let (mut early, mut pieces, mut partial, mut crash) = (false, false, false, false);
    loop {
        let record = sys::log_read_record(system, &mut cursor, &mut native).unwrap();
        let old = sys::log_read_kmsg(system, &mut old_cursor, &mut legacy).unwrap();
        assert_eq!(cursor, old_cursor);
        let header = record.header;
        let mut expected = format!(
            "{},{},{},-;",
            header.priority, header.sequence, header.monotonic_us
        )
        .into_bytes();
        expected.extend_from_slice(record.text);
        expected.push(b'\n');
        assert_eq!(old, expected);
        early |= header.sequence == 0 && header.monotonic_us == 0 && !record.text.is_empty();
        pieces |= record.text.ends_with(b"log-parity: joined pieces");
        partial |= record.text.ends_with(b"log-parity: flush without newline");
        crash |= record.text.starts_with(b"log-parity-fault: ")
            && record.text.ends_with(b"process killed");
        if record.text.ends_with(b"log-parity: end") {
            break;
        }
    }
    assert!(early && pieces && partial && crash);
    println!("log parity: early, joined, flushed and fault records passed");
    0
}
