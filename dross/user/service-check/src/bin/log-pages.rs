//! The kernel's log so far, shown again a page at a time with a pause after each: for a machine whose only output is
//! its screen and a camera reading it. The VAIO has no serial port, and its video BIOS may leave the kernel the 80x25
//! text screen, where a boot's first lines scroll away before anyone reads them. Lines are cut to `%columns`
//! characters (66: with the `log-pages: ` the kernel puts before each, 77) into pages of `%rows` rows (22, under a
//! header), each shown for `%seconds` (8). `%match=A,B,...` keeps only the lines that contain one of those words
//! (a kit's own lines, say, out of a boot's hundreds); `%only=atad:,ata-check:` keeps only the lines that start with
//! one of those words (each program's lines start with its name); with both, a line has to pass both. Bootstrap:
//! `system`, the read-only one (`@boot-log=system`).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_abi::Error;
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Duration, println, sys, thread};
dross_rt::main!(main);

/// Cuts one record into rows of at most `columns` characters, with anything that would move the cursor shown as `?`.
fn rows(text: &str, columns: usize, out: &mut Vec<String>) {
    let mut row = String::new();
    for character in text.chars() {
        if row.chars().count() == columns {
            out.push(core::mem::take(&mut row));
        }
        row.push(if character.is_control() { '?' } else { character });
    }
    out.push(row);
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("log-pages bootstrap");
    let system = b.handle("system").expect("system resource");
    let columns = b.value_u64("columns").unwrap_or(66).max(16) as usize;
    let height = b.value_u64("rows").unwrap_or(22).max(1) as usize;
    let seconds = b.value_u64("seconds").unwrap_or(8);
    let words: Vec<&str> = b.value("match").map_or(Vec::new(), |list| list.split(',').filter(|word| !word.is_empty()).collect());
    let only: Vec<&str> = b.value("only").map(|words| words.split(',').filter(|word| !word.is_empty()).collect()).unwrap_or_default();
    let mut buffer = alloc::vec![0; 4 << 10];
    let mut cursor = 0;
    let mut lines = Vec::new();
    loop {
        let fault = match sys::log_read_record(system, &mut cursor, &mut buffer) {
            Ok(record) => {
                let text = String::from_utf8_lossy(record.text);
                if (words.is_empty() || words.iter().any(|word| text.contains(word)))
                    && (only.is_empty() || only.iter().any(|word| text.starts_with(word)))
                {
                    rows(text.trim_end(), columns, &mut lines);
                }
                continue;
            }
            Err(fault) => fault,
        };
        match fault {
            // The log so far is read; what this program writes next is not paged.
            Error::ShouldWait => break,
            // A record longer than the buffer: the cursor stays on it.
            Error::OutOfRange if buffer.len() < dross_abi::log_record::MAX_RECORD_BYTES => {
                buffer.resize(buffer.len() * 2, 0)
            }
            error => {
                println!("reading the log: {error:?}");
                return 1;
            }
        }
    }
    let pages = lines.len().div_ceil(height);
    for (index, page) in lines.chunks(height).enumerate() {
        let first = index * height + 1;
        println!("---- page {} of {}, rows {first}-{} ----", index + 1, pages, first + page.len() - 1);
        for line in page {
            println!("{line}");
        }
        sys::log_written();
        thread::sleep(Duration::from_secs(seconds));
    }
    println!("{} rows in {pages} pages", lines.len());
    0
}
