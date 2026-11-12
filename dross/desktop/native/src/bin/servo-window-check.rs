//! CPU-only integration controller. The browser never receives these display/seat handles.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::ToString;
use dross_rt::{Handle, bootstrap::{self, Bootstrap, Builder}, sys, println};
use oscar_desktop::protocol::{Input, KeyState, Message, Packet};
dross_rt::main!(main);
const WIDTH: usize = 1024;
const HEIGHT: usize = 768;
// Production Server's first-window placement, then title and browser chrome.
const PAGE_X: usize = 78 + 3;
const PAGE_Y: usize = 42 + 24 + 88;
fn pause(ms:u64) { let until=sys::after_ms(ms);while sys::clock()<until {sys::yield_now();} }
fn input(channel:Handle,event:Input) {
    sys::channel_write(channel,&Packet::new(0,0,Message::Input(event)).encode().unwrap(),&[]).unwrap();
}
fn click(channel:Handle,x:i32,y:i32) {
    input(channel,Input::Pointer{x,y,down:false});
    input(channel,Input::Pointer{x,y,down:true});
    input(channel,Input::Pointer{x,y,down:false});
}
fn pixel(at:u64,x:usize,y:usize)->u32 {
    assert!(x<WIDTH && y<HEIGHT);
    unsafe{((at as *const u32).add(y*WIDTH+x)).read_volatile() & 0xffffff}
}
fn marker(at:u64,color:u32) -> bool {
    (190..230).all(|y| (34..74).all(|x| pixel(at,PAGE_X+x,PAGE_Y+y)==color))
}
fn wait_marker(at:u64,color:u32) {
    let until=sys::after_ms(25000);
    let mut stable=0;
    while sys::clock()<until {
        if marker(at,color) { stable+=1;if stable==3 {return;} }else{stable=0;}
        pause(20);
    }
    panic!("real window page marker did not become {color:x}");
}
fn main(h:Handle)->i32 {
    let b=Bootstrap::read(h).unwrap();sys::close(h).unwrap();
    let size=(WIDTH*HEIGHT*4) as u64;
    let framebuffer=sys::mem_create(size,0).unwrap();
    let at=sys::vm_map(framebuffer,0,size,0,dross_rt::abi::vm::READ).unwrap();
    let (input_end,seat)=sys::channel_create().unwrap();
    let (control,lifetime)=sys::channel_create().unwrap();
    let (server,client)=sys::channel_create().unwrap();
    let boot=Builder::default().handle("display",sys::dup(framebuffer,dross_rt::abi::rights::ALL).unwrap())
        .handle("input",seat).handle("control",lifetime).handle("client/browser",server)
        .value("width",&WIDTH.to_string()).value("height",&HEIGHT.to_string())
        .value("stride",&WIDTH.to_string()).value("format","bgr");
    let windowd=bootstrap::spawn(b.handle("windowd").unwrap(),"oscar-windowd",boot,u64::MAX).unwrap();
    let (session,child_session)=sys::channel_create().unwrap();
    let mut boot=Builder::default().handle("child",b.handle("browser").unwrap())
        .handle("session-control",child_session).handle("window",client)
        .value("child-name","oscar-browser-window").value("run-ms","45000")
        .value("arg","--software").value("arg","--window-fixture")
        .value("boot-epoch",b.value("boot-epoch").unwrap());
    for role in ["asset/tls-roots","font/noto-sans","font/noto-sans-bold"] {
        boot=boot.handle(role,b.handle(role).unwrap());
    }
    for (name,value) in &b.values {
        if name.starts_with("font-bytes/") || name.starts_with("font-sha256/") ||
           name.starts_with("asset-bytes/") || name.starts_with("asset-sha256/") {
            boot=boot.value(name,value);
        }
    }
    let supervisor=bootstrap::spawn(b.handle("supervisor").unwrap(),"oscar-native-supervisor",boot,u64::MAX).unwrap();
    wait_marker(at,0xff0000);
    let mut ink=0;
    for y in 24..64 {for x in 24..220 {if pixel(at,PAGE_X+x,PAGE_Y+y)==0x111111 {ink+=1;}}}
    assert!(ink>100,"public font text missing from the real page: {ink}");
    println!("servo-window: real WebView text and completed CPU window composition PASS ink={ink}");
    click(input_end,(PAGE_X+140) as i32,(PAGE_Y+120) as i32);
    for state in [KeyState::Press,KeyState::Release] {
        input(input_end,Input::SeatKey{usage:4,state,modifiers:0});
    }
    wait_marker(at,0x00ff00);
    println!("servo-window: trusted pointer focus and actual DOM keyboard input PASS");
    click(input_end,(PAGE_X+360) as i32,(PAGE_Y+120) as i32);
    wait_marker(at,0x0000ff);
    println!("servo-window: actual DOM pointer click PASS");
    // Drag the production window's lower right corner from 800x600 to 600x500.
    input(input_end,Input::Pointer{x:882,y:667,down:false});
    input(input_end,Input::Pointer{x:882,y:667,down:true});
    input(input_end,Input::Pointer{x:682,y:567,down:true});
    input(input_end,Input::Pointer{x:682,y:567,down:false});
    // The resize handler changes the marker only after the real JS resize event.
    wait_marker(at,0xffff00);
    println!("servo-window: Configure, WebView resize and completed replacement frame PASS");
    // Close using the production window manager, rather than killing its owner.
    click(input_end,78+600+6-13,42+10);
    assert_eq!(sys::process_wait(supervisor,sys::after_ms(10000)).unwrap(),0);
    sys::close(supervisor).unwrap();sys::close(session).unwrap();
    sys::close(control).unwrap();
    assert_eq!(sys::process_wait(windowd,sys::after_ms(3000)).unwrap(),0);
    sys::close(windowd).unwrap();sys::close(input_end).unwrap();
    sys::vm_unmap(at,size).unwrap();sys::close(framebuffer).unwrap();
    println!("servo-window: close, final FrameDone, supervised engine/context/fault cleanup PASS");
    0
}
