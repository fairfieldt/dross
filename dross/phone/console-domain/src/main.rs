//! Minimal finite USB diagnostic: hold the Apps/UFS SMMU domain so dwc3d can
//! acquire its separate USB bank. No UFS HCI/partition, buffer or I/O operation.
#![no_std]
#![no_main]
use dross_rt::{Handle, bootstrap::Bootstrap, pci::DmaSpace, sys};
dross_rt::main!(run);
fn run(h: Handle) -> i32 {
    let Ok(b) = Bootstrap::read(h) else { return 1 };
    // Finite display qualification only. A separate client claims and writes the
    // *entire* ordinary display aperture, including its partly used last page.
    // It receives no microphone, power or DMA authority. The kernel later reads
    // back the physical banner after the protected capture interval.
    if let Some(display)=b.handle("canvas") {
        let Some(ready)=b.handle("canvas-ready")else{return 4};
        const LEN:u64=(1080u64*2160*4).next_multiple_of(4096);
        if b.handles.len()!=2 || sys::mem_size(display)!=Ok(LEN) || sys::vm_map(display,LEN,4096,0,dross_rt::abi::vm::WRITE).is_ok(){return 5}
        let Ok(at)=sys::vm_map(display,0,LEN,0,dross_rt::abi::vm::READ|dross_rt::abi::vm::WRITE)else{return 6};
        for i in (0..LEN).step_by(4096){unsafe{((at+i) as *mut u32).write_volatile(0x202020)}}
        sys::log("wake-canvas: writable 1080x2160; refused first page beyond app aperture");
        if sys::channel_write(ready,b"ready",&[]).is_err(){return 7}
        loop {unsafe{((at+LEN-4) as *mut u32).write_volatile(0x303030)};dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));}
    }
    let (Some(p), Some(d), Some(g)) = (b.handle("resource/qcom-ufs-power"), b.handle("resource/qcom-ufs-dma"), b.value_u64("qcom-ufs-dma-group")) else {return 1};
    let Ok(_power) = sys::platform_power_acquire(p) else {return 2};
    let Ok(_space) = DmaSpace::platform(d, g, 4096) else {return 3};
    sys::log("phone-console-domain: ready; no storage I/O");
    // Keep the owners as long as the console could DMA. init reboots after the
    // console stops; the independently armed finite watchdog bounds a stuck init.
    loop {dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1000));}
}
