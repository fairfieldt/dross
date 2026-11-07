//! A real filesystem on the microSD card, read and written through fsd. Build
//! time fixes the card range and the boot's role (see README.md). Writes reach
//! only that range, and the driver refuses it unless it is above the firmware.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec;
use dross_rt::{bootstrap::Bootstrap, owned::OwnedHandle, println, sys, Error, Handle};
use rv_storage::{fixture::Sparse, native::{BlockService, Spi}, probe::{FileProbe, State}, sd::{Bus, Card, BLOCK_SIZE}};
dross_rt::main!(main);
const FSD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fsd.elf"));
const CLIENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/client.elf"));
const FIXTURE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fixture.bin"));
include!(concat!(env!("OUT_DIR"), "/fixture.rs"));
const RANGE: &str = env!("DROSS_RV_SD_RANGE"); // START:COUNT
const INSTALL: Option<&str> = option_env!("DROSS_RV_SD_INSTALL");
const EXPECTED_BOOTS: &str = match option_env!("DROSS_RV_SD_EXPECT") { Some(v) => v, None => "0" };
const LARGE_BYTES: &str = match option_env!("DROSS_RV_SD_LARGE") { Some(v) => v, None => "0" };
fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("storage bootstrap");
    let code = match system { Some(system) => run(&boot, system), None => 1 };
    rv_storage::platform::finish(boot, handle, system, code)
}
fn run(boot: &Bootstrap, system: Handle) -> i32 {
    let Some((start, count)) = RANGE.split_once(':').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))) else { return 1; };
    let spi = match Spi::from_boot(boot) { Ok(s) => s, Err(e) => { println!("rv-sd-fs: SPI grant {e:?}"); return 1; } };
    let mut card = match Card::initialize(spi) { Ok(c) => c, Err(e) => { println!("rv-sd-fs: SD init {e:?}"); return 1; } };
    if let Err(e) = card.load_table() { println!("rv-sd-fs: table {e:?}"); return 1; }
    if let Err(e) = card.allow_writes(start, count) { println!("rv-sd-fs: range refused {e:?}"); return 1; }
    if INSTALL.is_some() && install(&mut card, start, count).is_err() { return 1; }
    let mut info = [0u64; 4];
    let epoch = sys::raw(dross_abi::sys::SYSTEM_INFO, [system.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0]).map_or(0, |_| info[3]);
    // Room for fsd's caches at their size on this board: 1/32 of its 16 GiB, plus block cache and write queue.
    let Ok(account) = sys::account_create(system, 1 << 30) else { return 1; };
    let account: OwnedHandle = unsafe { OwnedHandle::from_raw(account) };
    let raw = account.as_handle().as_raw();
    let mut ok = false;
    // `card` comes back from serve, so it stops only after every child has exited.
    let Ok(mut card) = serve(card, raw, epoch, (start, count), &mut ok) else { return 1; };
    let end = sys::after_ms(3000);
    loop {
        let charge = sys::account_info(raw).map_or(u64::MAX, |v| v[0]);
        if charge == 0 { println!("rv-sd-fs: child account charge 0 PASS"); break; }
        if sys::clock() >= end { println!("rv-sd-fs: unreclaimed child charge {charge}"); ok = false; break; }
        sys::yield_now();
    }
    match (ok, card.stop()) {
        (true, Ok(())) => { println!("rv-sd-fs: filesystem read and write, children exited, SPI stopped PASS"); 0 }
        (_, r) => { println!("rv-sd-fs: failed; stop {r:?}"); 1 }
    }
}
fn install<B: Bus>(card: &mut Card<B>, start: u64, count: u64) -> Result<(), ()> {
    if LOGICAL_BYTES as u64 != count * BLOCK_SIZE as u64 { println!("rv-sd-fs: fixture is not the range's size"); return Err(()); }
    let sparse = || Sparse::new(FIXTURE, LOGICAL_BYTES).map_err(|_| ());
    if sparse()?.count() != RECORDS { return Err(()); }
    let began = sys::clock();
    println!("rv-sd-fs: install blocks {start}..{} ({RECORDS} sparse records)", start + count);
    let zeros = vec![0u8; 64 << 10];
    for offset in (0..count).step_by(zeros.len() / BLOCK_SIZE) {
        rv_storage::block::Device::write(card, start + offset, &zeros).map_err(|e| { println!("rv-sd-fs: zero {offset} {e:?}"); })?;
    }
    println!("rv-sd-fs: zeroed in {} ms", (sys::clock() - began) / 1_000_000);
    for (block, data) in sparse()? {
        rv_storage::block::Device::write(card, start + block * 8, data).map_err(|e| { println!("rv-sd-fs: fixture {block} {e:?}"); })?;
    }
    card.flush().map_err(|e| { println!("rv-sd-fs: fixture flush {e:?}"); })?;
    let mut readback = [0u8; 4096];
    for (block, data) in sparse()? {
        rv_storage::block::Device::read(card, start + block * 8, &mut readback).map_err(|e| { println!("rv-sd-fs: readback {block} {e:?}"); })?;
        if &readback != data { println!("rv-sd-fs: fixture mismatch at {block}"); return Err(()); }
    }
    println!("rv-sd-fs: fixture written and read back in {} ms PASS", (sys::clock() - began) / 1_000_000);
    Ok(())
}
fn serve<B: Bus>(card: Card<B>, account: Handle, epoch: u64, view: (u64, u64), ok: &mut bool) -> Result<Card<B>, ()> {
    let values = [("expected-boots", EXPECTED_BOOTS), ("large-bytes", LARGE_BYTES)];
    let mut child = match FileProbe::launch_writable(account, FSD, CLIENT, epoch, &values) {
        Ok(child) => child,
        Err(e) => { println!("rv-sd-fs: launch {e:?}"); return Err(()); }
    };
    let mut service = BlockService::new(card, child.block(), Some(view)).map_err(|_| ())?;
    let mut success = true;
    let end = sys::after_ms(900_000);
    loop {
        if let Err(e) = service.poll() { println!("rv-sd-fs: block service {e:?}"); success = false; break; }
        match child.poll() {
            Ok(State::Passed) => break,
            Ok(State::Waiting) => {}
            Err(e) => { println!("rv-sd-fs: client {e:?}"); success = false; break; }
        }
        if sys::clock() >= end { println!("rv-sd-fs: client deadline"); success = false; break; }
        sys::yield_now();
    }
    // fsd flushes as it exits, and needs the block service to do so.
    child.request_stop();
    let end = sys::after_ms(60_000);
    let mut serving = true;
    loop {
        if serving {
            match service.poll() {
                Ok(_) => {}
                Err(Error::PeerClosed) => serving = false,
                Err(e) => { println!("rv-sd-fs: stopping block service {e:?}"); success = false; serving = false; child.abort_io(); }
            }
        }
        match child.poll_stopped() {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => { println!("rv-sd-fs: child exit {e:?}"); success = false; if child.exited() { break; } child.abort_io(); serving = false; }
        }
        if sys::clock() >= end { println!("rv-sd-fs: child stop deadline"); success = false; child.abort_io(); break; }
        sys::yield_now();
    }
    drop(child);
    *ok = success;
    Ok(service.into_device())
}
