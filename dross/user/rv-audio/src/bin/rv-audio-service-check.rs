#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{deadline::Duration, println, sys, thread, Error, Handle};
use rv_audio::service::{Service, StartError};
dross_rt::main!(main);
fn main(channel: Handle) -> i32 { rv_gpu::run(channel, check) }
fn response(client: Handle, id: u64, frames: u32) -> Result<(), Error> {
    let mut reply = [0; audiod::MESSAGE_BYTES];
    let (bytes, handles) = sys::channel_read(client, &mut reply, &mut [], sys::after_ms(3000))?;
    if bytes != reply.len() || handles != 0 || reply != audiod::reply(id, 0, frames) {
        return Err(Error::InvalidArgs);
    }
    Ok(())
}
fn check(display: Option<rv_gpu::Framebuffer>, boot: rv_gpu::BootResources) -> i32 {
    let Some(mut display) = display else { return 1; };
    let service = match Service::start(boot.platform, &mut display) {
        Ok(service) => service,
        Err(StartError::Unavailable(error)) => {
            println!("rv-audio-service-check: start {error:?}"); return 1;
        }
        Err(StartError::Unproven(error)) => {
            println!("rv-audio-service-check: HDA stop {error:?}; display retained");
            core::mem::forget(display); return 1;
        }
    };
    let played = (|| {
        let client = service.connect()?;
        let request = audiod::Request { op: audiod::INFO, id: 0, deadline: sys::after_ms(1000), frames: 0 };
        sys::channel_write(client, &request.encode(), &[])?;
        response(client, 0, 0)?;
        println!("rv-audio-service-check: capture ready");
        thread::sleep(Duration::from_secs(4));
        let clip = audiod::pcm::tone(24000).ok_or(Error::NoMemory)?;
        for id in 1..=2 {
            rv_audio::service::send_clip(client, id, &clip)?;
            response(client, id, 24000)?;
            println!("rv-audio-service-check: clip {id} 24000 frames PASS");
        }
        sys::close(client)?;
        Ok::<_, Error>(())
    })();
    let stopped = rv_audio::finish_after_hda_stop(display, service.stop(), |display| display.audio_stop());
    if played.is_err() || !matches!(stopped, Ok(Ok(()))) {
        println!("rv-audio-service-check: failed playback {played:?}"); return 1;
    }
    println!("rv-audio-service-check: INFO, two clips, HDA stop and display restore PASS");
    0
}
