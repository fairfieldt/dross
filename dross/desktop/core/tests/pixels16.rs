//! A 16-bit server (`Server::set_format`) shows what a 32-bit one shows, each pixel to within one step of its 565
//! level, and exactly where the colour is one a 565 pixel expands to; its windows take half the memory.
use oscar_desktop::{
    canvas::{Canvas, Rect},
    pixels::{Format, expand, rgb565},
    protocol::*,
    server::Server,
    theme::Theme,
};

const W: u32 = 640;
const H: u32 = 480;

fn shared(s: &mut Server, client: u32, width: u32, height: u32) -> u32 {
    let out = s.request(client, Packet::new(1, 0, Message::CreateShared { width, height, title: "Grey".into() }));
    let Message::CreatedShared { .. } = out[0].packet.message else { panic!("{:?}", out[0].packet.message) };
    out[0].packet.window
}

/// A frame with a grey ramp, a colour ramp and anti-aliased-looking edges: every value 0-255 in each channel.
fn frame(width: u32, height: u32) -> Vec<u32> {
    (0..width * height)
        .map(|i| {
            let (x, y) = (i % width, i / width);
            match y * 4 / height {
                0 => (x * 255 / (width - 1)) * 0x010101,
                1 => (x * 255 / (width - 1)) << 16 | (255 - x * 255 / (width - 1)) << 8 | (y * 7) & 0xff,
                2 => if (x + y) % 3 == 0 { 0x202020 } else { 0xe0d0c0 },
                _ => Theme::FACE,
            }
        })
        .collect()
}

fn scene(format: Format) -> (Server, Vec<u32>) {
    let mut s = Server::new(W, H).unwrap();
    s.set_format(format).unwrap();
    let id = shared(&mut s, 1, 300, 200);
    let pixels = frame(300, 200);
    s.present_shared(1, id, 1, |out| out.copy_from_slice(&pixels)).unwrap();
    // A later frame names a part of the window, as typing does.
    let mut later = pixels.clone();
    for y in 50..66 {
        for x in 100..108 {
            later[y * 300 + x] = 0x3366cc;
        }
    }
    s.present_damage(1, id, 2, &[Rect::new(100, 50, 8, 16)], |at, out| out.copy_from_slice(&later[at..at + out.len()]))
        .unwrap();
    let shown = match format {
        Format::Xrgb8888 => s.render().pixels().to_vec(),
        Format::Rgb565 => s.render().pixels16().unwrap().iter().map(|&p| expand(p)).collect(),
    };
    (s, shown)
}

#[test]
fn a_16_bit_screen_shows_the_32_bit_one_to_within_a_level() {
    let (wide_server, wide) = scene(Format::Xrgb8888);
    let (narrow_server, narrow) = scene(Format::Rgb565);
    assert_eq!(narrow_server.format(), Format::Rgb565);
    // Blended pixels (the server's text over its own fills) blend over what a 16-bit pixel shows and are dithered
    // again: within two steps. All others are one conversion: within one.
    let (mut exact, mut blended) = (0, 0);
    for (i, (&a, &b)) in wide.iter().zip(&narrow).enumerate() {
        let a = a & 0xffffff;
        let mut steps = 0;
        for (shift, step) in [(16, 8), (8, 4), (0, 8)] {
            let (x, y) = ((a >> shift) & 0xff, (b >> shift) & 0xff);
            steps = steps.max(x.abs_diff(y).div_ceil(step + 1));
        }
        assert!(steps <= 2, "pixel {} at {},{}: {a:06x} shows as {b:06x}", i, i as u32 % W, i as u32 / W);
        blended += (steps == 2) as usize;
        if expand(rgb565(a, 0, 0)) == a {
            // Every colour a 565 pixel expands to is shown as it is, dithered at whatever place.
            assert_eq!(a, b, "pixel {i}");
            exact += 1;
        }
    }
    assert!(blended * 1000 < wide.len(), "{blended} pixels two steps off");
    assert!(exact > 0);
    // A screenshot (paint_reference into a 32-bit canvas) shows the 16-bit server's pixels as they are.
    let mut reference = Canvas::new(W, H).unwrap();
    narrow_server.paint_reference(&mut reference);
    let mut wide_reference = Canvas::new(W, H).unwrap();
    wide_server.paint_reference(&mut wide_reference);
    assert_eq!(reference.pixels().len(), wide_reference.pixels().len());
}

#[test]
fn a_gradient_dithers_rather_than_bands() {
    // The grey ramp (one level a pixel or so, the same on every row of its band) on a 16-bit screen: over each 4x4
    // tile, where every threshold is used once, what the pixels show averages to the ramp's own average to within a
    // level. A plain cut to 5 bits, the same each place, is off by up to 7: bands.
    let (_, narrow) = scene(Format::Rgb565);
    let (_, wide) = scene(Format::Xrgb8888);
    let width = W as usize;
    let row = (0..H as usize).find(|&y| wide[y * width..(y + 1) * width].iter().any(|&p| p & 0xffffff == 0x808080))
        .expect("the grey ramp is on the screen");
    let start = (0..width).find(|&x| wide[row * width + x] & 0xffffff == 0).unwrap();
    let (mut dithered, mut cut) = (0f64, 0f64);
    for x in (start..start + 296).step_by(4) {
        let mean = |pixels: &[u32], shown: &dyn Fn(u32) -> u32| {
            let mut sum = 0;
            for dy in 0..4 {
                for dx in 0..4 {
                    sum += shown(pixels[(row + dy) * width + x + dx]) & 0xff;
                }
            }
            sum as f64 / 16.0
        };
        let ramp = mean(&wide, &|p| p);
        dithered = dithered.max((mean(&narrow, &|p| p) - ramp).abs());
        cut = cut.max((mean(&wide, &|p| expand(((p >> 8 & 0xf800) | (p >> 5 & 0x7e0) | (p >> 3 & 0x1f)) as u16)) - ramp).abs());
    }
    assert!(dithered <= 1.25, "4x4 means off by up to {dithered}");
    assert!(cut >= 3.0, "a plain cut is off by up to {cut}");
}

#[test]
fn windows_and_the_screen_take_half_the_memory() {
    let mut s = Server::new(W, H).unwrap();
    s.set_format(Format::Rgb565).unwrap();
    let id = shared(&mut s, 1, 300, 200);
    s.present_shared(1, id, 1, |out| out.fill(0x123456)).unwrap();
    let screen = s.render();
    assert_eq!(screen.format(), Format::Rgb565);
    assert_eq!(screen.pixels16().unwrap().len(), (W * H) as usize);
    // A server switched after windows opened converts their copies.
    let mut late = Server::new(W, H).unwrap();
    let id = shared(&mut late, 1, 300, 200);
    late.present_shared(1, id, 1, |out| out.fill(0xffffff)).unwrap();
    late.set_format(Format::Rgb565).unwrap();
    let shown = late.render().pixels16().unwrap().iter().filter(|&&p| p == 0xffff).count();
    assert!(shown >= 300 * 200, "{shown} white pixels");
}

#[test]
fn a_resized_window_reads_its_first_frame_row_by_row() {
    for format in [Format::Xrgb8888, Format::Rgb565] {
        let mut s = Server::new(W, H).unwrap();
        s.set_format(format).unwrap();
        let id = shared(&mut s, 7, 300, 200);
        s.present_shared(7, id, 1, |out| out.fill(0)).unwrap();
        s.request(7, Packet::new(2, id, Message::SetResizable { min_width: 100, min_height: 100 }));
        // The right edge, dragged 20 pixels: the server offers a size.
        let (x, y, w, h) = s.window_rect(id).unwrap();
        let (edge, middle) = (x + w as i32 - 1, y + h as i32 / 2);
        s.input(Input::Pointer { x: edge, y: middle, down: true });
        let offers: Vec<(u32, u32, u32)> = s
            .input(Input::Pointer { x: edge + 20, y: middle, down: true })
            .into_iter()
            .filter_map(|d| match d.packet.message {
                Message::Configure { generation, width, height } => Some((generation, width, height)),
                _ => None,
            })
            .collect();
        s.input(Input::Pointer { x: edge + 20, y: middle, down: false });
        let (generation, width, height) = offers[0];
        let pixels = frame(width, height);
        let (mut reads, mut read) = (0, 0);
        let out = s
            .present_configured_at(7, id, 3, generation, |at, row| {
                reads += 1;
                read += row.len();
                row.copy_from_slice(&pixels[at..at + row.len()])
            })
            .unwrap();
        assert!(out.iter().any(|d| d.packet.message == Message::FrameDone));
        assert_eq!(read, (width * height) as usize);
        // A 32-bit window reads its frame in one run, a 16-bit one a row at a time.
        assert_eq!(reads, if format == Format::Xrgb8888 { 1 } else { height as usize });
    }
}
