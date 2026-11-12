//! CPU-only launcher for the production session/windowd and trusted script.
//! The real software Servo child receives only its ordinary window and assets.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::ToString;
use dross_rt::{Handle,bootstrap::{self,Bootstrap,Builder},sys,println};
dross_rt::main!(main);
fn main(h:Handle)->i32 {
    let b=Bootstrap::read(h).unwrap();sys::close(h).unwrap();
    let (width,height,stride,offset)=(1024u64,768u64,1032u64,4096u64);
    let format=b.value("format").unwrap_or("bgr");
    assert!(["bgr","rgb","x2r10g10b10"].contains(&format));
    let size=(offset+stride*height*4).next_multiple_of(4096);
    let framebuffer=sys::mem_create(size,0).unwrap();
    let(input,seat)=sys::channel_create().unwrap();
    // Hardware has two physical seat producers. Keep an idle producer alive
    // through the production session join so script exit cannot signal EOF.
    let seat_keeper=sys::dup(input,dross_rt::abi::rights::WRITE).unwrap();
    let(control,lifetime)=sys::channel_create().unwrap();
    let(relay_windowd,session_window)=sys::channel_create().unwrap();
    let(browser_window,relay_browser)=sys::channel_create().unwrap();
    let(done,script_done)=sys::channel_create().unwrap();
    let mut boot=Builder::default().handle("display",sys::dup(framebuffer,dross_rt::abi::rights::ALL).unwrap())
        .handle("input",seat).handle("shutdown",lifetime).handle("client/browser",session_window)
        .handle("module/oscar-windowd",b.handle("windowd").unwrap()).value("app","none")
        .value("width",&width.to_string()).value("height",&height.to_string())
        .value("stride",&stride.to_string()).value("offset",&offset.to_string()).value("format",format);
    let session=bootstrap::spawn(b.handle("session").unwrap(),"oscar-session",boot,u64::MAX).unwrap();
    boot=Builder::default().handle("framebuffer",sys::dup(framebuffer,dross_rt::abi::rights::READ|dross_rt::abi::rights::MAP|dross_rt::abi::rights::DUPLICATE|dross_rt::abi::rights::TRANSFER).unwrap())
        .handle("seat",input).handle("windowd",relay_windowd).handle("browser",relay_browser).handle("done",script_done)
        .value("width",&width.to_string()).value("height",&height.to_string()).value("stride",&stride.to_string())
        .value("offset",&offset.to_string()).value("format",format).value("boot-epoch",b.value("boot-epoch").unwrap());
    let script=bootstrap::spawn(b.handle("script").unwrap(),"servo-window-script",boot,u64::MAX).unwrap();
    sys::close(framebuffer).unwrap();
    let(app_control,child_control)=sys::channel_create().unwrap();
    boot=Builder::default().handle("child",b.handle("browser").unwrap()).handle("session-control",child_control)
        .handle("window",browser_window).value("child-name","oscar-browser-window").value("run-ms","45000")
        .value("arg","--software").value("arg","--window-fixture").value("boot-epoch",b.value("boot-epoch").unwrap());
    for role in ["asset/tls-roots","font/noto-sans","font/noto-sans-bold"]{boot=boot.handle(role,b.handle(role).unwrap());}
    for(name,value)in &b.values{if name.starts_with("font-bytes/")||name.starts_with("font-sha256/")||name.starts_with("asset-bytes/")||name.starts_with("asset-sha256/"){boot=boot.value(name,value);}}
    let supervisor=bootstrap::spawn(b.handle("supervisor").unwrap(),"oscar-native-supervisor",boot,u64::MAX).unwrap();
    let expected=b"servo-window-interaction-v1";
    let mut bytes=[0;64];assert_eq!(sys::channel_read(done,&mut bytes,&mut[],sys::after_ms(70000)).unwrap(),(expected.len(),0));
    assert_eq!(&bytes[..expected.len()],expected);
    assert_eq!(sys::process_wait(script,sys::after_ms(3000)).unwrap(),0);
    assert_eq!(sys::process_wait(supervisor,sys::after_ms(10000)).unwrap(),0);
    sys::channel_write(control,b"stop",&[]).unwrap();
    assert_eq!(sys::channel_read(control,&mut bytes,&mut[],sys::after_ms(3000)).unwrap(),(8,0));
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()),0);
    assert_eq!(sys::process_wait(session,sys::after_ms(3000)).unwrap(),0);
    for handle in [done,control,app_control,script,supervisor,session,seat_keeper]{sys::close(handle).unwrap();}
    println!("servo-window: scripted real Servo, production session/windowd, final FrameDone and cleanup PASS format={format}");0
}
