//! Native Cedar register, ROM, memory and scanout acceptance payload.
#![no_std]
#![no_main]
dross_rt::main!(main);
fn main(channel: dross_rt::Handle) -> i32 {
    rv_gpu::run(channel, |framebuffer, resources| {
        if let (Some(mut framebuffer), Some(authority)) = (framebuffer, resources.dma) {
            framebuffer
                .prepare_staging(authority)
                .expect("Cedar GART mapping before bus mastering");
            framebuffer.test_host_staging();
            framebuffer
                .prepare_interrupts(resources.platform)
                .expect("Cedar interrupts");
            framebuffer.prepare_graphics().expect("Cedar graphics");
            framebuffer.start_cursor();
        }
        0
    })
}
