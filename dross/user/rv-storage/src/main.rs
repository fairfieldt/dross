#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{bootstrap::Bootstrap, println, sys, Handle};
use rv_storage::{native::{BlockService, Spi}, sd::Card};
dross_rt::main!(main);
fn main(handle: Handle) -> i32 {
    let (boot, system) = rv_storage::platform::read(handle).expect("storage bootstrap");
    let code = run(&boot);
    rv_storage::platform::finish(boot, handle, system, code)
}
fn run(boot: &Bootstrap) -> i32 {
    let spi = match Spi::from_boot(boot) { Ok(s) => s, Err(e) => { println!("rv-storage: SPI grant {e:?}"); return 1; } };
    let mut card = match Card::initialize(spi) { Ok(c) => c, Err(e) => { println!("rv-storage: SD init {e:?}"); return 1; } };
    println!("rv-storage: SD {} blocks of 512 bytes", card.blocks());
    let mut block = [0; 512];
    if let Err(e) = card.read(0, &mut block) { println!("rv-storage: block 0 {e:?}"); return 1; }
    println!("rv-storage: block 0 CRC16 {:04x}, signature {:02x}{:02x}", rv_storage::sd::crc16(&block), block[510], block[511]);
    let pair = |a, b| match (boot.value_u64(a), boot.value_u64(b)) {
        (None, None) => Ok(None), (Some(a), Some(b)) if b != 0 => Ok(Some((a, b))), _ => Err(()),
    };
    let view = match pair("block-start", "block-count") { Ok(v) => v, Err(()) => { println!("rv-storage: invalid block range"); return 1; } };
    match pair("write-start", "write-count") {
        Ok(Some((start, count))) => {
            if let Err(e) = card.load_table() { println!("rv-storage: partition table {e:?}"); return 1; }
            if card.allow_writes(start, count).is_err() { println!("rv-storage: refused write range"); return 1; }
        },
        Ok(None) => {},
        Err(()) => { println!("rv-storage: invalid write range"); return 1; },
    }
    if let Some(ch) = boot.handle("block") {
        let run = dross_rt::service::Service::from(boot).start();
        let mut service = BlockService::of_run(card, ch, view, run).expect("block service");
        println!("rv-storage: serving, run {run}, generation {:#x}", service.generation());
        let wake = sys::notify_create().expect("block notification");
        sys::channel_bind(ch, wake, 1).expect("block wake");
        let result = loop {
            match service.poll() {
                Ok(true) => {},
                Ok(false) => { let _ = sys::notify_wait(wake, sys::after_ms(100)); },
                Err(dross_rt::Error::PeerClosed) => break 0,
                Err(e) => { println!("rv-storage: block channel {e:?}"); break 1; },
            }
        };
        drop(service);
        let _ = sys::close(wake);
        result
    } else {
        match card.stop() { Ok(()) => { println!("rv-storage: SPI stopped PASS"); 0 }, Err(e) => { println!("rv-storage: SPI stop {e:?}"); 1 } }
    }
}
