//! Root-run GPU correctness probe. No scanout or imported Memory.
#[path = "../composition.rs"]
mod composition;
use anyhow::{Result, ensure};
use composition::{Frame, Renderer};
use oscar_desktop::canvas::{Canvas, Painter, Rect};
use oscar_wgpu::{Backend, Gpu};
fn scene(p: &mut impl Painter, iteration: u32) {
    p.desktop(0x334455 + iteration);
    let mut source = Canvas::new(241, 201).unwrap();
    for (i, v) in source.pixels_mut().iter_mut().enumerate() {
        *v = (i as u32).wrapping_mul(0x1234567).wrapping_add(iteration);
    }
    p.blit(&source, -17 + iteration as i32, 73);
    p.blit(&source, 480, -37);
    source.pixels_mut().fill(0);
    p.fill(Rect::new(120, 32, 100, 89), 0xff123456);
    let coverage: Vec<_> = (0..=255).collect();
    p.mask(32, 200, 32, 8, &coverage, 0xabcdef, p.bounds());
    p.mask(-13, 12, 32, 8, &coverage, 0x5511aa, p.bounds());
    p.mask(29, 20, 32, 8, &coverage, 0xff2277, Rect::new(30, 21, 29, 6));
    p.text(-7, 37, "Oscar café 🦀", 0xffcc99, Rect::new(3, 39, 80, 14));
}
fn main() -> Result<()> {
    #[cfg(all(target_os = "dross", target_arch = "aarch64"))]
    let b = dross_native_honeykrisp::take_bootstrap().expect("bootstrap");
    #[cfg(all(target_os = "dross", not(target_arch = "aarch64")))]
    let b = dross_rt::bootstrap::Bootstrap::read(dross_rt::Handle(1)).expect("bootstrap");
    #[cfg(target_os = "dross")]
    oscar_wgpu::native::initialize(&b)?;
    let gpu = Gpu::new(Backend::Vulkan, None)?;
    let mut renderer = Renderer::new(gpu, 513, 337)?;
    let mut frame = Frame::new(513, 337)?;
    for i in 0..16 {
        let mut reference = Canvas::new(513, 337).unwrap();
        scene(&mut reference, i);
        frame.reset();
        scene(&mut frame, i);
        let pixels = renderer.render(&frame)?;
        ensure!(
            pixels == reference.pixels(),
            "GPU/CPU mismatch at iteration {i}, first pixel {:?}",
            pixels
                .iter()
                .zip(reference.pixels())
                .position(|(a, b)| a != b)
        );
    }
    println!(
        "composition exact pixels: PASS (16 frames) source={}",
        option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded")
    );
    Ok(())
}
