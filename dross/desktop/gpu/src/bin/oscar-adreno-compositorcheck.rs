//! Finite actual OSCR server painting through the windowd Vulkan renderer.
//! Clients here use server protocol requests in one process; no multiapp GPU
//! authority or new DPU/scanout support is implied.
extern crate alloc;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
#[path = "../compositor_fixture.rs"]
mod compositor_fixture;
#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn main() {
    use dross_native_vulkan as provider;
    dross_rt::println!("adreno-compositorcheck: native std startup reached");
    let boot = provider::take_bootstrap().expect("explicit compositor bootstrap");
    if let Err(error) = provider::initialize(&boot) {
        dross_rt::println!("adreno-compositorcheck: owner admission failed {error}");
        dross_rt::sys::exit(1);
    }
    std::panic::set_hook(Box::new(|info| {
        dross_rt::println!(
            "adreno-compositorcheck: panic {info}; custody held until finite recovery"
        );
        loop {
            dross_rt::sys::yield_now();
        }
    }));
    if let Err(error) = run(&boot) {
        dross_rt::println!(
            "adreno-compositorcheck: failed {error:#}; custody held until finite recovery"
        );
        loop {
            dross_rt::sys::yield_now();
        }
    }
    provider::shutdown_finite();
    dross_rt::println!(
        "adreno-compositorcheck: actual window composition, display copy and CP/GMU stop passed"
    );
}
#[cfg(not(all(target_os = "dross", target_arch = "aarch64")))]
fn main() {
    panic!("requires native AArch64 Dross");
}

#[cfg(all(target_os = "dross", target_arch = "aarch64"))]
fn run(boot: &dross_rt::bootstrap::Bootstrap) -> anyhow::Result<()> {
    use anyhow::{anyhow, ensure};
    use oscar_desktop_gpu::{Frame, Renderer};
    const WIDTH: u32 = 1080;
    const HEIGHT: u32 = 2280;
    ensure!(
        boot.value_u64("width") == Some(WIDTH as u64)
            && boot.value_u64("height") == Some(HEIGHT as u64),
        "exact kernel panel geometry required"
    );
    let mut renderer = core::mem::ManuallyDrop::new(Renderer::new(WIDTH, HEIGHT, None, None)?);
    let mut frame = Frame::new(WIDTH, HEIGHT)?;
    let mut scene = compositor_fixture::Scene::new(WIDTH, HEIGHT)?;
    for (number, input) in scene.actions().into_iter().enumerate() {
        if let Some(input) = input {
            scene.server.input(input);
        }
        let reference = scene.server.render().pixels().to_vec();
        frame.reset();
        scene
            .server
            .paint(&mut frame)
            .map_err(|e| anyhow!("paint {e:?}"))?;
        renderer.poison_readback_for_check()?;
        let actual = renderer.render(&frame)?;
        ensure!(
            actual.len() == reference.len(),
            "compositor extent mismatch"
        );
        for (index, expected) in reference.iter().enumerate() {
            let pixel = unsafe { actual.as_ptr().add(index).read_volatile() };
            // Existing windowd CPU glyph masks truncate; UNORM blending rounds.
            // At most one code value perRGB channel is allowed, as in vkcheck.
            for shift in [0, 8, 16] {
                ensure!(
                    (((pixel >> shift) & 255) as i32 - ((expected >> shift) & 255) as i32).abs()
                        <= 1,
                    "frame{number} pixel{index}: {pixel:08x} expected{expected:08x}"
                );
            }
        }
        dross_rt::println!(
            "adreno-compositorcheck: frame{number} all2462400 compositor RGB pixels match poisoned BGRA readback (UNORMglyph rounding<=1)"
        );
    }
    scene.check_final()?;
    let pixels = renderer.output();
    let mut display =
        dross_native_turnip::present::Display::open(boot).map_err(anyhow::Error::msg)?;
    unsafe {
        display
            .present(pixels.as_ptr(), pixels.len())
            .map_err(anyhow::Error::msg)?;
    }
    let until = dross_rt::sys::after_ms(2000);
    while dross_rt::sys::clock() < until {
        dross_rt::sys::yield_now();
    }
    display.close().map_err(anyhow::Error::msg)?;
    renderer.drain()?;
    unsafe {
        core::mem::ManuallyDrop::drop(&mut renderer);
    }
    Ok(())
}
