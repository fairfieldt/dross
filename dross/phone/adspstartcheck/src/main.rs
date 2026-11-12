//! Finite fixed power/Init/LOAD/Auth and fresh host2 Ready. No GLINK/APR/playback.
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
fn park(error: Error) -> ! {
    log(format_args!(
        "phone-adsp-startcheck: refused {error:?}; custody retained until finite recovery"
    ));
    sys::log_written();
    loop {
        sys::yield_now();
    }
}
fn required(boot: &Bootstrap, name: &str) -> Handle {
    boot.handle(name).unwrap_or_else(|| park(Error::BadHandle))
}
fn run(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).unwrap_or_else(|e| park(e));
    let power = required(&boot, "resource/qcom-adsp-power");
    let authority = required(&boot, "resource/qcom-adsp-prepare");
    let lease = sys::platform_power_acquire(power).unwrap_or_else(|e| park(e));
    let metadata = required(&boot, "mdt");
    let initialized = sys::adsp_prepare(authority, lease, metadata).unwrap_or_else(|e| park(e));
    let start=required(&boot,"resource/qcom-adsp-start");
    let loads=required(&boot,"loads");
    let running=sys::adsp_start(start,initialized,loads).unwrap_or_else(|e|park(e));
    log(format_args!("phone-adsp-startcheck: actual fixed PAS1 Auth and fresh host2 Ready Running receipt received; no GLINK/APR/audio"));
    if let Err(e)=sys::close(running){park(e)}
    // The actual kernel receipt and lifecycle ticket remain pinned to reset;
    // closing this opaque handle cannot restart a DSP or release its custody.
    if let Err(e) = sys::close(initialized) {
        park(e)
    }
    if let Err(e) = sys::close(lease) {
        park(e)
    }
    log(format_args!(
        "phone-adsp-startcheck: guarded ADSP Running receipt closed; actual lifecycle retained until reset"
    ));
    0
}
