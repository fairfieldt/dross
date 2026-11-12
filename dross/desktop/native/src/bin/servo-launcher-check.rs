//! CPU-only ordinary-launcher gate for the production session/windowd and trusted script.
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
    let(launcher_window,relay_launcher)=sys::channel_create().unwrap();
    let(launcher_stop,script_stop)=sys::channel_create().unwrap();
    let(done,script_done)=sys::channel_create().unwrap();
    let mut boot=Builder::default().handle("display",sys::dup(framebuffer,dross_rt::abi::rights::ALL).unwrap())
        .handle("input",seat).handle("shutdown",lifetime).handle("launcher",session_window)
        .handle("module/oscar-windowd",b.handle("windowd").unwrap()).value("app","none")
        .value("width",&width.to_string()).value("height",&height.to_string())
        .value("stride",&stride.to_string()).value("offset",&offset.to_string()).value("format",format);
    let session=bootstrap::spawn(b.handle("session").unwrap(),"oscar-session",boot,u64::MAX).unwrap();
    boot=Builder::default().handle("framebuffer",sys::dup(framebuffer,dross_rt::abi::rights::READ|dross_rt::abi::rights::MAP|dross_rt::abi::rights::DUPLICATE|dross_rt::abi::rights::TRANSFER).unwrap())
        .handle("seat",input).handle("windowd",relay_windowd).handle("launcher",relay_launcher).handle("control",script_stop).handle("done",script_done).value("launch","browser")
        .value("width",&width.to_string()).value("height",&height.to_string()).value("stride",&stride.to_string())
        .value("offset",&offset.to_string()).value("format",format).value("boot-epoch",b.value("boot-epoch").unwrap());
    // A network page: the script expects its title, and may only load it.
    for name in ["page-title","flow"]{if let Some(value)=b.value(name){boot=boot.value(name,value);}}
    let script=bootstrap::spawn(b.handle("script").unwrap(),"servo-window-script",boot,u64::MAX).unwrap();
    sys::close(framebuffer).unwrap();
    boot=Builder::default().handle("module/oscar-browser-window",b.handle("browser").unwrap())
        .handle("module/oscar-native-supervisor",b.handle("supervisor").unwrap())
        .handle("windowd",launcher_window).handle("control",launcher_stop)
        .value("start","browser").value("gpu-software","1")
        .value("boot-epoch",b.value("boot-epoch").unwrap());
    // With `browser-url`, the page comes over the guest's network: the launcher gets the broker
    // view to connect the browser, and the one resolver channel as the browser's grant.
    boot=match b.value("browser-url"){Some(url)=>boot.value("browser-url",url),None=>boot.value("browser-page","fixture")};
    if let Some(services)=b.handle("services"){boot=boot.handle("services",services);}
    if let Some(resolver)=b.handle("resolver"){boot=boot.handle("grant/oscar-browser-window/resolver",resolver);}
    for role in ["asset/tls-roots","font/noto-sans","font/noto-sans-bold"]{boot=boot.handle(role,b.handle(role).unwrap());}
    for(name,value)in &b.values{if name.starts_with("font-bytes/")||name.starts_with("font-sha256/")||name.starts_with("asset-bytes/")||name.starts_with("asset-sha256/"){boot=boot.value(name,value);}}
    let launcher=bootstrap::spawn(b.handle("launcher").unwrap(),"oscar-launcher",boot,u64::MAX).unwrap();
    let expected=b"servo-window-interaction-v1";
    let mut bytes=[0;64];assert_eq!(sys::channel_read(done,&mut bytes,&mut[],sys::after_ms(70000)).unwrap(),(expected.len(),0));
    assert_eq!(&bytes[..expected.len()],expected);
    assert_eq!(sys::process_wait(script,sys::after_ms(3000)).unwrap(),0);
    assert_eq!(sys::process_wait(launcher,sys::after_ms(10000)).unwrap(),0);
    sys::channel_write(control,b"stop",&[]).unwrap();
    assert_eq!(sys::channel_read(control,&mut bytes,&mut[],sys::after_ms(3000)).unwrap(),(8,0));
    assert_eq!(i64::from_le_bytes(bytes[..8].try_into().unwrap()),0);
    assert_eq!(sys::process_wait(session,sys::after_ms(3000)).unwrap(),0);
    for handle in [done,control,script,launcher,session,seat_keeper]{sys::close(handle).unwrap();}
    println!("servo-launcher: ordinary launcher, real Servo, production session/windowd, final FrameDone and cleanup PASS format={format}");0
}
