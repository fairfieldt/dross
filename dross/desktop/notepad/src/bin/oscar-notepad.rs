//! oscar-notepad: a native program on dross, for files in the directory it is given. Bootstrap: `window`, `files` (a
//! directory capability), fonts as `file/NAME`, values `width`, `height`, `locale`, `args` (a file to open). A file's
//! path is relative to the directory; a leading slash means the same.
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
use oscar_intl::Intl;
use oscar_notepad::{Failure, HEIGHT, MAX_FILE, Notepad, Request, WIDTH, m};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

fn failure(intl: &Intl, error: FileError) -> Failure {
    Failure::Other(match error {
        FileError::NotFound => intl.format(&m::not_found()),
        FileError::Denied => intl.format(&m::not_allowed()),
        FileError::IsDirectory | FileError::NotDirectory | FileError::Invalid => intl.format(&m::bad_name()),
        FileError::NoSpace => intl.format(&m::disk_full()),
        FileError::TooLarge => return Failure::TooLarge,
        error => format!("{error:?}"),
    })
}

fn relative(path: &str) -> &str {
    path.trim_start_matches('/')
}

fn read(files: &mut Option<Directory>, path: &str, intl: &Intl) -> Result<String, Failure> {
    let files = files.as_mut().ok_or_else(|| failure(intl, FileError::Denied))?;
    let mut file = files.open(relative(path), open_flags::READ, soon()).map_err(|e| failure(intl, e))?;
    let bytes = file.read_to_end(MAX_FILE, soon()).map_err(|e| failure(intl, e))?;
    String::from_utf8(bytes).map_err(|_| Failure::NotText)
}

/// Replaces the file only once the new text is on the disk, so that a crash leaves one or the other.
fn write(files: &mut Option<Directory>, path: &str, content: &str, intl: &Intl) -> Result<(), Failure> {
    let files = files.as_mut().ok_or_else(|| failure(intl, FileError::Denied))?;
    let path = relative(path);
    let saving = match path.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.saving"),
        None => format!(".{path}.saving"),
    };
    let saved = (|| {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let mut file = files.open(&saving, flags, soon())?;
        file.write_all(0, content.as_bytes(), soon())?;
        file.sync(soon())?;
        drop(file);
        files.rename(&saving, path, soon())?;
        files.sync(soon())
    })();
    saved.map_err(|e| {
        let _ = files.remove(&saving, soon());
        failure(intl, e)
    })
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("notepad bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    // SAFETY: the launcher gave this one handle to this program.
    let mut files = b.handle("files").and_then(|handle| Directory::new(unsafe { OwnedHandle::from_raw(handle) }).ok());
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let messages = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = Notepad::build(&mut ui);
    let _ = ui.set_resizable(oscar_notepad::MIN_WIDTH, oscar_notepad::MIN_HEIGHT);
    if let Some(path) = b.value("args") {
        match read(&mut files, path, &messages) {
            Ok(content) => app.opened(&mut ui, path, &content),
            Err(failure) => app.open_failed(&mut ui, path, &failure),
        }
    }
    loop {
        if app.closed {
            return 0;
        }
        let event = match ui.wait(u64::MAX) {
            Ok(event) => event,
            Err(e) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        let mut retitle = app.handle(&mut ui, event);
        for request in app.take_requests() {
            match request {
                Request::Open(path) => match read(&mut files, &path, &messages) {
                    Ok(content) => app.opened(&mut ui, &path, &content),
                    Err(failure) => app.open_failed(&mut ui, &path, &failure),
                },
                Request::Save(path, content) => match write(&mut files, &path, &content, &messages) {
                    Ok(()) => app.saved(&mut ui, &path, &content),
                    Err(failure) => app.save_failed(&mut ui, &path, &failure),
                },
            }
            retitle = true;
        }
        if retitle {
            let title = ui.intl().format(&app.title());
            // A title too long for the protocol keeps the previous one.
            let title: String = title.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect();
            let _ = ui.set_title(&title);
        }
    }
}
