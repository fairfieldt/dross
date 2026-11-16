//! Offscreen graphics correctness on the exact renderer used by windowd.
//! A successful host run proves Vulkan drawing, not gpud or physical scanout.
use anyhow::{Result, ensure};
use oscar_desktop::{
    canvas::{Canvas, Painter, Rect},
    protocol::{Input, Message, Packet},
    server::Server,
};
use oscar_desktop_gpu::{Frame, Renderer, Progress};
fn compare(actual: &[u32], expected: &[u32], tolerance: i32) -> Result<()> {
    ensure!(actual.len() == expected.len(), "pixel count mismatch");
    for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
        for shift in [0, 8, 16] {
            ensure!(
                (((a >> shift) & 255) as i32 - ((e >> shift) & 255) as i32).abs() <= tolerance,
                "pixel {i}: {a:08x} != {e:08x} (tolerance {tolerance})"
            );
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let started = std::time::Instant::now();
    // Natively, init's `gpu` is a factory: ask it for a connection of our
    // own, as oscar-session does for windowd, and use that.
    #[cfg(target_os = "dross")]
    {
        use dross_native_vulkan as provider;
        let mut b = provider::take_bootstrap().ok_or_else(|| anyhow::anyhow!("bootstrap"))?;
        for (name, handle) in b.handles.iter_mut() {
            if name == "gpu" {
                *handle = dross_rt::protocol::gpu::connect(*handle)
                    .map_err(|e| anyhow::anyhow!("gpu connection: {e:?}"))?;
            }
        }
        provider::initialize(&b).map_err(anyhow::Error::msg)?;
    }
    println!("time: driver ready {} us", started.elapsed().as_micros());
    let args: Vec<_> = std::env::args().collect();
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
    };
    let library = value("--library").map(std::path::Path::new);
    let bus = value("--bus").map(|s| s.parse()).transpose()?;
    let (width, height) = (640, 480);
    let created = std::time::Instant::now();
    let mut gpu = Renderer::new(width, height, bus, library)?;
    println!("graphics device: {}", gpu.device_name);
    println!("time: renderer created {} us", created.elapsed().as_micros());
    gpu.check_queue_sync()?;
    println!("ok: empty submits, waiting for idle and semaphores");
    // More commands than one driver submission takes (Honeykrisp: 64), in one vkQueueSubmit.
    for count in [100, 200] {
        gpu.check_command_batch(count)?;
        println!("ok: {count} command buffers in one submission");
    }
    let mut frame = Frame::new(width, height)?;
    let mut expected = Canvas::new(width, height).unwrap();
    // Exact solid/texture pixels exercise rasterization, fragment storage reads,
    // clipping and transfer readback; this is not a compute dispatch.
    let mut texture = Canvas::new(37, 23).unwrap();
    for (i, p) in texture.pixels_mut().iter_mut().enumerate() {
        *p = ((i as u32 * 193) & 0xffffff) | 0x102030;
    }
    for target in [
        &mut frame as &mut dyn Painter,
        &mut expected as &mut dyn Painter,
    ] {
        target.desktop(0x5b6469);
        target.fill(Rect::new(-8, 7, 120, 90), 0x123456);
        target.fill(Rect::new(630, 460, 300, 300), 0xff0055);
        target.blit(&texture, 120, 33);
        target.blit(&texture, -11, 400);
    }
    compare(gpu.render(&frame)?, expected.pixels(), 0)?;
    println!("ok: exact solid, clipped texture and desktop pattern pixels");
    // A client surface drawn in place (desktop/gpu/ZERO-COPY.md): native contiguous Memory imported as host memory,
    // read by the frame's draws with no copy, so a change to it shows in the next render of the same recording.
    #[cfg(target_os = "dross")]
    if gpu.imports_host_memory() {
        use dross_abi::vm;
        use dross_rt::sys;
        let (w, h) = (100u32, 60u32);
        let bytes = (w as u64 * h as u64 * 4).next_multiple_of(16384);
        let memory = sys::mem_create(bytes, vm::CONTIGUOUS).map_err(|e| anyhow::anyhow!("surface memory: {e:?}"))?;
        let at = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE).map_err(|e| anyhow::anyhow!("surface map: {e:?}"))?;
        // SAFETY: mapped just now, writable, at least w * h words.
        let surface = unsafe { core::slice::from_raw_parts_mut(at as *mut u32, (w * h) as usize) };
        let mut shown = Canvas::new(w, h).unwrap();
        for round in 0..2u32 {
            for (i, p) in surface.iter_mut().enumerate() {
                *p = ((i as u32).wrapping_mul(2654435761).wrapping_add(round * 0x10101)) & 0xffffff;
            }
            shown.pixels_mut().copy_from_slice(surface);
            if round == 0 {
                // SAFETY: the mapping lasts until after forget_surface below.
                unsafe { gpu.import_surface(1, at as *mut u8, bytes)? };
                frame.reset();
                frame.desktop(0x5b6469);
                frame.surface(1, w, h, 200, 100);
                frame.surface(1, w, h, 590, 450);
            }
            let mut expected = Canvas::new(width, height).unwrap();
            expected.desktop(0x5b6469);
            expected.blit(&shown, 200, 100);
            expected.blit(&shown, 590, 450);
            compare(gpu.render(&frame)?, expected.pixels(), 0)?;
        }
        gpu.forget_surface(1)?;
        let _ = sys::vm_unmap(at, bytes);
        let _ = sys::close(memory);
        println!("ok: a client surface drawn in place, clipped, and read again after it changed");
    }
    // Actual GPU readback, independent of the renderer's cached CPU words.
    // Both blits of the same canvas must update, including the clipped one.
    for round in 0..20u32 {
        let rect=Rect::new((round*3%29)as i32,(round%8)as i32,8,16);
        let pixels=texture.pixels_mut_in(&[rect]);
        for y in rect.y as usize..rect.y as usize+16 {
            pixels[y*37+rect.x as usize..y*37+rect.x as usize+8].fill(0x80c040+round);
        }
        frame.reset();expected.desktop(0x5b6469);frame.desktop(0x5b6469);
        for target in [&mut frame as &mut dyn Painter,&mut expected as &mut dyn Painter] {
            target.blit(&texture,120,33);target.blit(&texture,-11,400);
        }
        compare(gpu.render(&frame)?,expected.pixels(),0)?;
    }
    // Skip an upload after a real edit. The following frame must include it,
    // even though its own damage list names a different rectangle.
    for (x,color,submit) in [(0,0x123456,false),(20,0xfedcba,true)] {
        let rect=Rect::new(x,0,8,16);let pixels=texture.pixels_mut_in(&[rect]);
        for y in 0..16 {pixels[y*37+x as usize..y*37+x as usize+8].fill(color);}
        frame.reset();expected.desktop(0x5b6469);frame.desktop(0x5b6469);
        for target in [&mut frame as &mut dyn Painter,&mut expected as &mut dyn Painter] {
            target.blit(&texture,120,33);target.blit(&texture,-11,400);
        }
        if submit {compare(gpu.render(&frame)?,expected.pixels(),0)?;}
    }
    let mut second=Renderer::new(width,height,bus,library)?;
    compare(second.render(&frame)?,expected.pixels(),0)?;
    drop(second);
    let mut different=Frame::new(width,height)?;
    let mut pixel=Canvas::new(1,1).unwrap();pixel.pixels_mut()[0]=0xf08020;
    different.blit(&pixel,0,0);gpu.render(&different)?;
    // Reusing the old Frame on that renderer must replace the foreign contents.
    compare(gpu.render(&frame)?,expected.pixels(),0)?;
    println!("ok: cached8x16 GPU pixels, history fallback, skipped frames, renderer and frame identity source={}",option_env!("DROSS_SOURCE_SHA").unwrap_or("unrecorded"));
    let mut server = Server::new(width, height).unwrap();
    for (client, title) in [(1, "Terminal"), (2, "Doom")] {
        let replies = server.request(
            client,
            Packet::new(
                1,
                0,
                Message::Create {
                    width: 240,
                    height: 150,
                    title: title.into(),
                },
            ),
        );
        let id = replies
            .iter()
            .find(|d| matches!(d.packet.message, Message::Created { .. }))
            .unwrap()
            .packet
            .window;
        let pixels = (0..240 * 150)
            .map(|i| {
                if (i / 240 + i % 240) % 17 < 8 {
                    0x2468ac
                } else {
                    0xe0d090
                }
            })
            .collect();
        server.request(
            client,
            Packet::new(2, id, Message::Upload { offset: 0, pixels }),
        );
        server.request(client, Packet::new(2, id, Message::Present));
    }
    for action in [
        None,
        Some(Input::Pointer {
            x: 29,
            y: 49,
            down: true,
        }),
        Some(Input::Pointer {
            x: 180,
            y: 100,
            down: true,
        }),
        Some(Input::Pointer {
            x: 180,
            y: 100,
            down: false,
        }),
    ] {
        if let Some(input) = action {
            server.input(input);
        }
        let reference = server.render().pixels().to_vec();
        frame.reset();
        server.paint(&mut frame).unwrap();
        // UNORM hardware alpha blending rounds, while the integer CPU glyph
        // renderer truncates. At most one code value per channel is permitted.
        compare(gpu.render(&frame)?, &reference, 1)?;
    }
    println!(
        "ok: overlapping native windows, decorations, focus, drag and glyphs (<=1 glyph rounding)"
    );
    server.disconnect(1);
    server.disconnect(2);
    frame.reset();
    server.paint(&mut frame).unwrap();
    // The persistent taskbar clock still contains alpha-blended glyphs after
    // the client windows close, with the same UNORM rounding as above.
    compare(gpu.render(&frame)?, server.render().pixels(), 1)?;
    println!("ok: disconnect clears window content");
    // Frame cost: the same composed desktop, a small edit each frame, render and read back.
    let mut times = Vec::new();
    for round in 0..200u32 {
        let rect = Rect::new((round % 29) as i32, 0, 8, 16);
        let pixels = texture.pixels_mut_in(&[rect]);
        for y in 0..16 {
            pixels[y * 37 + rect.x as usize..y * 37 + rect.x as usize + 8].fill(0x204060 + round);
        }
        frame.reset();
        server.paint(&mut frame).unwrap();
        frame.blit(&texture, 120, 33);
        let start = std::time::Instant::now();
        gpu.render(&frame)?;
        times.push(start.elapsed().as_micros());
    }
    times.sort_unstable();
    println!("time: frame median {} us p90 {} us min {} us over {} frames", times[times.len() / 2],
             times[times.len() * 9 / 10], times[0], times.len());
    drop(gpu);
    let mut gpu = Renderer::new_rotated(width, height, bus, library)?;
    frame.reset();
    let mut reference = Canvas::new(width, height).unwrap();
    for target in [&mut frame as &mut dyn Painter, &mut reference as &mut dyn Painter] {
        target.desktop(0x5b6469);
        target.fill(Rect::new(-8, 7, 120, 90), 0x123456);
        target.fill(Rect::new(630, 460, 300, 300), 0xff0055);
        target.blit(&texture, 120, 33);
        target.blit(&texture, -11, 400);
        target.text(45, 120, "Quarter turn", 0xe0d090, Rect::new(60, 115, 170, 30));
    }
    // Independently rotate the CPU oracle, including asymmetric clipping,
    // texture coordinates, desktop pattern and alpha-blended glyphs.
    let mut expected = vec![0; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            expected[(x * height + height - 1 - y) as usize] = reference.pixels()[(y * width + x) as usize];
        }
    }
    compare(gpu.render(&frame)?, &expected, 1)?;
    println!("ok: clockwise output, clipped textures, desktop pattern and glyphs");
    // A frame can be late, and stays good: a second can't start until it's done.
    gpu.submit(&frame)?;
    ensure!(gpu.submit(&frame).is_err(), "a second frame started over one in flight");
    while gpu.wait(0)? == Progress::Late {}
    compare(gpu.output(), &expected, 1)?;
    println!("ok: a frame in flight, waited for without blocking");
    drop(gpu);
    // A high-density panel: logical frames on a twice-as-large output, each
    // logical pixel replicated 2x2, desktop pattern and glyphs included.
    let (half_width, half_height) = (width / 2, height / 2);
    let mut gpu = Renderer::new_scaled(half_width, half_height, 2, bus, library)?;
    let mut frame = Frame::new(half_width, half_height)?;
    let mut reference = Canvas::new(half_width, half_height).unwrap();
    for target in [&mut frame as &mut dyn Painter, &mut reference as &mut dyn Painter] {
        target.desktop(0x5b6469);
        target.fill(Rect::new(-8, 7, 120, 90), 0x123456);
        target.blit(&texture, 120, 33);
        target.blit(&texture, 300, 220);
        target.text(45, 120, "Twice the pixels", 0xe0d090, Rect::new(60, 115, 170, 30));
    }
    let mut expected = vec![0; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            expected[(y * width + x) as usize] = reference.pixels()[((y / 2) * half_width + x / 2) as usize];
        }
    }
    compare(gpu.render(&frame)?, &expected, 1)?;
    println!("ok: scale 2 output replicates logical pixels, pattern and glyphs");
    Ok(())
}
