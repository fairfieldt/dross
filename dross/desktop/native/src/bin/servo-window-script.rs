//! Private bounded acceptance actor. Only the CPU compositor writes the display.
#![no_std]
#![no_main]
extern crate alloc;
#[path="../window_script.rs"]mod proof;
use alloc::{collections::VecDeque};
use dross_rt::{Error,Handle,bootstrap::Bootstrap,deadline::Deadline,owned::{Channel,Memory,Message,OwnedHandle},sys,println};
use oscar_desktop::protocol::{Input,KeyState,Packet};
use proof::{Display,Phase,Proof,PAGE_X,PAGE_Y};
dross_rt::main!(main);
fn take(b:&mut Bootstrap,name:&str)->OwnedHandle {
    let i=b.handles.iter().position(|(k,_)|k==name).expect("script capability");
    unsafe{OwnedHandle::from_raw(b.handles.swap_remove(i).1)}
}
fn channel(b:&mut Bootstrap,name:&str,rights:u32)->Channel {
    let h=take(b,name);sys::channel_progress(h.as_handle().as_raw()).expect("script channel type");
    let h=unsafe{Channel::from_raw(h.into_raw())};let grant=h.try_duplicate(rights).unwrap();drop(h);grant
}
fn flush(to:&Channel,q:&mut VecDeque<Message>)->Result<(),Error>{
    while let Some(m)=q.pop_front(){match to.try_send(m){Ok(())=>{},Err(e)if e.error==Error::ShouldWait=>{q.push_front(e.message);break},Err(e)=>return Err(e.error)}}Ok(())
}
fn queue(q:&mut VecDeque<Message>,m:Message){assert!(q.len()<32,"script relay backlog");q.push_back(m);}
fn event(q:&mut VecDeque<Message>,i:Input){let bytes=Packet::new(0,0,oscar_desktop::protocol::Message::Input(i)).encode().unwrap();queue(q,Message::try_from_bytes(&bytes).unwrap());}
fn click(q:&mut VecDeque<Message>,x:i32,y:i32){for down in [false,true,false]{event(q,Input::Pointer{x,y,down});}}
fn sample(d:&Display,at:u64,x:u32,y:u32)->u32{let offset=d.pixel_offset(x,y).unwrap();unsafe{((at as *const u8).add(offset)as *const u32).read_volatile()}}
fn colored(d:&Display,at:u64,phase:Phase)->bool {
    let (r,g,b)=match phase{Phase::Initial=>(255,0,0),Phase::Key=>(0,255,0),Phase::Click=>(0,0,255),Phase::Resize=>(255,255,0),_=>return false};
    (190..230).all(|y|(34..74).all(|x|d.color(sample(d,at,PAGE_X+x,PAGE_Y+y),r,g,b)))
}
fn main(h:Handle)->i32 {
    let mut b=Bootstrap::read(h).unwrap();sys::close(h).unwrap();
    assert_eq!(b.handles.len(),5);let roles=["framebuffer","seat","windowd","browser","done"];
    assert!(b.handles.iter().enumerate().all(|(i,(n,raw))|roles.contains(&n.as_str()) && !b.handles[..i].iter().any(|(other,r)|other==n||r==raw)));
    for (i,(key,_)) in b.values.iter().enumerate(){assert!(["program","boot-epoch","width","height","stride","offset","format"].contains(&key.as_str())&&!b.values[..i].iter().any(|(k,_)|k==key));}
    assert!(b.value_u64("boot-epoch").is_some_and(|v|v>0));
    let raw=take(&mut b,"framebuffer").try_into_memory().unwrap();
    let display=Display{width:b.value_u64("width").unwrap().try_into().unwrap(),height:b.value_u64("height").unwrap().try_into().unwrap(),stride:b.value_u64("stride").unwrap().try_into().unwrap(),offset:b.value_u64("offset").unwrap_or(0),bytes:raw.size().unwrap(),format:match b.value("format").unwrap(){"bgr"=>bootinfo::PixelFormat::Bgr,"rgb"=>bootinfo::PixelFormat::Rgb,"x2r10g10b10"=>bootinfo::PixelFormat::Bgr10,_=>panic!("script pixel format")}};
    display.validate().unwrap();let memory:Memory=raw.try_duplicate(dross_rt::abi::rights::READ|dross_rt::abi::rights::MAP).unwrap();drop(raw);
    assert!(matches!(sys::vm_map(memory.as_handle().as_raw(),0,display.bytes,0,3),Err(Error::AccessDenied)),"script display became writable");
    let mapping=memory.map(0,display.bytes,dross_rt::abi::vm::READ).unwrap();let at=mapping.address();
    let rw=dross_rt::abi::rights::READ|dross_rt::abi::rights::WRITE|dross_rt::abi::rights::WAIT|dross_rt::abi::rights::TRANSFER;
    let seat=channel(&mut b,"seat",dross_rt::abi::rights::WRITE);
    let done=channel(&mut b,"done",dross_rt::abi::rights::WRITE);
    assert!(matches!(seat.receive(Deadline::IMMEDIATE),Err(Error::AccessDenied)));
    assert!(matches!(done.receive(Deadline::IMMEDIATE),Err(Error::AccessDenied)));
    assert!(matches!(memory.try_duplicate(dross_rt::abi::rights::ALL),Err(Error::AccessDenied)));
    let browser=channel(&mut b,"browser",rw);let windowd=channel(&mut b,"windowd",rw);
    assert!(b.handles.is_empty());let mut state=Proof::new();let(mut to_server,mut to_client,mut inputs)=(VecDeque::new(),VecDeque::new(),VecDeque::new());
    let mut peer_closed=false;let started=sys::clock();let mut deadline=sys::after_ms(20000);let mut stable=0;
    loop {
        assert!(sys::clock()<deadline && sys::clock().saturating_sub(started)<65_000_000_000,"script deadline phase={:?} acks={} title={}",state.phase,state.acknowledgements,state.title);
        for _ in 0..16 {match browser.receive(Deadline::IMMEDIATE){
            Ok(m)=>{let p=Packet::decode(m.bytes()).expect("script client packet");state.client(&p,m.remaining_handles()).unwrap();queue(&mut to_server,m);},
            Err(Error::ShouldWait|Error::TimedOut)=>break,
            Err(Error::PeerClosed)=>{assert!(state.close_sent,"browser closed before title-bar protocol");peer_closed=true;break},Err(e)=>panic!("script browser receive {e:?}")}}
        flush(&windowd,&mut to_server).expect("script windowd forward");
        for _ in 0..16 {match windowd.receive(Deadline::IMMEDIATE){
            Ok(m)=>{let p=Packet::decode(m.bytes()).expect("script server packet");state.server(&p,m.remaining_handles()).unwrap();if !peer_closed{queue(&mut to_client,m);}},
            Err(Error::ShouldWait|Error::TimedOut)=>break,Err(e)=>panic!("script windowd receive {e:?}")}}
        if let Err(e)=flush(&browser,&mut to_client){assert!(e==Error::PeerClosed&&state.close_sent);to_client.clear();peer_closed=true;}
        flush(&seat,&mut inputs).expect("script seat forward");
        if state.phase==Phase::Close && state.closed && peer_closed && to_server.is_empty() && to_client.is_empty() && inputs.is_empty(){
            state.finish(peer_closed).unwrap();println!("servo-script: title-bar close and final FrameDone PASS acks={} configured_acks={}",state.acknowledgements,state.resize_acknowledgements);
            break;
        }
        if state.ready() && colored(&display,at,state.phase) && inputs.is_empty(){stable+=1;}else{stable=0;}
        if stable>=3 {
            let phase=state.phase;
            match phase {
                Phase::Initial=>{
                    let ink=(24..64).flat_map(|y|(24..220).map(move|x|(x,y))).filter(|&(x,y)|display.color(sample(&display,at,PAGE_X+x,PAGE_Y+y),17,17,17)).count();assert!(ink>100,"script public-font text absent");
                    println!("servo-script: real page text and initial FrameDone PASS ink={ink}");
                    click(&mut inputs,(PAGE_X+140)as i32,(PAGE_Y+120)as i32);for key in [KeyState::Press,KeyState::Release]{event(&mut inputs,Input::SeatKey{usage:4,state:key,modifiers:0});}
                }
                Phase::Key=>{println!("servo-script: DOM exact keyboard a and completed green frame PASS");click(&mut inputs,(PAGE_X+360)as i32,(PAGE_Y+120)as i32);}
                Phase::Click=>{println!("servo-script: DOM pointer click and completed blue frame PASS");for(x,y,down)in[(882,667,false),(882,667,true),(682,567,true),(682,567,false)]{event(&mut inputs,Input::Pointer{x,y,down});}}
                Phase::Resize=>{println!("servo-script: real Configure 600x500, PresentConfigured/FrameDone and yellow frame PASS");click(&mut inputs,78+600+6-13,42+10);}
                _=>panic!("script phase"),
            }
            state.advance().unwrap();deadline=sys::after_ms(15000);stable=0;
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(20));
    }
    drop(browser);drop(windowd);drop(seat);drop(mapping);drop(memory);
    done.try_send(Message::try_from_bytes(proof::DONE).unwrap()).unwrap();println!("servo-script: bounded interaction acceptance PASS");0
}
