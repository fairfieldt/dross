//! Compare actual production BAR sizing helpers with pinned Linux C.
// no_std like pcid's own apple-pcie-link binary, so native.rs's `use super::*`
// reaches dross_rt's println! without colliding with std's prelude macro.
#![no_std]
extern crate alloc;
extern crate std;
use std::{println, vec::Vec};
use pcid::apple::link::{self, BarSize, BarWord, ClockGuard, Fault, SizingIo, WordSize};
#[cfg(test)]
#[path = "../../../src/apple/link/native.rs"]
#[allow(dead_code)]
mod native;

struct Ram {
    word: BarWord,
    raw: u32,
    mask: u32,
    now: u64,
    writes: Vec<(u16, u32)>,
}
impl SizingIo for Ram {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn read(&mut self, _: u64, _: &mut ClockGuard) -> Result<u32, Fault> {
        self.now += 1;
        Ok(self.raw)
    }
    fn prepare_store(&mut self, _: u64, _: &mut ClockGuard) -> Result<(), Fault> {
        self.now += 1;
        Ok(())
    }
    fn write(&mut self, value: u32) -> Result<(), Fault> {
        self.now += 1;
        self.writes.push((self.word.offset(), value));
        self.raw = if value == u32::MAX { self.mask } else { value };
        Ok(())
    }
}
fn observation(word: BarWord, mask: u32, time: u64) -> WordSize {
    WordSize {
        word,
        original: word.original(),
        mask,
        restored: word.original(),
        started_ns: time,
        finished_ns: time + 1,
    }
}
fn main() {
    let masks = [0xffff8004, u32::MAX, 0xffc00004, u32::MAX];
    let mut clock = ClockGuard::new();
    let mut time = 1;
    let mut records = Vec::new();
    for (word, mask) in BarWord::ALL.into_iter().zip(masks) {
        let mut ram = Ram {
            word,
            raw: word.original(),
            mask,
            now: time,
            writes: Vec::new(),
        };
        let record = link::execute_size_word(&mut ram, word, 1000, &mut clock).unwrap();
        time = ram.now;
        for (offset, value) in ram.writes {
            println!("store,{offset},{value}");
        }
        records.push(record);
    }
    for record in records {
        println!(
            "word,{},{},{}",
            record.word.offset(),
            record.mask,
            record.restored
        );
    }
    for bit in 4..64 {
        let mask = !((1u64 << bit) - 1);
        let result = BarSize::from_words(
            observation(BarWord::Bar0Low, mask as u32 | 4, 1),
            observation(BarWord::Bar0High, (mask >> 32) as u32, 3),
        )
        .unwrap();
        println!(
            "size,{},{},{}",
            result.mask_low, result.mask_high, result.bytes
        );
    }
}
