//! Fixed finite power qualifications. No firmware, PA, DMA, DSP or PAS inputs.
#![no_std]
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
fn log(args:core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    struct Text {bytes:[u8;1024],len:usize}
    impl Write for Text {
        fn write_str(&mut self,s:&str)->core::fmt::Result {
            let n=s.floor_char_boundary(self.bytes.len()-self.len);
            self.bytes[self.len..self.len+n].copy_from_slice(&s.as_bytes()[..n]);self.len+=n;Ok(())
        }
    }
    let mut text=Text{bytes:[0;1024],len:0};let _=text.write_fmt(args);
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("ADSP power diagnostic"));
}
fn park(error:Error)->! {
    log(format_args!("phone-adsp-power: refused {error:?}; custody retained until finite recovery"));
    sys::log_written();loop{sys::yield_now();}
}
fn bootstrap(handle:Handle)->Bootstrap {
    match Bootstrap::read(handle){Ok(b)=>b,Err(e)=>park(e)}
}
fn authority(boot:&Bootstrap,name:&str)->Handle {
    match boot.handle(name){Some(h)=>h,None=>park(Error::BadHandle)}
}
fn acquire(authority:Handle)->Handle {
    match sys::platform_power_acquire(authority){Ok(h)=>h,Err(e)=>park(e)}
}
fn close(handle:Handle){if let Err(e)=sys::close(handle){park(e)}}
pub fn power(handle:Handle)->i32 {
    let boot=bootstrap(handle);let adsp=authority(&boot,"resource/qcom-adsp-power");
    let lease=acquire(adsp);
    // A healthy duplicate must resolve the same current process/epoch and
    // corroborate the actual retained ADSP-specific ACK, not a modem flag.
    let duplicate=acquire(adsp);close(duplicate);close(lease);
    log(format_args!("phone-adsp-power: actual power lease reverified; no DSP start"));0
}
pub fn coexist(handle:Handle)->i32 {
    let boot=bootstrap(handle);
    let mss=authority(&boot,"resource/qcom-mss-power");let adsp=authority(&boot,"resource/qcom-adsp-power");
    let modem=acquire(mss);let audio=acquire(adsp);
    // Reverify BOTH actual held receipts after the second client used the same
    // transport. These requests carry no MSS/ADSP firmware or reset controls.
    let modem_again=acquire(mss);let audio_again=acquire(adsp);
    for h in [modem_again,audio_again,modem,audio]{close(h)}
    log(format_args!("phone-adsp-power: MSS then ADSP held; both ACK receipts reverified; no firmware"));0
}
