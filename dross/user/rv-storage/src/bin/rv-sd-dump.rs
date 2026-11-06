//! Read-only card archive over UART. Never enables a write. `DROSS_RV_SD_DUMP` at
//! build time chooses what to read, as comma-separated items:
//!   table               partition table, both copies, as data lines
//!   data:START:COUNT    nonzero blocks as data lines (all-zero blocks are omitted)
//!   crc:START:COUNT     a CRC-32 per 2048 blocks, and the read rate
//! `rv64/sd-archive.py` turns a transcript into an image and checks every line.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use rv_storage::{gpt, native::Spi, sd::{Bus, Card, BLOCK_SIZE}};
dross_rt::main!(main);
const PLAN: &str = match option_env!("DROSS_RV_SD_DUMP") { Some(v) => v, None => "table" };
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("storage bootstrap");
    let code = run(&boot);
    rv_storage::platform::finish(boot, handle, system, code)
}
fn data_line<B: Bus>(card: &mut Card<B>, lba: u64) -> Result<(), rv_storage::sd::Error> {
    let mut block = [0; BLOCK_SIZE];
    card.read(lba, &mut block)?;
    if block == [0; BLOCK_SIZE] { return Ok(()); }
    let mut text = String::with_capacity(720);
    for c in block.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            text.push(if i > c.len() { '=' } else { B64[(v >> (18 - 6 * i) & 63) as usize] as char });
        }
    }
    println!("sd D {lba} {:08x} {text}", gpt::crc32(&block));
    Ok(())
}
fn range(item: &str) -> Option<(u64, u64)> {
    let mut i = item.split(':').skip(1);
    Some((i.next()?.parse().ok()?, i.next()?.parse().ok()?))
}
fn run(boot: &Bootstrap) -> i32 {
    let spi = match Spi::from_boot(boot) { Ok(s) => s, Err(e) => { println!("sd grant {e:?}"); return 1; } };
    println!("sd clock {:?}", boot.value_u64("spi0-hz"));
    let mut card = match Card::initialize(spi) { Ok(c) => c, Err(e) => { println!("sd init {e:?}"); return 1; } };
    println!("sd blocks {}", card.blocks());
    let result: Result<(), rv_storage::sd::Error> = (|| {
        for item in PLAN.split(',') {
            let start_ns = sys::clock();
            println!("sd item {item}");
            if item == "table" {
                for lba in (0..gpt::TABLE_BLOCKS).chain(card.blocks() - 33..card.blocks()) { data_line(&mut card, lba)?; }
                match card.load_table() {
                    Ok(t) => {
                        println!("sd usable {}..={} backup {}", t.first_usable, t.last_usable, t.backup);
                        for (i, p) in t.partitions.iter().enumerate() {
                            if let Some(p) = p { println!("sd partition {} {}..={} type {:02x?}", i + 1, p.first, p.last, p.kind); }
                        }
                        println!("sd boundary {:?}", card.boundary());
                    }
                    Err(e) => println!("sd table refused {e:?}"),
                }
            } else if item.starts_with("data:") {
                let (start, count) = range(item).ok_or(rv_storage::sd::Error::Bounds)?;
                for lba in start..start + count { data_line(&mut card, lba)?; }
            } else if item.starts_with("crc:") {
                let (start, count) = range(item).ok_or(rv_storage::sd::Error::Bounds)?;
                let mut block = [0; BLOCK_SIZE];
                let mut lba = start;
                let mut nonzero = 0u64;
                while lba < start + count {
                    let n = (start + count - lba).min(2048);
                    let mut crc = !0;
                    for l in lba..lba + n {
                        card.read(l, &mut block)?;
                        crc = gpt::extend_crc32(crc, &block);
                        nonzero += u64::from(block != [0; BLOCK_SIZE]);
                    }
                    println!("sd C {lba} {n} {:08x}", !crc);
                    lba += n;
                }
                println!("sd rate {count} blocks, {nonzero} nonzero, in {} ms", (sys::clock() - start_ns) / 1_000_000);
            } else { return Err(rv_storage::sd::Error::Bounds); }
            println!("sd done {item}");
        }
        Ok(())
    })();
    if let Err(e) = result { println!("sd read {e:?}"); let _ = card.stop(); return 1; }
    match card.stop() { Ok(()) => { println!("rv-sd-dump: complete, SPI stopped PASS"); 0 }, Err(e) => { println!("sd stop {e:?}"); 1 } }
}
