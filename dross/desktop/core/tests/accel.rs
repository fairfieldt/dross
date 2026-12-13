//! The window server's frames through a 2D engine (accel) against the CPU's, as windows open, move, change and close;
//! at 32 bits and on a 16-bit screen (RGB565, dithered by the CPU).
use oscar_desktop::{
    accel::{Accel, Counts, Engine, Software},
    canvas::{Canvas, Rect},
    pixels::Format,
    protocol::*,
    server::Server,
};

const FORMATS: [Format; 2] = [Format::Xrgb8888, Format::Rgb565];

const SIZE: (u32, u32) = (640, 480);

/// A window whose frames come from shared memory, as windowd's clients' do.
fn shared(s: &mut Server, client: u32, width: u32, height: u32) -> u32 {
    let out = s.request(client, Packet::new(1, 0, Message::CreateShared { width, height, title: "Accel".into() }));
    out.iter().find(|d| matches!(d.packet.message, Message::CreatedShared { .. })).unwrap().packet.window
}
fn popup(s: &mut Server, client: u32, parent: u32, anchor: Rect, width: u32, height: u32) {
    let message = Message::CreatePopup {
        anchor_x: anchor.x,
        anchor_y: anchor.y,
        anchor_width: anchor.w,
        anchor_height: anchor.h,
        width,
        height,
    };
    s.request(client, Packet::new(0x8000_0001, parent, message));
}
/// Renders a frame through the engine and checks the screen is what the CPU paints.
fn frame(s: &mut Server, accel: &mut Accel, engine: &mut Software) -> Counts {
    let (counts, _) = s.render_damage_accelerated(accel, engine);
    let counts = counts.expect("the engine ran");
    let mut expected = Canvas::new_in(s.format(), SIZE.0, SIZE.1).unwrap();
    s.paint_reference(&mut expected);
    let differ = pixels(&engine.screen).iter().zip(pixels(&expected)).filter(|(a, b)| *a != b).count();
    assert_eq!(differ, 0, "pixels on the screen that differ from the CPU's ({counts:?})");
    counts
}
/// A canvas's pixels as they are kept, 16-bit ones widened.
fn pixels(canvas: &Canvas) -> Vec<u32> {
    match canvas.pixels16() {
        Some(pixels) => pixels.iter().map(|&p| p as u32).collect(),
        None => canvas.pixels().to_vec(),
    }
}
fn server(format: Format) -> Server {
    let mut s = Server::new(SIZE.0, SIZE.1).unwrap();
    s.set_format(format).unwrap();
    s
}
fn title(s: &Server, id: u32) -> (i32, i32) {
    let (x, y, ..) = s.window_rect(id).unwrap();
    (x + 40, y + 8)
}
fn pattern(seed: u32) -> impl FnMut(usize, &mut [u32]) {
    move |at, pixels| {
        for (i, pixel) in pixels.iter_mut().enumerate() {
            *pixel = ((at + i) as u32).wrapping_mul(0x9e37_79b9).wrapping_add(seed) & 0xff_ffff;
        }
    }
}

#[test]
fn the_engine_shows_what_the_cpu_paints_and_moves_windows_without_uploading_them() {
    for format in FORMATS {
        moves_without_uploading(format);
    }
}
fn moves_without_uploading(format: Format) {
    let mut s = server(format);
    let mut engine = Software::new_in(format, SIZE.0, SIZE.1, 2 << 20);
    let mut accel = Accel::new(engine.heap());
    let first = shared(&mut s, 1, 200, 150);
    s.present_damage(1, first, 1, &[], pattern(1)).unwrap();
    let second = shared(&mut s, 2, 160, 120);
    s.present_damage(2, second, 1, &[], pattern(2)).unwrap();
    let opened = frame(&mut s, &mut accel, &mut engine);
    assert!(opened.uploaded >= 200 * 150 + 160 * 120, "both windows go into the heap: {opened:?}");
    // Dragged by its title bar: the window's pixels come from the heap.
    let (x, y) = title(&s, first);
    s.input(Input::Pointer { x, y, down: true });
    for step in 1..=5 {
        s.input(Input::Pointer { x: x + step * 23, y: y + step * 11, down: true });
        let moved = frame(&mut s, &mut accel, &mut engine);
        assert_eq!(moved.uploaded, 0, "a move uploads nothing: {moved:?}");
        assert!(moved.ops > 0);
    }
    s.input(Input::Pointer { x: x + 115, y: y + 55, down: false });
    frame(&mut s, &mut accel, &mut engine);
    // A change to part of a window: only that part goes up.
    s.present_damage(2, second, 2, &[Rect::new(7, 5, 10, 3)], pattern(3)).unwrap();
    let changed = frame(&mut s, &mut accel, &mut engine);
    assert_eq!(changed.uploaded, 30, "a partial change uploads that part: {changed:?}");
    // Focus to the other, then closed: what was under it shows again.
    let (x, y) = title(&s, second);
    s.input(Input::Pointer { x, y, down: true });
    s.input(Input::Pointer { x, y, down: false });
    frame(&mut s, &mut accel, &mut engine);
    s.request(2, Packet::new(6, second, Message::Close));
    frame(&mut s, &mut accel, &mut engine);
    s.damage_everything();
    let everything = frame(&mut s, &mut accel, &mut engine);
    assert_eq!(everything.uploaded, 0, "a whole repaint from what the heap has: {everything:?}");
}

/// The damage test's walk (desktop.rs), through the engine: windows overlapping, raised, dragged, a popup, presents of
/// parts and of everything; with a heap that holds them all, and one that holds about one.
#[test]
fn any_walk_through_the_engine_shows_what_the_cpu_paints() {
    fn step(s: &mut Server, ids: &[u32], n: u32) {
        let r = n.wrapping_mul(2654435761) >> 7;
        let id = ids[r as usize % ids.len()];
        match n % 6 {
            0 | 1 => {
                let color = r & 0xff_ffff;
                let part = Rect::new((r % 90) as i32, ((r >> 6) % 60) as i32, 1 + (r >> 3) % 30, 1 + (r >> 9) % 20);
                let rects = if n.is_multiple_of(12) { vec![] } else { vec![part, Rect::new(part.x + 40, part.y + 3, 7, 7)] };
                s.present_damage(1, id, n, &rects, |_, pixels| pixels.fill(color)).unwrap();
            }
            2 => {
                let at = (r as i32 % 620, (r >> 9) as i32 % 460);
                s.input(Input::Pointer { x: at.0, y: at.1, down: false });
            }
            3 => {
                let at = (r as i32 % 620, (r >> 9) as i32 % 460);
                s.input(Input::Pointer { x: at.0, y: at.1, down: true });
            }
            4 => {
                let at = ((r >> 3) as i32 % 620, (r >> 11) as i32 % 460);
                s.input(Input::Pointer { x: at.0, y: at.1, down: true });
            }
            _ => {
                s.input(Input::Pointer { x: (r >> 5) as i32 % 620, y: (r >> 13) as i32 % 460, down: false });
            }
        }
    }
    for (format, heap) in FORMATS.into_iter().flat_map(|f| [(f, 4 << 20), (f, 300 << 10)]) {
        let mut s = server(format);
        let ids: Vec<u32> = [(300, 200), (200, 150), (120, 90), (260, 220)]
            .iter()
            .map(|&(width, height)| shared(&mut s, 1, width, height))
            .collect();
        popup(&mut s, 1, ids[3], Rect::new(10, 10, 20, 20), 90, 60);
        let mut engine = Software::new_in(format, SIZE.0, SIZE.1, heap);
        let mut accel = Accel::new(engine.heap());
        let mut total = Counts::default();
        for n in 0..1000 {
            step(&mut s, &ids, n);
            let counts = frame(&mut s, &mut accel, &mut engine);
            total.ops += counts.ops;
            total.uploaded += counts.uploaded;
            total.read += counts.read;
        }
        assert!(accel.used_bytes() <= heap);
        assert!(total.ops > 1000, "{total:?}");
    }
}
