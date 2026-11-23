//! Power, PAS1 init, load, auth and wait for the ADSP ready bit, then one
//! read-only APR GET_STATE over GLINK. No AFE/ASM/ADM command or playback.
#![no_std]
#![no_main]
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(run);
fn log(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    struct Text {
        bytes: [u8; 768],
        len: usize,
    }
    impl Write for Text {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let n = s.floor_char_boundary(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut text = Text {
        bytes: [0; 768],
        len: 0,
    };
    let _ = text.write_fmt(args);
    sys::log(
        core::str::from_utf8(&text.bytes[..text.len])
            .unwrap_or("ADSP cold initialization diagnostic"),
    );
}
/// Never exits on failure: the hardware may be mid-operation, so the armed
/// watchdog resets the phone instead of a normal shutdown.
fn park(stage: &str, error: Error) -> ! {
    log(format_args!(
        "phone-adsp-startcheck: FAIL at {stage}: {error:?}; waiting for the watchdog reset"
    ));
    sys::log_written();
    loop {
        sys::yield_now();
    }
}
fn required(boot: &Bootstrap, name: &str) -> Handle {
    boot.handle(name).unwrap_or_else(|| park(name, Error::BadHandle))
}
fn run(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).unwrap_or_else(|e| park("bootstrap", e));
    // Every input before the first hardware call.
    let power = required(&boot, "resource/qcom-adsp-power");
    let authority = required(&boot, "resource/qcom-adsp-prepare");
    let start = required(&boot, "resource/qcom-adsp-start");
    let metadata = required(&boot, "mdt");
    let loads = required(&boot, "loads");
    let shared=if let Some(ready)=boot.handle("console-open") {
        let p=required(&boot,"resource/qcom-ufs-power");let d=required(&boot,"resource/qcom-ufs-dma");
        let g=boot.value_u64("qcom-ufs-dma-group").unwrap_or_else(||park("Apps group",Error::BadHandle));
        let lease=sys::platform_power_acquire(p).unwrap_or_else(|e|park("Apps power",e));
        let space=dross_rt::pci::DmaSpace::platform(d,g,4096).unwrap_or_else(|e|park("Apps bank",e));
        let mut msg=[0;5];if sys::channel_read(ready,&mut msg,&mut [],sys::after_ms(7000))!=Ok((5,0)) || &msg!=b"ready"{park("USB console-ready",Error::TimedOut)}
        Some((lease,space))
    }else{None};
    let decoder=boot.handle("wake-decoder");
    if let Some(ch)=decoder {let mut mark=[0u8;8];if sys::channel_read(ch,&mut mark,&mut [],sys::after_ms(5000))!=Ok((8,0))||mark!=*b"MODEL_OK"{park("private wake decoder not ready",Error::TimedOut)}}
    let lease = sys::platform_power_acquire(power).unwrap_or_else(|e| park("power", e));
    let initialized =
        sys::adsp_prepare(authority, lease, metadata).unwrap_or_else(|e| park("init image", e));
    let running =
        sys::adsp_start(start, initialized, loads).unwrap_or_else(|e| park("load/auth/ready", e));
    let state = match decoder {Some(ch)=>sys::raw(dross_rt::abi::sys::ADSP_CORE_STATE,[running.0.into(),ch.0.into(),0,0,0,0]).map(|s|s as u32),None=>sys::adsp_core_state(running)}.unwrap_or_else(|e| park("APR core state", e));
    // Closing the handles neither stops the DSP nor releases the kernel's
    // custody; the ADSP keeps running until the reboot resets the SoC.
    for (stage, handle) in [("close", running), ("close", initialized), ("close", lease)] {
        if let Err(e) = sys::close(handle) {
            park(stage, e)
        }
    }
    log(format_args!(
        "phone-adsp-startcheck: PASS ADSP ready, APR GET_STATE state={state:#x}; left running for the reboot"
    ));
    if shared.is_some(){loop{dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(500))}}
    0
}
