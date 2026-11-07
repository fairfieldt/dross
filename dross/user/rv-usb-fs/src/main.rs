//! Installs a disposable ext4 fixture into a bounded USB-only block view, then
//! proves an fsd child can read its marker through the native file protocol.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec;
use dross_rt::{owned::OwnedHandle, println, sys, Error, Handle};
use rv_gpu::UsbHost;
use rv_storage::probe::{FileProbe, State};
use rv_usb_fs::Sparse;
dross_rt::main!(main);
const FSD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fsd.elf"));
const CLIENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/probe.elf"));
const FIXTURE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fixture.bin"));
include!(concat!(env!("OUT_DIR"), "/fixture.rs"));
const START: u64 = 2048;
const BLOCKS: u64 = 32768;
fn main(channel: Handle) -> i32 { rv_gpu::run(channel, test) }
fn test(framebuffer: Option<rv_gpu::Framebuffer>, resources: rv_gpu::BootResources) -> i32 {
    let (width,height) = framebuffer.as_ref().map(|f|(f.width,f.height)).unwrap_or((1024,768));
    if resources.dma.is_none() { println!("rv-usb-fs: no DMA grant"); return 1; }
    let mut usb = UsbHost::start_storage(resources.platform, None, width, height);
    let result = install(&mut usb).and_then(|()| probe(&mut usb, resources.system));
    // Always quiesce the controller and reclaim its pinned backing before the
    // enclosing rv_gpu::run closes platform grants and invokes System exit.
    usb.stop();
    match result {
        Ok(()) => { println!("rv-usb-fs: marker read, children exited, all DMA reclaimed PASS"); 0 },
        Err(()) => { println!("rv-usb-fs: acceptance failed after controller cleanup"); 1 },
    }
}
fn install(usb: &mut UsbHost) -> Result<(),()> {
    let Some((size,blocks)) = usb.storage_geometry() else { println!("rv-usb-fs: USB disk absent"); return Err(()); };
    if size != 512 || blocks < START+BLOCKS || LOGICAL_BYTES as u64 != BLOCKS*512 {
        println!("rv-usb-fs: unsupported geometry {blocks} x {size}"); return Err(());
    }
    if Sparse::new(FIXTURE,LOGICAL_BYTES).map_err(|_|())?.count() != RECORDS { return Err(()); }
    println!("rv-usb-fs: install USB blocks {START}..{} ({} sparse blocks)",START+BLOCKS,RECORDS);
    let end = sys::after_ms(180_000);
    let zeros = vec![0u8; 64<<10];
    for offset in (0..BLOCKS).step_by(zeros.len()/512) {
        if sys::clock()>=end { println!("rv-usb-fs: fixture zero deadline"); return Err(()); }
        usb.poll();
        usb.storage_write(START+offset,&zeros).map_err(|e|{println!("rv-usb-fs: zero {e:?}");})?;
    }
    for (block,data) in Sparse::new(FIXTURE,LOGICAL_BYTES).map_err(|_|())? {
        if sys::clock()>=end { println!("rv-usb-fs: fixture write deadline"); return Err(()); }
        usb.poll();
        usb.storage_write(START+block*8,data).map_err(|e|{println!("rv-usb-fs: fixture write {e:?}");})?;
    }
    usb.storage_flush().map_err(|e|{println!("rv-usb-fs: fixture flush {e:?}");})?;
    let mut readback = [0u8;4096];
    for (block,data) in Sparse::new(FIXTURE,LOGICAL_BYTES).map_err(|_|())? {
        if sys::clock()>=end { println!("rv-usb-fs: fixture verify deadline"); return Err(()); }
        usb.poll();
        usb.storage_read(START+block*8,&mut readback).map_err(|e|{println!("rv-usb-fs: fixture read {e:?}");})?;
        if &readback!=data { println!("rv-usb-fs: fixture mismatch block {block}"); return Err(()); }
    }
    println!("rv-usb-fs: bounded ext4 fixture write/flush/readback PASS");
    Ok(())
}
fn probe(usb: &mut UsbHost, system: Handle) -> Result<(),()> {
    // Room for fsd's caches at their size on this board: 1/32 of its 16 GiB, plus the block cache.
    let account: OwnedHandle = unsafe { OwnedHandle::from_raw(sys::account_create(system,1<<30).map_err(|_|())?) };
    let account_raw = account.as_handle().as_raw();
    let launched = FileProbe::launch(account_raw,FSD,CLIENT,None);
    let mut success = true;
    if let Ok(mut child) = launched {
        let channel = child.block();
        let mut serving = usb.storage_bind(channel).is_ok();
        let mut shared = false;
        if !serving { success = false; child.abort_io(); }
        let end = sys::after_ms(90_000);
        while success {
            usb.poll();
            if let Err(e) = usb.storage_serve(channel,&mut shared,Some((START,BLOCKS))) {
                println!("rv-usb-fs: block service {e:?}"); success=false; break;
            }
            match child.poll() {
                Ok(State::Passed) => break,
                Ok(State::Waiting) => {},
                Err(e) => { println!("rv-usb-fs: file probe {e:?}"); success=false; break; },
            }
            if sys::clock()>=end { println!("rv-usb-fs: file probe deadline"); success=false; break; }
            usb.wait(sys::after_ms(1));
        }
        child.request_stop();
        if !success { child.abort_io(); serving=false; }
        let end = sys::after_ms(10_000);
        loop {
            usb.poll();
            if serving {
                match usb.storage_serve(channel,&mut shared,Some((START,BLOCKS))) {
                    Ok(()) => {},
                    Err(Error::PeerClosed) => serving=false,
                    Err(e) => { println!("rv-usb-fs: stopping block service {e:?}"); child.abort_io(); serving=false; success=false; },
                }
            }
            match child.poll_stopped() {
                Ok(true) => break,
                Ok(false) => {},
                Err(e) => { println!("rv-usb-fs: child exit {e:?}"); success=false; if child.exited(){break;} child.abort_io(); serving=false; },
            }
            if sys::clock()>=end { println!("rv-usb-fs: child stop deadline"); child.abort_io(); success=false; break; }
            usb.wait(sys::after_ms(1));
        }
        drop(child);
    } else { println!("rv-usb-fs: child launch failed"); success=false; }
    // Failed partial launch closes both block/control peers, waking fsd. Let
    // process/channel teardown finish under a separate bounded reclaim window.
    let end = sys::after_ms(3000);
    loop {
        let charge = sys::account_info(account_raw).map_err(|_|())?[0];
        if charge==0 { break; }
        if sys::clock()>=end { println!("rv-usb-fs: unreclaimed child charge {charge}"); return Err(()); }
        usb.poll(); usb.wait(sys::after_ms(1));
    }
    println!("rv-usb-fs: child account charge 0 PASS");
    if success { Ok(()) } else { Err(()) }
}
