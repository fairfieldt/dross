//! Cross-check the kernel retention code and Unixd's actual renderer against
//! the previous newline-delimited byte ring.
extern crate alloc;

#[path = "../../kernel/src/log_ring/retained.rs"]
mod retained;
#[allow(dead_code)]
#[path = "../../user/unixd/src/compat/log.rs"]
mod unix_log;

mod mem {
    pub fn system_handle() -> Option<dross_rt::Handle> {
        None
    }
}

use dross_abi::{
    Error,
    log_record::{Header, Record},
};
use retained::{Format, Ring};

/// The pre-change ring used LOG_READ's absolute byte positions and scanned
/// from the lowest available byte to the next newline after a wrap.
struct OldRing<const N: usize> {
    bytes: Vec<u8>,
    sequence: u64,
}

impl<const N: usize> OldRing<N> {
    fn record(&mut self, us: u64, text: &str) {
        let sequence = self.sequence;
        self.sequence += 1;
        self.bytes.extend_from_slice(
            format!("6,{sequence},{us},-;{}\n", text.replace('\n', " ")).as_bytes(),
        );
    }

    fn read(&self, cursor: &mut u64) -> Result<&[u8], Error> {
        let end = self.bytes.len();
        let floor = end.saturating_sub(N);
        let mut at = *cursor as usize;
        if at < floor {
            at = floor
                + self.bytes[floor..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .ok_or(Error::ShouldWait)?
                + 1;
        }
        let rest = self.bytes.get(at..).ok_or(Error::ShouldWait)?;
        let length = rest
            .iter()
            .position(|&b| b == b'\n')
            .ok_or(Error::ShouldWait)?
            + 1;
        *cursor = (at + length) as u64;
        Ok(&rest[..length])
    }
}

fn compare<const N: usize>(old: &OldRing<N>, ring: &Ring<N>, start: u64) {
    let (mut old_cursor, mut native_cursor, mut kmsg_cursor) = (start, start, start);
    loop {
        let expected = old.read(&mut old_cursor);
        let native = ring.read(&mut native_cursor, Format::Native, usize::MAX);
        let compat = ring.read(&mut kmsg_cursor, Format::Kmsg, usize::MAX);
        match expected {
            Ok(expected) => {
                let native = native.unwrap();
                let header = Record::decode(&native).unwrap().header;
                assert_eq!(unix_log::render_kmsg(native, header), expected);
                assert_eq!(compat.unwrap(), expected);
                assert_eq!(native_cursor, old_cursor);
                assert_eq!(kmsg_cursor, old_cursor);
            }
            Err(Error::ShouldWait) => {
                assert_eq!(native, Err(Error::ShouldWait));
                assert_eq!(compat, Err(Error::ShouldWait));
                break;
            }
            unexpected => panic!("{unexpected:?}"),
        }
    }
}

#[test]
fn boot_split_lines_and_loss_notice() {
    let (mut old, mut ring) = (
        OldRing::<512> {
            bytes: Vec::new(),
            sequence: 0,
        },
        Ring::<512>::new(),
    );
    for (us, text) in [
        (0, "boot: early UART before heap"),
        (18, "app: partial line joined"),
        (42, "app: partial at exit"),
        (45, "kernel: crash context\nsecond line; ☃\0"),
    ] {
        old.record(us, text);
    }
    ring.record(0, format_args!("boot: early UART before heap"));
    ring.record(18, format_args!("app: {}{} joined", "partial ", "line"));
    ring.record(42, format_args!("app: partial at exit"));
    ring.record(45, format_args!("kernel: crash context\nsecond line; ☃\0"));
    old.record(67, "(4 log records lost: the log was held too long)");
    ring.record_loss(67, 0);
    ring.record_loss(67, 4);
    old.record(67, "next admitted record");
    ring.record(67, format_args!("next {} record", "admitted"));
    compare(&old, &ring, 0);
    let mut cursor = 0;
    assert_eq!(
        ring.read(&mut cursor, Format::Native, 23),
        Err(Error::OutOfRange)
    );
    assert_eq!(
        ring.read(&mut cursor, Format::Kmsg, 1),
        Err(Error::OutOfRange)
    );
    assert_eq!(cursor, 0);
    let wire = ring.read(&mut cursor, Format::Native, 512).unwrap();
    assert_eq!(
        Record::decode(&wire).unwrap().header,
        Header {
            sequence: 0,
            priority: 6,
            monotonic_us: 0,
            text_bytes: 28,
        }
    );
}

#[test]
fn wrap_at_record_boundary_and_inside_record() {
    let (mut old, mut ring) = (
        OldRing::<64> {
            bytes: Vec::new(),
            sequence: 0,
        },
        Ring::<64>::new(),
    );
    let mut observed_cursors = vec![0];
    for index in 0..350u64 {
        let us = if index % 17 == 0 {
            u64::MAX
        } else {
            index * 915
        };
        // Mix empty lines, multi-chunk writes, and lines larger than the ring.
        let text = "x".repeat(index as usize % 43);
        let suffix = if index % 29 == 0 {
            " longer than the entire retention window".repeat(2)
        } else {
            String::new()
        };
        old.record(us, &format!("{text}{suffix}"));
        ring.record(us, format_args!("{text}{suffix}"));
        observed_cursors.push(old.bytes.len() as u64);
        for &cursor in &observed_cursors {
            compare(&old, &ring, cursor);
        }
    }

    let (mut old, mut ring) = (
        OldRing::<18> {
            bytes: Vec::new(),
            sequence: 0,
        },
        Ring::<18>::new(),
    );
    for _ in 0..3 {
        old.record(0, "");
        ring.record(0, format_args!(""));
    }
    compare(&old, &ring, 0);
    compare(&old, &ring, 9);
    let bytes = ring.read(&mut 0, Format::Native, usize::MAX).unwrap();
    assert_eq!(Record::decode(&bytes).unwrap().header.sequence, 2);
    let bytes = ring.read(&mut 9, Format::Native, usize::MAX).unwrap();
    assert_eq!(Record::decode(&bytes).unwrap().header.sequence, 1);
}

#[test]
fn versioned_little_endian_layout_and_reserved_fields() {
    let header = Header {
        priority: 6,
        sequence: 256,
        monotonic_us: 0x1122_3344,
        text_bytes: 4,
    };
    let mut bytes = header.encode().to_vec();
    bytes.extend_from_slice(b"line");
    assert_eq!(bytes, b"\x01\x00\x06\x00\x04\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x44\x33\x22\x11\x00\x00\x00\x00line");
    let decoded = Record::decode(&bytes).unwrap();
    assert_eq!(decoded.header, header);
    assert_eq!(decoded.text, b"line");
    for index in 0..bytes.len() {
        assert!(Record::decode(&bytes[..index]).is_none());
    }
    for (index, value) in [(0, 2), (2, 8), (3, 1), (4, 3)] {
        let mut bad = bytes.clone();
        bad[index] = value;
        assert!(Record::decode(&bad).is_none());
    }
}
