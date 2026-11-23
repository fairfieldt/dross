//! oscar-camera-view: a native program on dross that shows what the camera sees. Bootstrap: `window`, `camera` (a
//! camera connection, from the launcher for programs with camera reach), fonts as `file/NAME`, values `locale` and
//! `hold-ms` (close by itself after that long, for tests). The camera is on only while this window is open.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, sync::Arc, vec, vec::Vec};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::{Deadline, Duration}, owned::OwnedHandle, println, sys};
use oscar_camera::{Controls, Error, client::{Camera, Stream}};
use oscar_camera_view::{HEIGHT, PREVIEW, WIDTH, m, preview};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{BackendError, Event, Ui, UiOptions, widgets::{Button, Checkbox, Image, Label, Picture, Row, Select}};
use oscar_ui_native::{WindowBackend, preferences};

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(8))
}

/// The mode nearest the preview's size that is at least as large: there is no use in more pixels than are shown.
fn start(camera: &mut Camera) -> Result<Stream, Error> {
    let modes = camera.describe(soon())?;
    let index = modes.iter().enumerate().filter(|(_, m)| m.width >= PREVIEW.0 && m.height >= PREVIEW.1 && m.width * 9 == m.height * 16)
        .min_by_key(|(_, m)| m.width).map_or(0, |(index, _)| index);
    camera.start(index as u32, soon())
}

/// Asks the camera for `wanted`; `controls` follows what it reports.
fn change(camera: &mut Option<Camera>, controls: &mut Option<Controls>, wanted: Option<Controls>) {
    let (Some(camera), Some(wanted)) = (camera.as_mut(), wanted) else { return };
    match camera.set_controls(wanted, soon()) {
        Ok(now) => {
            *controls = Some(now);
            println!("camera: low light {}, lights {} Hz", now.low_light, now.flicker_hz);
        }
        Err(error) => println!("camera: settings not changed: {error:?}"),
    }
}

fn run(b: &Bootstrap) -> Result<(), BackendError> {
    let channel = b.handle("window").ok_or(BackendError::Disconnected)?;
    let languages = preferences(b);
    let tags: Vec<&str> = languages.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = WindowBackend::open(channel, WIDTH, HEIGHT, &title).map_err(|_| BackendError::Disconnected)?;
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, b);
    let mut ui = Ui::open(backend, UiOptions { width: WIDTH, height: HEIGHT, scale: 1, text, intl })?;
    let root = ui.root();
    let image = ui.add(root, Image::new(m::preview()).fixed_size(PREVIEW.0, PREVIEW.1));
    let bar = ui.add(root, Row::new().gap(12).padding(4));
    let mut photos = dross_rt::protocol::filesystem::Directory::from_bootstrap(b, "files");
    let shutter = ui.add(bar, Button::new(m::take_photo()));
    ui.set_visible(shutter, photos.is_some());
    ui.set_enabled(shutter, false);
    let status = ui.add(bar, Label::new(m::starting()));
    ui.frame()?;
    // SAFETY: the launcher gave this one handle to this program.
    let mut camera = b.handle("camera").map(|handle| Camera::new(unsafe { OwnedHandle::from_raw(handle) }));
    // The camera's settings: only those a user can judge by eye. They belong to the camera, so they hold for later use.
    let mut controls = camera.as_mut().and_then(|camera| camera.controls(soon()).ok());
    const FLICKER: [u32; 2] = [50, 60];
    let settings = controls.map(|now| {
        let low = ui.add(bar, Checkbox::new(m::low_light()).checked(now.low_light));
        ui.add(bar, Label::new(m::flicker()));
        let flicker = ui.add(bar, Select::new(m::flicker(), vec!["50 Hz".into(), "60 Hz".into()]));
        ui.update(flicker, |select, _| select.set_chosen(FLICKER.iter().position(|&hz| hz == now.flicker_hz)));
        (low, flicker)
    });
    let mut stream = match camera.as_mut().map(start) {
        Some(Ok(stream)) => Some(stream),
        Some(Err(Error::Busy)) => { ui.update(status, |label, _| label.set_message(m::busy())); None }
        _ => { ui.update(status, |label, _| label.set_message(m::none())); None }
    };
    if let Some(stream) = &stream {
        println!("camera: streaming {}x{}", stream.mode.width, stream.mode.height);
    }
    ui.frame()?;
    let end = b.value_u64("hold-ms").map(sys::after_ms);
    let (mut shown, started) = (0u64, sys::clock());
    let mut capture = false;
    let closed = loop {
        if end.is_some_and(|end| sys::clock() >= end) { break false; }
        // With a stream, the camera's frames pace the loop; without, the window only waits to be closed.
        if let (Some(live), Some(camera)) = (&stream, camera.as_mut()) {
            match camera.frame(200, soon()) {
                Ok(frame) => {
                    let mode = live.mode;
                    if core::mem::take(&mut capture) && let Some(photos) = &mut photos {
                        let saved = live.pixels(&frame)
                            .and_then(|bytes| preview(bytes, mode.width, mode.height, mode.stride, mode.width, mode.height))
                            .and_then(|pixels| oscar_image::save::picture(photos, "Photo", mode.width, mode.height, &pixels).ok());
                        let message = saved.map_or_else(m::save_failed, |name| m::saved(&name));
                        ui.update(status, |label, _| label.set_message(message));
                        ui.set_visible(status, true);
                        ui.set_enabled(shutter, true);
                    }
                    // The frame's shape, as large as fits the preview.
                    let (width, height) = if mode.width * PREVIEW.1 > mode.height * PREVIEW.0 {
                        (PREVIEW.0, (PREVIEW.0 * mode.height / mode.width).max(1))
                    } else {
                        ((PREVIEW.1 * mode.width / mode.height).max(1), PREVIEW.1)
                    };
                    let pixels = live.pixels(&frame).and_then(|bytes| preview(bytes, mode.width, mode.height, mode.stride, width, height));
                    if let Some(picture) = pixels.and_then(|pixels| Picture::new(width, height, pixels)) {
                        ui.update(image, |image, _| image.set_picture(Some(Arc::new(picture))));
                        if shown == 0 {
                            ui.set_enabled(shutter, true);
                            ui.set_visible(status, false);
                            println!("camera: first frame shown after {} ms", (sys::clock() - started) / 1_000_000);
                        }
                        if shown == 30 { println!("camera: 30 frames shown after {} ms", (sys::clock() - started) / 1_000_000); }
                        shown += 1;
                    }
                }
                Err(Error::TimedOut) => (),
                Err(_) => {
                    stream = None;
                    ui.set_enabled(shutter, false);
                    ui.update(image, |image, _| image.set_picture(None));
                    ui.update(status, |label, _| label.set_message(m::stopped()));
                    ui.set_visible(status, true);
                }
            }
        }
        let wait = if stream.is_some() { sys::clock() } else { sys::after_ms(250) };
        let mut closing = false;
        loop {
            match ui.wait(wait)? {
                Event::Timeout => break,
                Event::CloseRequested => { closing = true; break; }
                Event::Activated(id) if id == shutter => { capture = true; ui.set_enabled(shutter, false); }
                Event::Changed(id) if settings.is_some_and(|(low, _)| id == low) => {
                    let checked = settings.and_then(|(low, _)| ui.get(low)).is_some_and(|check| check.is_checked());
                    let wanted = controls.map(|now| Controls { low_light: checked, ..now });
                    change(&mut camera, &mut controls, wanted);
                }
                Event::RowChosen(id, index) if settings.is_some_and(|(_, flicker)| id == flicker) && index < FLICKER.len() => {
                    let wanted = controls.map(|now| Controls { flicker_hz: FLICKER[index], ..now });
                    change(&mut camera, &mut controls, wanted);
                }
                _ => (),
            }
        }
        if closing { break true; }
    };
    if let (Some(_), Some(camera)) = (stream.take(), camera.as_mut()) {
        let _ = camera.stop(soon());
    }
    let seconds = (sys::clock() - started).max(1);
    println!("camera: {} after {shown} frames shown, {}.{} a second", if closed { "closed" } else { "ended" },
        shown * 1_000_000_000 / seconds, shown * 10_000_000_000 / seconds % 10);
    Ok(())
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let result = run(&b);
    if let Err(error) = &result { println!("camera: ended {error:?}"); }
    if result.is_ok() { 0 } else { 1 }
}
