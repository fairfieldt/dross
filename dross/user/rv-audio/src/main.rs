#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{bootstrap::Bootstrap,println,Handle};
use rv_audio::host::AudioHost;
dross_rt::main!(main);
fn main(channel:Handle)->i32{
    let(boot,system)=rv_storage::platform::read(channel).expect("audio bootstrap");
    let result=run(&boot);rv_storage::platform::finish(boot,channel,system,result)
}
fn run(boot:&Bootstrap)->i32{
    let broker=rv_gpu::PciBroker::claim(boot);
    let mut host=match AudioHost::claim(boot,broker){Ok(h)=>h,Err(e)=>{println!("rv-audio: HDA claim {e:?}");return 1;}};
    let mut result=0;
    match host.probe(){
        Ok(report)=>{
            println!("rv-audio: 0701 1002:aa68 HDA {}.{} GCAP={:04x} codecs={:04x}",report.version.0,report.version.1,report.gcap,report.codec_mask);
            for codec in report.codecs{
                println!("rv-audio: codec{} id={:08x} revision={:08x}",codec.address,codec.report.vendor,codec.report.revision);
                for group in codec.report.groups{
                    println!("rv-audio: group{} subsystem={:08x} PCM={:08x} formats={:08x}",group.node,group.subsystem,group.pcm,group.formats);
                    for w in &group.widgets{println!("rv-audio: node{} caps={:08x} pin={:08x} sense={:08x} ATI-speakers={:?} connections={:?}",w.node,w.caps,w.pin_caps,w.sense,w.ati_speakers,w.connections);}
                    println!("rv-audio: 48kHz stereo16 digital routes {:?}",group.pcm_routes());
                }
            }
            println!("rv-audio: controller/codec enumeration PASS; sink audio capability not established");
        },
        Err(e)=>{println!("rv-audio: HDA probe {e:?}");result=1;},
    }
    match host.stop(){Ok(())=>println!("rv-audio: HDA reset, bus mastering off, all DMA reclaimed PASS"),Err(e)=>{println!("rv-audio: HDA stop {e:?}; backing remains pinned");result=1;}}
    result
}
