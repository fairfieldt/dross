#![no_std]
#![no_main]
extern crate alloc;
use audiod::{hdmi,pcm};
use dross_rt::{deadline::Duration,println,sys,thread,Error,Handle};
use rv_audio::host::AudioHost;
dross_rt::main!(main);
const AUDIT_FRAMES:u32=24000;
/// Source-side playback timing: how LPIB advanced against the kernel clock.
struct Timing{first:Option<(u64,u32)>,moved:Option<(u64,u32)>,last:(u64,u32),clip:Option<(u64,u32)>,polls:u32,max_poll_ns:u64,max_step:u32,backward:u32,status:u8}
impl Timing{
    fn new()->Self{Self{first:None,moved:None,last:(0,0),clip:None,polls:0,max_poll_ns:0,max_step:0,backward:0,status:0}}
    fn sample(&mut self,at:u64,position:u32,status:u8){
        if self.first.is_none(){self.first=Some((at,position));}
        if self.polls!=0{
            self.max_poll_ns=self.max_poll_ns.max(at-self.last.0);
            if position<self.last.1{self.backward+=1;}else{self.max_step=self.max_step.max(position-self.last.1);}
        }
        if self.moved.is_none()&&position!=0{self.moved=Some((at,position));}
        if self.clip.is_none()&&position>=AUDIT_FRAMES*4{self.clip=Some((at,position));}
        self.last=(at,position);self.polls+=1;self.status|=status;
    }
    fn report(&self,clip_bytes:u32){
        let(start,_)=self.first.unwrap_or_default();let(moved,from)=self.moved.unwrap_or_default();let(end,to)=self.clip.unwrap_or_default();
        let span=end.saturating_sub(moved).max(1);
        let hz=(to.saturating_sub(from)as u64/4)*1_000_000_000_000/span;
        println!("rv-audio-tone: timing RUN-to-motion {} us, clip {clip_bytes} bytes in {} us, LPIB rate {}.{:03} Hz",moved.saturating_sub(start)/1000,span/1000,hz/1000,hz%1000);
        println!("rv-audio-tone: timing polls {}, longest poll gap {} us, largest LPIB step {} bytes, backward steps {}, final LPIB {}, SDSTS seen {:#x}",self.polls,self.max_poll_ns/1000,self.max_step,self.backward,self.last.1,self.status);
    }
}
fn main(channel:Handle)->i32{rv_gpu::run(channel,test)}
fn test(framebuffer:Option<rv_gpu::Framebuffer>,resources:rv_gpu::BootResources)->i32{
    let Some(mut display)=framebuffer else{println!("rv-audio-tone: no display");return 1;};
    let mut host=match AudioHost::claim(resources.platform,display.pci_broker()){
        Ok(h)=>h,Err(e)=>{println!("rv-audio-tone: HDA claim {e:?}");return 1;},
    };
    let played=(||{
        let report=host.probe()?;
        let mut selected=None;
        for codec in report.codecs{
            for group in codec.report.groups{
                if let Some(route)=group.pcm_routes().into_iter().next(){selected=Some((codec.address,group,route));break;}
            }
            if selected.is_some(){break;}
        }
        let(codec,group,route)=selected.ok_or(Error::NotFound)?;
        let cta=display.audio_start().map_err(|e|{println!("rv-audio-tone: HDMI setup {e}");Error::NoResources})?;
        let sink=hdmi::cta(&cta).map_err(|_|Error::InvalidArgs)?;
        if !sink.pcm48_stereo16{return Err(Error::WrongType);}
        let data=pcm::tone(AUDIT_FRAMES).ok_or(Error::NoMemory)?;
        // The GPU owner retains its configured AFMT throughout prepare,RUN and
        // drain; the sink proof comes from this display's actual CTA block.
        let frames=unsafe{host.prepare_pcm(codec,&group,&route,&sink,&data,sys::after_ms(1000))?};
        println!("rv-audio-tone: prepared codec{codec} pin{} converter{} frames={frames}",route.pin,route.converter);
        if let Ok(status)=display.audio_status(){println!("rv-audio-tone: configured AFMT {status:?}");}
        println!("rv-audio-tone: capture ready");
        thread::sleep(Duration::from_secs(4));
        let mut timing=Timing::new();
        let done=unsafe{host.play_observed(sys::after_ms(1500),|at,position,status|timing.sample(at,position,status))?};
        if done!=frames{return Err(Error::InvalidArgs);}
        timing.report(frames*4);
        println!("rv-audio-tone: finite PCM {done} frames,48000Hz,stereo16,left440/right660 PASS");
        let status=display.audio_status().map_err(|_|Error::NoResources)?;
        println!("rv-audio-tone: completed AFMT {status:?}");
        if status.hdmi&(1<<16|1<<20)!=0{return Err(Error::NoResources);}
        Ok(())
    })();
    let mut result=match played{Ok(())=>0,Err(e)=>{println!("rv-audio-tone: playback {e:?}");1}};
    // On an unproven HDA stop even Framebuffer Drop's automatic rollback must
    // be suppressed. Retain display ownership and pinned backing for failure halt.
    match rv_audio::finish_after_hda_stop(display,host.stop(),|display|{
        println!("rv-audio-tone: HDA stopped, all DMA reclaimed PASS");
        display.audio_stop()
    }){
        Err(e)=>{println!("rv-audio-tone: HDA stop {e:?}; DMA and display retained");return 1;},
        Ok(Ok(()))=>println!("rv-audio-tone: AFMT and DVI mode restored PASS"),
        Ok(Err(e))=>{println!("rv-audio-tone: HDMI restore {e}");result=1;},
    }
    if result==0 {println!("rv-audio-tone: finite PCM, HDA reset and display restoration PASS");}
    result
}
