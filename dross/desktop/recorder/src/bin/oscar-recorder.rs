//! oscar-recorder: records the microphone to `Recording N.wav` (mono, 16-bit, 48 kHz) in the directory it is given.
//! Bootstrap: `window`, `microphone` (a capture endpoint; only a program with microphone reach gets one), `files` (a
//! directory capability), fonts as `file/NAME`, value `locale`. The microphone is on only between Record and Stop.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use audiod::capture::{MAX_READ_FRAMES, client};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{Directory, File, FileError, open_flags},
    sys,
};
use oscar_intl::Intl;
use oscar_recorder::{HEIGHT, MAX_FRAMES, Recorder, Request, WAV_HEADER, WIDTH, Why, file_name, m, mix, wav_header};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(30))
}
fn call() -> u64 {
    sys::after_ms(1000)
}

fn file_why(error: FileError) -> Why {
    match error {
        FileError::NoSpace => Why::DiskFull,
        FileError::Denied => Why::NotAllowed,
        other => Why::Other(format!("{other:?}")),
    }
}
fn native_why(error: dross_rt::Error) -> Why {
    match error {
        dross_rt::Error::Busy | dross_rt::Error::NoResources => Why::Busy,
        dross_rt::Error::AccessDenied => Why::NotAllowed,
        dross_rt::Error::PeerClosed | dross_rt::Error::BadHandle => Why::Gone,
        other => Why::Other(format!("{other:?}")),
    }
}

/// A recording under way: written as it arrives, under a temporary name until it is complete.
struct Take {
    file: File,
    saving: String,
    name: String,
    frames: u64,
    samples: Vec<u8>,
}

fn start(files: &mut Directory, microphone: Handle) -> Result<Take, Why> {
    let words = file_why;
    // The first number without a file.
    let mut name = None;
    for n in 1..10_000 {
        match files.info(&file_name(n), soon()) {
            Err(FileError::NotFound) => {
                name = Some(file_name(n));
                break;
            }
            Ok(_) => {}
            Err(e) => return Err(words(e)),
        }
    }
    let name = name.ok_or(Why::Other(String::from("Limit")))?;
    let saving = format!(".{name}.saving");
    let mut file = files.open(&saving, open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, soon()).map_err(words)?;
    file.write_all(0, &wav_header(0), soon()).map_err(words)?;
    if let Err(e) = client::start(microphone, call()) {
        drop(file);
        let _ = files.remove(&saving, soon());
        return Err(native_why(e));
    }
    Ok(Take { file, saving, name, frames: 0, samples: Vec::new() })
}

/// Writes what the microphone has queued. Returns the loudest sample.
fn pump(take: &mut Take, microphone: Handle) -> Result<u16, Why> {
    let mut peak = 0;
    for _ in 0..8 {
        let (reply, mut frames) = client::read(microphone, MAX_READ_FRAMES, call()).map_err(native_why)?;
        if reply.frames == 0 && reply.dropped == 0 {
            break;
        }
        take.samples.clear();
        // Frames the service could not deliver (the microphone's driver was replaced, or this program read too
        // slowly) are silence in the file, so the recording keeps its time.
        take.samples.resize(reply.dropped as usize * 2, 0);
        peak = peak.max(mix(&frames, reply.channels as usize, &mut take.samples));
        frames.fill(0);
        let room = ((MAX_FRAMES - take.frames) * 2) as usize;
        let bytes = &take.samples[..take.samples.len().min(room)];
        take.file.write_all(WAV_HEADER as u64 + take.frames * 2, bytes, soon()).map_err(file_why)?;
        take.frames += bytes.len() as u64 / 2;
        take.samples.fill(0);
    }
    Ok(peak)
}

/// Microphone off, then the file complete under its name.
fn finish(mut take: Take, files: &mut Directory, microphone: Handle) -> Result<String, Why> {
    let stopped = client::stop(microphone, call());
    let saved = (|| {
        take.file.write_all(0, &wav_header(take.frames), soon())?;
        take.file.sync(soon())?;
        files.rename(&take.saving, &take.name, soon())?;
        files.sync(soon())
    })();
    if let Err(e) = saved {
        let _ = files.remove(&take.saving, soon());
        return Err(file_why(e));
    }
    stopped.map_err(native_why)?;
    Ok(take.name)
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("recorder bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    let microphone = b.handle("microphone");
    // It connects again through the launcher's files-view when fsd restarts.
    let mut files = Directory::from_bootstrap(&b, "files");
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let Ok(backend) = WindowBackend::open(window, WIDTH, HEIGHT, &title) else {
        println!("the window server refused the window");
        return 1;
    };
    let Ok(mut ui) = Ui::open(backend, UiOptions { width: WIDTH, height: HEIGHT, scale: 1, text, intl }) else {
        println!("can't open the window");
        return 1;
    };
    let mut app = Recorder::build(&mut ui, microphone.is_some(), files.is_some());
    let mut opener = b.handle("open-document").and_then(|handle| {
        let watch = ui.backend_mut().watch(handle).ok()?;
        Some((handle, watch))
    });
    app.playback_available(&mut ui, opener.is_some());
    let mut playback_deadline = None;
    let mut take: Option<Take> = None;
    loop {
        if app.closed && take.is_none() {
            return 0;
        }
        // While recording, drain the microphone twenty times a second.
        let deadline = if take.is_some() { sys::after_ms(50) } else { u64::MAX };
        let event = match ui.wait(deadline.min(playback_deadline.unwrap_or(u64::MAX))) {
            Ok(event) => event,
            Err(e) => {
                println!("lost the window server: {e:?}");
                if let (Some(microphone), Some(_)) = (microphone, &take) {
                    let _ = client::stop(microphone, call());
                }
                return 1;
            }
        };
        if let Some(until) = playback_deadline && let Some((handle, watch)) = opener
            && (event == Event::Ready(watch) || sys::clock() >= until) {
            let mut answer = [1];
            let response = sys::channel_read(handle, &mut answer, &mut [], 0);
            if response != Ok((1, 0)) {
                let _ = sys::close(handle);
                opener = None;
            }
            if response != Ok((1, 0)) || answer[0] != 0 { app.playback_failed(&mut ui); }
            playback_deadline = None;
            app.playback_available(&mut ui, opener.is_some());
        }
        app.handle(&mut ui, event);
        let (Some(microphone), Some(files)) = (microphone, files.as_mut()) else { continue };
        let mut requests = app.take_requests();
        if let Some(current) = take.as_mut() {
            match pump(current, microphone) {
                Ok(peak) => app.progress(&mut ui, current.frames, peak),
                Err(why) => println!("recorder: {why:?}"),
            }
            if current.frames >= MAX_FRAMES {
                requests.push(Request::Stop);
            }
        }
        for request in requests {
            match (request, take.take()) {
                (Request::Play, None) => {
                    if let Some((handle, _)) = opener && let Some(name) = app.last_recording() {
                        if sys::channel_write(handle, name.as_bytes(), &[]).is_ok() {
                            playback_deadline = Some(sys::after_ms(5000));
                            app.playback_available(&mut ui, false);
                        } else { app.playback_failed(&mut ui); }
                    }
                }
                (Request::Start, None) => match start(files, microphone) {
                    Ok(new) => {
                        take = Some(new);
                        app.started(&mut ui);
                    }
                    Err(why) => app.start_failed(&mut ui, &why),
                },
                (Request::Stop, Some(current)) => match finish(current, files, microphone) {
                    Ok(name) => app.saved(&mut ui, &name),
                    Err(why) => app.save_failed(&mut ui, &why),
                },
                (_, current) => take = current,
            }
        }
    }
}
