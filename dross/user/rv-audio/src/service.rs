//! Persistent owner of Cedar's HDMI audio function in the desktop. Clients speak
//! audiod's PLAY/INFO/CLOSE messages over a channel from `connect`; one clip plays
//! at a time and each ends before the next starts, so nothing can loop.
use crate::host::AudioHost;
use alloc::{sync::Arc,vec::Vec};
use audiod::{CLOSE,INFO,MESSAGE_BYTES,PLAY,Request,check_request,hdmi,reply};
use core::sync::atomic::{AtomicI32,Ordering};
use dross_abi::{MSG_HANDLES,vm};
use dross_rt::{bootstrap::Bootstrap,println,sys,thread,sync::Mutex,Error,Handle};
use rv_gpu::Framebuffer;
const SESSIONS:usize=8;
const CONTROL:u64=1<<63;
const STOP:u8=1;
const CONNECT:u8=2;
const STOPPED:i32=i32::MIN;
pub enum StartError{
    /// Audio is off; the display is unchanged and keeps working.
    Unavailable(Error),
    /// HDA stop was not proved. The caller must retain the display until a failed halt.
    Unproven(Error),
}
struct Output{codec:u8,group:hdmi::Group,route:hdmi::Route,sink:hdmi::Sink}
struct Owner(AudioHost,Output);
struct HandleGuard(Handle);
impl Drop for HandleGuard{fn drop(&mut self){let _=sys::close(self.0);}}
// One worker owns the controller and its mappings from here until stop.
unsafe impl Send for Owner{}
pub struct Service{control:HandleGuard,worker:Option<thread::JoinHandle>,stopped:Arc<AtomicI32>}
fn select(host:&mut AudioHost,display:&mut Framebuffer)->sys::Result<Output>{
    let report=host.probe()?;
    let(codec,group,route)=report.codecs.into_iter().find_map(|codec|{
        let address=codec.address;
        codec.report.groups.into_iter().find_map(|group|{
            let route=group.pcm_routes().into_iter().next()?;Some((address,group,route))
        })
    }).ok_or(Error::NotFound)?;
    let cta=display.audio_start().map_err(|e|{println!("rv-audio: HDMI setup {e}");Error::NoResources})?;
    let sink=hdmi::cta(&cta).map_err(|_|Error::InvalidArgs)?;
    if !sink.pcm48_stereo16{return Err(Error::WrongType);}
    Ok(Output{codec,group,route,sink})
}
impl Service{
    /// Start after the display's bus mastering is enabled, and stop before it is
    /// torn down: AudioHost restores the bridge commands it saves here.
    pub fn start(boot:&Bootstrap,display:&mut Framebuffer)->Result<Self,StartError>{
        if !display.audio_sink(){return Err(StartError::Unavailable(Error::NotFound));}
        let(control,server)=sys::channel_create().map_err(StartError::Unavailable)?;
        let (control,server)=(HandleGuard(control),HandleGuard(server));
        let notification=HandleGuard(sys::notify_create().map_err(StartError::Unavailable)?);
        sys::channel_bind(server.0,notification.0,CONTROL).map_err(StartError::Unavailable)?;
        let mut host=AudioHost::claim(boot,display.pci_broker()).map_err(StartError::Unavailable)?;
        let output=match select(&mut host,display){
            Ok(output)=>output,
            Err(error)=>{
                host.stop().map_err(StartError::Unproven)?;
                if let Err(restore)=display.audio_stop(){println!("rv-audio: HDMI restore {restore}");}
                return Err(StartError::Unavailable(error));
            }
        };
        let stopped=Arc::new(AtomicI32::new(STOPPED));
        let result=stopped.clone();
        // Keep recoverable ownership until thread start succeeds.
        let pending=Arc::new(Mutex::new(Some(Owner(host,output))));
        let worker_owner=pending.clone();
        let worker=thread::spawn_joinable(thread::ANY_CPU,move||{
            let owner=worker_owner.lock().take().expect("audio worker owner");
            let Owner(mut host,output)=owner;
            serve(&mut host,&output,server.0,notification.0);
            let status=match host.stop(){
                Ok(())=>{println!("rv-audio: HDA stopped, all DMA reclaimed PASS");0},
                Err(error)=>{println!("rv-audio: HDA stop {error:?}; DMA and display retained");error as i32},
            };
            result.store(status,Ordering::Release);
            drop(server);drop(notification);
        });
        let worker=match worker{
            Ok(worker)=>worker,
            Err(error)=>{
                let Owner(host,_)=pending.lock().take().expect("unstarted audio owner");
                host.stop().map_err(StartError::Unproven)?;
                if let Err(restore)=display.audio_stop(){println!("rv-audio: HDMI restore {restore}");}
                return Err(StartError::Unavailable(error));
            }
        };
        println!("rv-audio: HDMI audio service ready");
        Ok(Self{control,worker:Some(worker),stopped})
    }
    /// A new client endpoint. Each carries one PLAY at a time; see audiod::Request.
    pub fn connect(&self)->sys::Result<Handle>{
        let(client,server)=sys::channel_create()?;
        let result=sys::channel_write(self.control.0,&[CONNECT],&[server]);
        if let Err(error)=result{let _=sys::close(server);let _=sys::close(client);return Err(error);}
        Ok(client)
    }
    /// Stop within20s, including up to8 in-flight session requests and HDA reset.
    /// An error means HDA stop was not proved: retain the display.
    pub fn stop(mut self)->sys::Result<()>{
        sys::channel_write(self.control.0,&[STOP],&[])?;
        let mut worker=self.worker.take().unwrap();
        worker.wait_until(sys::after_ms(20_000))?;
        
        match self.stopped.load(Ordering::Acquire){0=>Ok(()),_=>Err(Error::NoResources)}
    }
}
fn serve(host:&mut AudioHost,output:&Output,control:Handle,notification:Handle){
    let mut sessions:[Option<Handle>;SESSIONS]=[None;SESSIONS];
    let mut failed=false;
    let mut pending=0;
    'serve:loop{
        let bits=match sys::notify_wait(notification,if pending!=0{sys::clock()}else{dross_rt::FOREVER}){
            Ok(bits)=>bits|pending,
            Err(Error::TimedOut|Error::ShouldWait)=>pending,
            Err(error)=>{println!("rv-audio: service wait {error:?}");break;}
        };
        pending=0;
        if bits&CONTROL!=0{
            let mut byte=[0u8;1];let mut handle=[Handle(0);1];
            loop{
                match sys::channel_read(control,&mut byte,&mut handle,0){
                    Ok((1,0)) if byte[0]==STOP=>break 'serve,
                    Ok((1,1)) if byte[0]==CONNECT=>match sessions.iter().position(Option::is_none){
                        Some(slot)=>{
                            if sys::channel_bind(handle[0],notification,1<<slot).is_ok(){sessions[slot]=Some(handle[0]);}else{let _=sys::close(handle[0]);}
                        }
                        // Full: closing tells this client at once.
                        None=>{let _=sys::close(handle[0]);}
                    },
                    Err(Error::TimedOut|Error::ShouldWait)=>break,
                    _=>break 'serve,
                }
            }
        }
        for slot in 0..SESSIONS{
            if bits&(1<<slot)==0{continue;}
            let Some(session)=sessions[slot] else{continue;};
            match drain(host,output,session,&mut failed){
                Drain::Closed=>{let _=sys::close(session);sessions[slot]=None;},
                Drain::More=>pending|=1<<slot,
                Drain::Empty=>{}
            }
        }
    }
    for session in sessions.into_iter().flatten(){let _=sys::close(session);}
}
enum Drain{Closed,Empty,More}
/// One request per session per turn keeps STOP observable even under client load.
fn drain(host:&mut AudioHost,output:&Output,session:Handle,failed:&mut bool)->Drain{
    let mut bytes=[0u8;MESSAGE_BYTES+1];let mut handles=[Handle(0);MSG_HANDLES];
    {
        let(n,nh)=match sys::channel_read(session,&mut bytes,&mut handles,0){
            Ok(v)=>v,
            Err(Error::TimedOut|Error::ShouldWait)=>return Drain::Empty,
            Err(_)=>return Drain::Closed,
        };
        let id=if n>=16{u64::from_le_bytes(bytes[8..16].try_into().unwrap())}else{0};
        let outcome=check_request(&bytes[..n],nh,sys::clock()).and_then(|r|run(host,output,r,handles[0],failed));
        for &handle in &handles[..nh]{let _=sys::close(handle);}
        let closing=matches!(Request::decode(&bytes[..n]),Some(r) if r.op==CLOSE);
        let(status,frames)=match outcome{Ok(frames)=>(0,frames),Err(error)=>(error as i32,0)};
        if sys::channel_write(session,&reply(id,status,frames),&[]).is_err() || closing{return Drain::Closed;}
        Drain::More
    }
}
fn run(host:&mut AudioHost,output:&Output,request:Request,memory:Handle,failed:&mut bool)->sys::Result<u32>{
    match request.op{
        INFO|CLOSE=>return Ok(0),
        PLAY=>{}
        _=>return Err(Error::InvalidArgs),
    }
    if *failed{return Err(Error::NoResources);}
    let len=request.frames as u64*4;
    if sys::mem_size(memory)?<len{return Err(Error::OutOfRange);}
    let mapped=len.next_multiple_of(4096);
    let at=sys::vm_map(memory,0,mapped,0,vm::READ)?;
    let mut data=Vec::new();
    let reserved=data.try_reserve_exact(len as usize);
    if reserved.is_ok(){
        // SAFETY: the read mapping covers len bytes until the unmap below.
        data.extend_from_slice(unsafe{core::slice::from_raw_parts(at as *const u8,len as usize)});
    }
    sys::vm_unmap(at,mapped)?;
    reserved.map_err(|_|Error::NoMemory)?;
    // SAFETY: this worker holds the display's AFMT active for the validated sink
    // until stop; Display drops the framebuffer only after that succeeds.
    let played=unsafe{
        host.prepare_pcm(output.codec,&output.group,&output.route,&output.sink,&data,request.deadline)
            .and_then(|_|host.play_prepared(request.deadline))
    };
    // Any hardware failure ends playback for this boot; RUN is already off.
    if played.is_err(){*failed=true;}
    played
}
/// Send one finite clip as PLAY. The reply arrives once it has stopped.
pub fn send_clip(client:Handle,id:u64,data:&[u8])->sys::Result<()>{
    let frames=(data.len()/4)as u32;
    let len=(data.len()as u64).next_multiple_of(4096);
    let memory=HandleGuard(sys::mem_create(len,0)?);
    let at=sys::vm_map(memory.0,0,len,0,vm::READ|vm::WRITE)?;
    // SAFETY: fresh private mapping of at least data.len() bytes.
    unsafe{core::ptr::copy_nonoverlapping(data.as_ptr(),at as *mut u8,data.len());}
    sys::vm_unmap(at,len)?;
    let request=Request{op:PLAY,id,deadline:sys::after_ms(2000),frames};
    sys::channel_write(client,&request.encode(),&[memory.0])?;
    // A successful channel write moves the attached handle out of this table.
    core::mem::forget(memory);
    Ok(())
}
