//! Actual-launcher CPU capability probe. Mock transports prove no GPU rendering.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle,bootstrap::{self,Bootstrap,Builder},sys,println,Error};
dross_rt::main!(main);
fn main(handle:Handle)->i32 {
    let b=Bootstrap::read(handle).unwrap();sys::close(handle).unwrap();
    let windowd=b.handle("windowd").unwrap();let control=b.handle("control").unwrap();
    let program = b.value("expect-program").unwrap_or("oscar-browser-window");
    let mut bytes=[0;128];let mut caps=[Handle(0);4];
    let until = sys::after_ms(5000);
    loop {
        let (n, count) = sys::channel_read(windowd, &mut bytes, &mut caps, until).unwrap();
        assert_eq!(count, 0);
        if bytes[..n].starts_with(b"APPS") {
            continue;
        }
        assert_eq!(bytes[..n].strip_prefix(b"ACTV"), Some(program.as_bytes()));
        break;
    }
    sys::channel_write(windowd,b"ACTV\0",&[]).unwrap();
    if b.value("deny")==Some("1") {
        assert!(matches!(sys::channel_read(windowd,&mut bytes,&mut caps,sys::after_ms(250)),Err(Error::TimedOut|Error::ShouldWait)));
        println!("launcher-authority: invalid launch registers no window PASS");
    }else{
        let(n,count)=sys::channel_read(windowd,&mut bytes,&mut caps,sys::after_ms(5000)).unwrap();
        assert_eq!(count,1);assert_eq!(bytes[..n].strip_prefix(b"APPC"), Some(program.as_bytes()));
        let process=bootstrap::spawn(b.handle("probe").unwrap(),"launcher-window-probe",Builder::default().handle("window",caps[0]).value("role","window"),u64::MAX).unwrap();
        assert_eq!(sys::process_wait(process,sys::after_ms(10000)).unwrap(),0);sys::close(process).unwrap();
        println!("launcher-authority: ordinary APPC and final window closure PASS");
    }
    sys::channel_write(control,b"stop",&[]).unwrap();
    let(n,count)=sys::channel_read(control,&mut bytes,&mut caps,sys::after_ms(20000)).unwrap();
    assert_eq!((n,count),(8,0));assert_eq!(&bytes[..8],&0i64.to_le_bytes());
    sys::channel_write(b.handle("done").unwrap(),b"launcher-authority",&[]).unwrap();
    if program == "oscar-browser-window" {
        println!("launcher-authority: actual managed supervisor reaped before ACK PASS");
    } else {
        println!("launcher-authority: checked native renderer reaped before ACK PASS");
    }
    0
}
