//! oscar-photobooth: a native program on dross that takes four pictures in a row and keeps them as a photo strip.
//! Bootstrap: `window`, `camera` (a camera connection, from the launcher for programs with camera reach), `files` (its
//! Photobooth folder of the user's files, from the launcher's `folder` reach), fonts from the resource service, value
//! `locale`. The camera is on only while this window is open.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{Directory, FileError, open_flags},
    sys,
};
use oscar_camera::{Error, client::{Camera, Stream}};
use oscar_intl::Intl;
use oscar_photobooth::{
    Booth, Camera as Shown, FLASH_NS, Frame, HEIGHT, MAX_STRIP_FILE, PREVIEW, Request, SHOTS, STRIP, Schedule, Step,
    Strip, THUMBNAIL, WIDTH, Why, crop, draw_count, draw_progress, flash, jpeg_size, last_strip, m, photo_name, preview,
    strip_name,
};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{BackendError, Event, Scale, Ui, UiOptions, widgets::Picture};
use oscar_ui_native::{WindowBackend, preferences};

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(8))
}
fn files_soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(30))
}
fn ms_since(at: u64) -> u64 {
    (sys::clock() - at) / 1_000_000
}
/// What this program's heap holds now, in KiB, for the log.
fn heap() -> usize {
    dross_rt::heap_used() >> 10
}

/// The smallest mode whose middle (4:3) is at least as large as the preview: the strip's pictures are smaller still,
/// and a larger frame is only more to read. With none that large, the largest.
fn start(camera: &mut Camera) -> Result<Stream, Error> {
    let modes = camera.describe(soon())?;
    let big_enough = |w: u32, h: u32| {
        let (_, _, cw, ch) = crop(w, h);
        cw >= PREVIEW.0 && ch >= PREVIEW.1
    };
    let area = |index: &usize| modes[*index].width as u64 * modes[*index].height as u64;
    let index = (0..modes.len()).filter(|&i| big_enough(modes[i].width, modes[i].height)).min_by_key(area)
        .or_else(|| (0..modes.len()).max_by_key(area)).unwrap_or(0);
    camera.start(index as u32, soon())
}

fn why(error: FileError) -> Why {
    match error {
        FileError::NoSpace => Why::DiskFull,
        FileError::Denied => Why::NotAllowed,
        other => Why::Other(format!("{other:?}")),
    }
}

/// Every name in the folder.
fn names(files: &mut Directory) -> Result<Vec<String>, FileError> {
    let (mut all, mut cursor) = (Vec::new(), 0);
    loop {
        let (entries, next) = files.list(cursor, files_soon())?;
        all.extend(entries.into_iter().map(|entry| entry.name));
        if next == 0 {
            return Ok(all);
        }
        cursor = next;
    }
}

/// Writes a new file whole, under a temporary name until it is complete.
fn write(files: &mut Directory, name: &str, bytes: &[u8]) -> Result<(), FileError> {
    let saving = format!(".{name}.saving");
    let written = (|| {
        let mut file = files.open(&saving, open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, files_soon())?;
        file.write_all(0, bytes, files_soon())?;
        file.sync(files_soon())?;
        drop(file);
        files.rename(&saving, name, files_soon())
    })();
    if written.is_err() {
        let _ = files.remove(&saving, files_soon());
    }
    written
}

/// Keeps the strip as the next `Strip N.jpg`, and each picture beside it if asked. Returns its name.
fn save(files: &mut Directory, strip: &Strip, keep: bool) -> Result<String, Why> {
    let started = sys::clock();
    let names = names(files).map_err(why)?;
    let number = last_strip(names.iter().map(String::as_str)).unwrap_or(0) + 1;
    let name = strip_name(number);
    let bytes = strip.jpeg().ok_or_else(|| Why::Other(String::from("Encoding")))?;
    let encoded = ms_since(started);
    let held = heap();
    write(files, &name, &bytes).map_err(why)?;
    let mut photos = 0;
    if keep {
        for index in 0..SHOTS {
            let photo = strip.photo_jpeg(index).ok_or_else(|| Why::Other(String::from("Encoding")))?;
            write(files, &photo_name(number, index + 1), &photo).map_err(why)?;
            photos += photo.len();
        }
    }
    files.sync(files_soon()).map_err(why)?;
    println!("photobooth: saved {name}, {} bytes ({}x{}), encoded in {encoded} ms (heap {held} KiB), written in {} ms{}", bytes.len(),
             STRIP.0, STRIP.1, ms_since(started) - encoded, if keep { format!("; and its {SHOTS} pictures, {photos} bytes") } else { String::new() });
    Ok(name)
}

/// The strip as it is on disk, at the size it shows beside the preview: what the user's files hold, read back.
fn read_back(files: &mut Directory, name: &str) -> Option<Picture> {
    let started = sys::clock();
    let mut file = files.open(name, open_flags::READ, files_soon()).ok()?;
    let bytes = file.read_to_end(MAX_STRIP_FILE, files_soon()).ok()?;
    drop(file);
    let size = jpeg_size(&bytes);
    let picture = oscar_image::decode(&bytes, THUMBNAIL.0, THUMBNAIL.1);
    match (&picture, size) {
        (Some(shown), Some((width, height))) => println!("photobooth: read back {name}: {} bytes, {width}x{height}, shown at {}x{} in {} ms (heap {} KiB)",
                                                         bytes.len(), shown.width(), shown.height(), ms_since(started), heap()),
        _ => println!("photobooth: read back {name}: {} bytes, which don't decode", bytes.len()),
    }
    picture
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
    let mut ui = Ui::open(backend, UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text, intl })?;
    let mut booth = Booth::build(&mut ui);
    ui.frame()?;
    // It connects again through the launcher's files-view when fsd restarts.
    let mut files = Directory::from_bootstrap(b, "files");
    // The last strip, as it was left.
    if let Some(folder) = files.as_mut() {
        match names(folder) {
            Ok(names) => match last_strip(names.iter().map(String::as_str)) {
                Some(last) => {
                    if let Some(picture) = read_back(folder, &strip_name(last)) {
                        booth.show_strip(&mut ui, picture);
                    }
                }
                None => println!("photobooth: no strips in the folder yet"),
            },
            Err(error) => println!("photobooth: can't list the folder: {error:?}"),
        }
    } else {
        println!("photobooth: no folder to keep strips in");
    }
    // SAFETY: the launcher gave this one handle to this program.
    let mut camera = b.handle("camera").map(|handle| Camera::new(unsafe { OwnedHandle::from_raw(handle) }));
    let mut stream = match camera.as_mut().map(start) {
        Some(Ok(stream)) => Some(stream),
        Some(Err(Error::Busy)) => { booth.camera(&mut ui, Shown::Busy); None }
        _ => { booth.camera(&mut ui, Shown::None); None }
    };
    match &stream {
        Some(live) => println!("photobooth: streaming {}x{}", live.mode.width, live.mode.height),
        None => println!("photobooth: no camera"),
    }
    ui.frame()?;
    let started = sys::clock();
    let mut shown = 0u64;
    // A strip under way: its timing, the strip, the picture to take from the next frame, the countdown's figure and
    // how many are taken; and when the flash ends.
    let mut schedule: Option<Schedule> = None;
    let mut strip: Option<Strip> = None;
    let (mut take, mut count, mut taken, mut flash_until, mut began) = (None::<usize>, None::<u32>, 0usize, 0u64, 0u64);
    let closed = loop {
        if booth.closed {
            break true;
        }
        // With a stream, the camera's frames pace the loop; without, the window only waits.
        if let (Some(live), Some(camera)) = (&stream, camera.as_mut()) {
            match camera.frame(200, soon()) {
                Ok(info) => {
                    let mode = live.mode;
                    let frame = live.pixels(&info).map(|bytes| Frame { bytes, width: mode.width, height: mode.height, stride: mode.stride });
                    let effect = booth.effect(&ui);
                    if let (Some(frame), Some(index), Some(strip)) = (&frame, take, strip.as_mut()) {
                        take = None;
                        if strip.capture(index, frame, effect) {
                            taken += 1;
                            flash_until = sys::clock() + FLASH_NS;
                            println!("photobooth: picture {} of {SHOTS} taken at {} ms, frame {} (heap {} KiB)", index + 1, ms_since(began),
                                     info.sequence, heap());
                        }
                    }
                    if let Some(mut pixels) = frame.and_then(|frame| preview(&frame, PREVIEW.0, PREVIEW.1, effect)) {
                        if sys::clock() < flash_until {
                            flash(&mut pixels);
                        } else if let Some(count) = count {
                            draw_count(&mut pixels, PREVIEW.0, PREVIEW.1, count);
                        }
                        if schedule.is_some() {
                            draw_progress(&mut pixels, PREVIEW.0, PREVIEW.1, taken);
                        }
                        if let Some(picture) = Picture::new(PREVIEW.0, PREVIEW.1, pixels) {
                            booth.show_preview(&mut ui, picture);
                            if shown == 0 {
                                booth.camera(&mut ui, Shown::Streaming);
                                println!("photobooth: first frame shown after {} ms (heap {} KiB)", ms_since(started), heap());
                            }
                            shown += 1;
                        }
                    }
                }
                Err(Error::TimedOut) => (),
                Err(error) => {
                    println!("photobooth: the camera stopped: {error:?}");
                    stream = None;
                    (schedule, strip, take, count) = (None, None, None, None);
                    booth.camera(&mut ui, Shown::Stopped);
                }
            }
        }
        // The countdown and the pictures, as their times come.
        if let Some(steps) = schedule.as_mut() {
            while let Some(step) = steps.due(sys::clock()) {
                match step {
                    Step::Count(figure) => {
                        count = Some(figure);
                        booth.counting(&mut ui, figure);
                        println!("photobooth: countdown {figure} at {} ms", ms_since(began));
                    }
                    Step::Photo(index) => {
                        count = None;
                        take = Some(index);
                        booth.photo(&mut ui, index + 1);
                    }
                }
            }
        }
        if taken == SHOTS {
            let done = strip.take();
            (schedule, take, count, taken) = (None, None, None, 0);
            if let Some(done) = done {
                println!("photobooth: strip of {SHOTS} taken in {} ms", ms_since(began));
                booth.saving(&mut ui);
                ui.frame()?;
                let keep = booth.keep_photos(&ui);
                match files.as_mut() {
                    Some(folder) => match save(folder, &done, keep) {
                        Ok(name) => {
                            drop(done);
                            if let Some(picture) = read_back(folder, &name) {
                                booth.show_strip(&mut ui, picture);
                            }
                            booth.finished(&mut ui, Ok(Some(&name)));
                        }
                        Err(why) => {
                            println!("photobooth: not saved: {why:?}");
                            if let Some(picture) = done.thumbnail() {
                                booth.show_strip(&mut ui, picture);
                            }
                            booth.finished(&mut ui, Err(&why));
                        }
                    },
                    None => {
                        println!("photobooth: strip not kept: no folder");
                        if let Some(picture) = done.thumbnail() {
                            booth.show_strip(&mut ui, picture);
                        }
                        booth.finished(&mut ui, Ok(None));
                    }
                }
            }
        }
        let wait = if stream.is_some() { sys::clock() } else { sys::after_ms(250) };
        loop {
            match ui.wait(wait)? {
                Event::Timeout => break,
                event => booth.handle(&mut ui, event),
            }
        }
        for request in booth.take_requests() {
            match request {
                Request::Start if stream.is_some() && schedule.is_none() => {
                    began = sys::clock();
                    (schedule, strip, take, count, taken) = (Some(Schedule::new(began)), Some(Strip::new()), None, None, 0);
                    booth.started(&mut ui);
                    println!("photobooth: strip started ({:?})", booth.effect(&ui));
                }
                Request::Cancel if schedule.is_some() => {
                    (schedule, strip, take, count, taken) = (None, None, None, None, 0);
                    booth.cancelled(&mut ui);
                    println!("photobooth: strip cancelled");
                }
                _ => (),
            }
        }
    };
    if let (Some(_), Some(camera)) = (stream.take(), camera.as_mut()) {
        let _ = camera.stop(soon());
    }
    let seconds = (sys::clock() - started).max(1);
    println!("photobooth: {} after {shown} frames shown, {}.{} a second", if closed { "closed" } else { "ended" },
             shown * 1_000_000_000 / seconds, shown * 10_000_000_000 / seconds % 10);
    Ok(())
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let result = run(&b);
    if let Err(error) = &result {
        println!("photobooth: ended {error:?}");
    }
    if result.is_ok() { 0 } else { 1 }
}
