//! oscar-file-chooser: the system file picker's window (oscar_file_chooser). The launcher starts it for one request
//! and it ends with the user's answer.
//!
//! Bootstrap: `window`, a connection for a modal child of the asking app's window; `files`, the user's files, read-only
//! (it lists them; the launcher opens what is chosen); `answer`, the channel it tells the launcher on; `resources` or
//! `fonts-pack`, its fonts. Values: `mode` (`open` or `save`), `extensions` (comma-separated, none for any), `name`
//! (where saving starts), `locale`, and `width`/`height`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{boxed::Box, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{Directory, FileError},
    sys,
};
use oscar_file_chooser::{Answer, CANCELED, OK, chosen, extension, file_name};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, FileChoice, FileDialog, FileEntry, Scale, Ui, UiOptions, m};
use oscar_ui_native::{WindowBackend, preferences};

dross_rt::main!(main);

const WIDTH: u32 = 560;
const HEIGHT: u32 = 380;
/// The most a folder shows.
const MAX_ROWS: usize = 4096;

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("file chooser bootstrap");
    let _ = sys::close(bootstrap);
    let Some(answer) = b.handle("answer") else {
        println!("file-chooser: no answer channel");
        return 1;
    };
    let tell = |status: i32, path: &str| {
        let _ = sys::channel_write(answer, &Answer { status, path: String::from(path) }.encode(), &[]);
    };
    let status = choose(&b).unwrap_or_else(|why| {
        println!("file-chooser: {why}");
        None
    });
    match status {
        Some(path) => tell(OK, &path),
        None => tell(CANCELED, ""),
    }
    0
}

/// The path the user chose, or None if they canceled or closed the window.
fn choose(b: &Bootstrap) -> Result<Option<String>, &'static str> {
    let window = b.handle("window").ok_or("no window")?;
    // SAFETY: the bootstrap's handle, which only this uses.
    let mut files = b
        .handle("files")
        .and_then(|handle| Directory::new(unsafe { OwnedHandle::from_raw(handle) }).ok())
        .ok_or("no files")?;
    let saving = match b.value("mode") {
        Some("open") => false,
        Some("save") => true,
        _ => return Err("no mode"),
    };
    // The dialog keeps its extensions for its life, which is this program's.
    let extensions: Vec<&'static str> = b
        .value("extensions")
        .unwrap_or("")
        .split(',')
        .filter(|e| extension(e))
        .map(|e| &*Box::leak(String::from(e).into_boxed_str()))
        .collect();
    let extensions: &'static [&'static str] = Box::leak(extensions.into_boxed_slice());
    let name = b.value("name").filter(|name| file_name(name)).unwrap_or("");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, b);
    if text.families().is_empty() {
        return Err("no fonts");
    }
    let tags = preferences(b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&if saving { m::save_file() } else { m::open_file() });
    let backend = WindowBackend::open(window, width, height, &title).map_err(|_| "the window server refused the window")?;
    let mut ui = Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text, intl }).map_err(|_| "no window")?;
    let mut dialog = if saving { FileDialog::save(&mut ui, name, None) } else { FileDialog::open(&mut ui) };
    if !extensions.is_empty() {
        dialog = dialog.only(extensions);
    }
    let listed = list(&mut files, "").unwrap_or_default();
    dialog.show(&mut ui, "", listed);
    println!("file-chooser: window open ({})", if saving { "save" } else { "open" });
    loop {
        let event = match ui.wait(u64::MAX) {
            Ok(event) => event,
            // The app's window went, and its child with it.
            Err(_) => return Ok(None),
        };
        if matches!(event, Event::CloseRequested) {
            return Ok(None);
        }
        match dialog.handle(&mut ui, &event) {
            Some(FileChoice::List(folder)) => {
                // A folder that can't be read shows empty, as one with nothing the user can pick.
                let listed = if folder.is_empty() || chosen(&folder) { list(&mut files, &folder).unwrap_or_default() } else { Vec::new() };
                dialog.show(&mut ui, &folder, listed);
            }
            Some(FileChoice::Chosen(path)) if chosen(&path) => return Ok(Some(path)),
            Some(FileChoice::Chosen(_)) => {}
            Some(FileChoice::Cancel) => return Ok(None),
            None => {}
        }
    }
}

/// What a folder holds, "" being the top. Hidden names aren't listed: the dialog doesn't show them, and the launcher
/// won't open them.
fn list(files: &mut Directory, folder: &str) -> Result<Vec<FileEntry>, FileError> {
    let mut below;
    let directory = if folder.is_empty() {
        files
    } else {
        below = files.open_directory(folder, false, soon())?;
        &mut below
    };
    let (mut listed, mut cursor) = (Vec::new(), 0);
    loop {
        let (entries, next) = directory.list(cursor, soon())?;
        for entry in entries.into_iter().filter(|entry| file_name(&entry.name)) {
            listed.push(FileEntry { is_directory: entry.mode & 0o170000 == 0o040000, name: entry.name });
        }
        if next == 0 || listed.len() >= MAX_ROWS {
            return Ok(listed);
        }
        cursor = next;
    }
}
