//! Private bounded acceptance actor. It reads the boot framebuffer, or with a
//! `view` channel the surface DCP shows for a compositor that scans out.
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
/// The compositor's scanout surface from apple-dcpd's view channel, read-only,
/// once a compositor holds it (ENODEV until then).
fn shown(view:OwnedHandle)->(Memory,Display){
    let ch=view.as_handle().as_raw();let started=sys::clock();
    let mut request=[0u8;8];request[..4].copy_from_slice(&3u32.to_le_bytes());
    loop{
        assert!(sys::clock().saturating_sub(started)<20_000_000_000,"script view: no compositor surface");
        sys::channel_write(ch,&request,&[]).expect("script view request");
        let(mut bytes,mut handles)=([0u8;48],[Handle(0);1]);
        let(n,nh)=sys::channel_read(ch,&mut bytes,&mut handles,sys::after_ms(1000)).expect("script view reply");
        let status=i64::from_le_bytes(bytes[..8].try_into().unwrap());
        if status==-19&&nh==0{let mut idle=[0u8;8];let _=sys::channel_read(ch,&mut idle,&mut [],sys::after_ms(100));continue;}
        assert!(status==0&&n==48&&nh==1,"script view reply status={status}");
        let word=|i:usize|u32::from_le_bytes(bytes[8+i*4..12+i*4].try_into().unwrap());
        let total=u64::from_le_bytes(bytes[40..48].try_into().unwrap());
        let memory=unsafe{OwnedHandle::from_raw(handles[0])}.try_into_memory().unwrap();
        println!("servo-script: reading the DCP scanout surface {}x{}",word(1),word(2));
        return(memory,Display{width:word(1),height:word(2),stride:word(3),offset:0,bytes:total,format:bootinfo::PixelFormat::Bgr});
    }
}
fn queue(q:&mut VecDeque<Message>,m:Message){assert!(q.len()<32,"script relay backlog");q.push_back(m);}
fn event(q:&mut VecDeque<Message>,i:Input){let bytes=Packet::new(0,0,oscar_desktop::protocol::Message::Input(i)).encode().unwrap();queue(q,Message::try_from_bytes(&bytes).unwrap());}
fn click(q:&mut VecDeque<Message>,x:i32,y:i32){for down in [false,true,false]{event(q,Input::Pointer{x,y,down});}}
fn sample(d:&Display,at:u64,x:u32,y:u32)->u32{let offset=d.pixel_offset(x,y).unwrap();unsafe{((at as *const u8).add(offset)as *const u32).read_volatile()}}
fn colored(d:&Display,at:u64,phase:Phase)->bool {
    let (r,g,b)=match phase{Phase::Initial=>(255,0,0),Phase::Key=>(0,255,0),Phase::Click=>(0,0,255),Phase::Resize=>(255,255,0),_=>return false};
    (190..230).all(|y|(34..74).all(|x|d.color(sample(d,at,PAGE_X+x,PAGE_Y+y),r,g,b)))
}
/// Any page: how many sampled points of its area differ from its bottom corner's background.
fn drawn(d:&Display,at:u64)->usize {
    let background=sample(d,at,PAGE_X+400,PAGE_Y+400);
    (0..300).step_by(2).flat_map(|y|(0..700).step_by(2).map(move|x|(x,y))).filter(|&(x,y)|sample(d,at,PAGE_X+x,PAGE_Y+y)!=background).count()
}
// Observe the ordinary launcher's real APPC registration. Replace only its
// transferred endpoint with a connected relay pair; retain both genuine ends.
// ACTV replies and all other launcher packets are forwarded unchanged.
fn launched(windowd:&Channel,launcher:&Channel)->(Channel,Channel) {
    let until=sys::after_ms(20000);let(mut to_server,mut to_client)=(VecDeque::new(),VecDeque::new());
    loop {
        assert!(sys::clock()<until,"ordinary launcher APPC deadline");
        match launcher.receive(Deadline::IMMEDIATE) {
            Ok(mut message)=>{
                if message.bytes()==b"APPCoscar-browser-window" {
                    assert_eq!(message.remaining_handles(),1);
                    let original=message.take_handle(0).unwrap();
                    sys::channel_progress(original.as_handle().as_raw()).unwrap();
                    let browser=unsafe{Channel::from_raw(original.into_raw())};
                    let (server,relay)=Channel::pair().unwrap();
                    let mut registration=Message::try_from_bytes(message.bytes()).unwrap();
                    registration.try_push_handle(server.into_untyped()).unwrap();queue(&mut to_server,registration);
                    while !to_server.is_empty(){flush(windowd,&mut to_server).unwrap();assert!(sys::clock()<until);dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));}
                    assert!(to_client.is_empty());
                    println!("servo-script: ordinary launcher APPC registration PASS");
                    return (browser,relay);
                }
                assert_eq!(message.remaining_handles(),0);
                assert_eq!(message.bytes(),b"ACTVoscar-browser-window");queue(&mut to_server,message);
            },
            Err(Error::ShouldWait|Error::TimedOut)=>{},Err(e)=>panic!("launcher relay {e:?}"),
        }
        flush(windowd,&mut to_server).unwrap();
        match windowd.receive(Deadline::IMMEDIATE){
            Ok(message)=>{assert_eq!(message.remaining_handles(),0);assert_eq!(message.bytes(),b"ACTV\0");queue(&mut to_client,message);},
            Err(Error::ShouldWait|Error::TimedOut)=>{},Err(e)=>panic!("windowd launcher relay {e:?}"),
        }
        flush(launcher,&mut to_client).unwrap();
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
    }
}
fn main(h:Handle)->i32 {
    let mut b=Bootstrap::read(h).unwrap();sys::close(h).unwrap();
    let launch=b.value("launch")==Some("browser");
    let roles:&[&str]=if launch {&["framebuffer","seat","windowd","launcher","control","done"]}else{&["framebuffer","seat","windowd","browser","done"]};
    let viewing=b.handles.iter().any(|(n,_)|n=="view");
    assert_eq!(b.handles.len(),roles.len()+usize::from(viewing));
    assert!(b.handles.iter().enumerate().all(|(i,(n,raw))|(roles.contains(&n.as_str())||n=="view") && !b.handles[..i].iter().any(|(other,r)|other==n||r==raw)));
    for (i,(key,_)) in b.values.iter().enumerate(){assert!(["program","boot-epoch","width","height","stride","offset","format","launch","page-title","flow"].contains(&key.as_str())&&!b.values[..i].iter().any(|(k,_)|k==key));}
    assert!(b.value_u64("boot-epoch").is_some_and(|v|v>0));
    let raw=take(&mut b,"framebuffer").try_into_memory().unwrap();
    let display=Display{width:b.value_u64("width").unwrap().try_into().unwrap(),height:b.value_u64("height").unwrap().try_into().unwrap(),stride:b.value_u64("stride").unwrap().try_into().unwrap(),offset:b.value_u64("offset").unwrap_or(0),bytes:raw.size().unwrap(),format:match b.value("format").unwrap(){"bgr"=>bootinfo::PixelFormat::Bgr,"rgb"=>bootinfo::PixelFormat::Rgb,"x2r10g10b10"=>bootinfo::PixelFormat::Bgr10,_=>panic!("script pixel format")}};
    display.validate().unwrap();let mut memory:Memory=raw.try_duplicate(dross_rt::abi::rights::READ|dross_rt::abi::rights::MAP).unwrap();drop(raw);
    let mut display=display;
    if viewing{let(m,d)=shown(take(&mut b,"view"));d.validate().unwrap();memory=m;display=d;}
    assert!(matches!(sys::vm_map(memory.as_handle().as_raw(),0,display.bytes,0,3),Err(Error::AccessDenied)),"script display became writable");
    let mapping=memory.map(0,display.bytes,dross_rt::abi::vm::READ).unwrap();let at=mapping.address();
    let rw=dross_rt::abi::rights::READ|dross_rt::abi::rights::WRITE|dross_rt::abi::rights::WAIT|dross_rt::abi::rights::TRANSFER;
    let seat=channel(&mut b,"seat",dross_rt::abi::rights::WRITE);
    let done=channel(&mut b,"done",dross_rt::abi::rights::WRITE);
    assert!(matches!(seat.receive(Deadline::IMMEDIATE),Err(Error::AccessDenied)));
    assert!(matches!(done.receive(Deadline::IMMEDIATE),Err(Error::AccessDenied)));
    assert!(matches!(memory.try_duplicate(dross_rt::abi::rights::ALL),Err(Error::AccessDenied)));
    let server=channel(&mut b,"windowd",rw);
    let mut links=None;let mut control=None;
    let (browser,windowd)=if launch {
        let launcher=channel(&mut b,"launcher",rw);control=Some(channel(&mut b,"control",rw));
        let pair=launched(&server,&launcher);links=Some((server,launcher));pair
    }else{(channel(&mut b,"browser",rw),server)};
    assert!(b.handles.is_empty());let mut state=Proof::new();
    if let Some(title)=b.value("page-title"){assert!(!title.is_empty()&&title.len()<=128,"script page title");state.expected=title.replace("%20"," ");}
    state.load_only=match b.value("flow"){None|Some("full")=>false,Some("load")=>true,_=>panic!("script flow")};
    println!("servo-script: expecting page title={:?} flow={}",state.expected,if state.load_only{"load"}else{"full"});let(mut to_server,mut to_client,mut inputs)=(VecDeque::new(),VecDeque::new(),VecDeque::new());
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
        if state.ready() && (if state.load_only {drawn(&display,at)>100} else {colored(&display,at,state.phase)}) && inputs.is_empty(){stable+=1;}else{stable=0;}
        if stable>=3 {
            let phase=state.phase;
            match phase {
                Phase::Initial if state.load_only=>{
                    let ink=drawn(&display,at);
                    println!("servo-script: page title {:?} and completed frame PASS ink={ink}",state.title);
                    click(&mut inputs,78+state.width() as i32+6-13,42+10);
                }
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
    if let Some(control)=control {
        // The ordinary launcher ACK follows real wait/reap of its supervisor.
        control.try_send(Message::try_from_bytes(b"stop").unwrap()).unwrap();
        let reply=control.receive(Deadline::from_now(dross_rt::deadline::Duration::from_secs(20))).unwrap();
        assert_eq!(reply.remaining_handles(),0);assert_eq!(reply.bytes(),&0i64.to_le_bytes());
        println!("servo-script: ordinary launcher supervised retirement PASS");
    }
    drop(links);
    done.try_send(Message::try_from_bytes(proof::DONE).unwrap()).unwrap();println!("servo-script: bounded interaction acceptance PASS");0
}
