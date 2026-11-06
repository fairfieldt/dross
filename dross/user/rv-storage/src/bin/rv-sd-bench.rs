//! Raw card rates over a disposable range, `DROSS_RV_SD_BENCH=START:COUNT` at build
//! time. First proves on the real card that firmware writes are refused, then
//! writes a per-block pattern across the range, reads it back and compares.
//! Without the variable it stays read-only and runs only the refusal check.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use rv_storage::{gpt, native::Spi, sd::{Bus, Card, Error, BLOCK_SIZE}};
dross_rt::main!(main);
const PLAN: Option<&str> = option_env!("DROSS_RV_SD_BENCH");
fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("storage bootstrap");
    let code = run(&boot);
    rv_storage::platform::finish(boot, handle, system, code)
}
fn pattern(lba: u64, round: u64, block: &mut [u8; BLOCK_SIZE]) {
    let mut x = lba ^ round.rotate_left(32) ^ 0x9e37_79b9_7f4a_7c15;
    for word in block.chunks_exact_mut(8) {
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        word.copy_from_slice(&x.to_le_bytes());
    }
}
fn rate(name: &str, blocks: u64, started: u64) {
    let us = (sys::clock() - started) / 1000;
    println!("sd-bench {name} {blocks} blocks in {us} us: {} KiB/s", blocks * 512 * 1_000_000 / 1024 / us.max(1));
}
fn refusals<B: Bus>(card: &mut Card<B>, table: &gpt::Table) -> bool {
    let mut lbas = alloc::vec![0, 1, 33, card.blocks() - 1];
    for p in table.partitions[..gpt::FIRMWARE_PARTITIONS].iter().flatten() { lbas.extend([p.first, p.last]); }
    if card.blocks() > gpt::RESERVED.1 { lbas.extend([gpt::RESERVED.0, gpt::RESERVED.1 - 1]); }
    let block = [0; BLOCK_SIZE];
    for lba in lbas {
        if card.write(lba, &block) != Err(Error::ReadOnly) { println!("sd-bench: write to {lba} not refused"); return false; }
        if card.allow_writes(lba, 1) != Err(Error::ReadOnly) { println!("sd-bench: range at {lba} not refused"); return false; }
    }
    println!("sd-bench: firmware, table and reserved LBAs refused PASS");
    true
}
fn run(boot: &Bootstrap) -> i32 {
    let spi = match Spi::from_boot(boot) { Ok(s) => s, Err(e) => { println!("sd-bench grant {e:?}"); return 1; } };
    let mut card = match Card::initialize(spi) { Ok(c) => c, Err(e) => { println!("sd-bench init {e:?}"); return 1; } };
    let table = match card.load_table() { Ok(t) => t, Err(e) => { println!("sd-bench table {e:?}"); return 1; } };
    println!("sd-bench: boundary {:?}", card.boundary());
    let mut ok = refusals(&mut card, &table);
    if let Some((start, count)) = PLAN.and_then(|p| p.split_once(':')).and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))) {
        ok = ok && bench(&mut card, start, count);
    }
    match (ok, card.stop()) { (true, Ok(())) => { println!("rv-sd-bench: complete, SPI stopped PASS"); 0 }, (_, r) => { println!("sd-bench failed; stop {r:?}"); 1 } }
}
fn bench<B: Bus>(card: &mut Card<B>, start: u64, count: u64) -> bool {
    if let Err(e) = card.allow_writes(start, count) { println!("sd-bench: range refused {e:?}"); return false; }
    let round = sys::clock();
    let mut block = [0; BLOCK_SIZE];
    let mut other = [0; BLOCK_SIZE];
    // Single-block writes are slow: the first MiB shows their rate, and the 64 KiB pass covers the range.
    let single = count.min(2048);
    let t = sys::clock();
    let mut slowest = 0;
    for lba in start..start + single {
        pattern(lba, round, &mut block);
        let one = sys::clock();
        if let Err(e) = card.write(lba, &block) { println!("sd-bench: write {lba} {e:?}"); return false; }
        slowest = slowest.max(sys::clock() - one);
    }
    rate("write", single, t);
    println!("sd-bench: slowest write {} us", slowest / 1000);
    if let Err(e) = card.flush() { println!("sd-bench: flush {e:?}"); return false; }
    let t = sys::clock();
    for lba in start..start + single {
        if let Err(e) = card.read(lba, &mut other) { println!("sd-bench: read {lba} {e:?}"); return false; }
    }
    rate("read", single, t);
    for lba in start..start + single {
        pattern(lba, round, &mut block);
        if let Err(e) = card.read(lba, &mut other) { println!("sd-bench: verify read {lba} {e:?}"); return false; }
        if block != other { println!("sd-bench: mismatch at {lba}"); return false; }
    }
    println!("sd-bench: pattern verified PASS");
    many(card, start, count, round.wrapping_add(1))
}
/// As fsd drives it: whole 64 KiB requests through the block protocol's trait.
fn many<B: Bus>(card: &mut Card<B>, start: u64, count: u64, round: u64) -> bool {
    use rv_storage::block::{Device, WINDOW};
    let mut data = alloc::vec![0; WINDOW];
    let mut check = alloc::vec![0; WINDOW];
    let per = (WINDOW / BLOCK_SIZE) as u64;
    let fill = |lba: u64, data: &mut [u8]| {
        for (i, b) in data.as_chunks_mut::<BLOCK_SIZE>().0.iter_mut().enumerate() { pattern(lba + i as u64, round, b); }
    };
    let whole = count - count % per;
    let t = sys::clock();
    let mut slowest = 0;
    let mut filling = 0;
    for lba in (start..start + whole).step_by(per as usize) {
        let f = sys::clock();
        fill(lba, &mut data);
        let one = sys::clock();
        filling += one - f;
        if let Err(e) = Device::write(card, lba, &data) { println!("sd-bench: write {lba} {e:?}"); return false; }
        slowest = slowest.max(sys::clock() - one);
    }
    let us = (sys::clock() - t - filling).max(1) / 1000;
    println!("sd-bench write64k {whole} blocks in {us} us: {} KiB/s, slowest request {} us", whole * 512 * 1_000_000 / 1024 / us, slowest / 1000);
    if let Err(e) = Card::flush(card) { println!("sd-bench: flush {e:?}"); return false; }
    let t = sys::clock();
    for lba in (start..start + whole).step_by(per as usize) {
        if let Err(e) = Device::read(card, lba, &mut check) { println!("sd-bench: read {lba} {e:?}"); return false; }
    }
    rate("read64k", whole, t);
    for lba in (start..start + whole).step_by(per as usize) {
        fill(lba, &mut data);
        if let Err(e) = Device::read(card, lba, &mut check) { println!("sd-bench: verify {lba} {e:?}"); return false; }
        if data != check { println!("sd-bench: mismatch in 64 KiB request at {lba}"); return false; }
    }
    println!("sd-bench: 64 KiB pattern verified PASS");
    true
}
