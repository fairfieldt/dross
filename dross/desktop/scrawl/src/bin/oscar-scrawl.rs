//! oscar-scrawl: a native program on dross, for files in the directory it is given. Bootstrap: `window`, `files` (a
//! directory capability), fonts and `file/en-words.txt` (a sorted word list) as `file/NAME`, values `width`, `height`,
//! `locale`, `args` (a file to open). A file's path is relative to the directory; a leading slash means the same.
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
use oscar_scrawl::{Failure, HEIGHT, MAX_FILE, MIN_HEIGHT, MIN_WIDTH, Request, Scrawl, ToolKind, WIDTH, WORDS_FILE, autosave_path, m, spell::Dictionary};
use oscar_text::TextSystem;
use oscar_text_native::map_font;
use oscar_ui::{AnyWindow, Event, FileEntry, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

const WORDS: &str = "file/en-words.txt";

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

fn read_bytes(files: &mut Option<Directory>, path: &str, most: usize) -> Result<Vec<u8>, FileError> {
    let files = files.as_mut().ok_or(FileError::Denied)?;
    let mut file = files.open(relative(path), open_flags::READ, soon())?;
    file.read_to_end(most, soon())
}

fn read(files: &mut Option<Directory>, path: &str, intl: &Intl) -> Result<String, Failure> {
    let bytes = read_bytes(files, path, MAX_FILE).map_err(|e| failure(intl, e))?;
    String::from_utf8(bytes).map_err(|_| Failure::NotText)
}

fn read_text(files: &mut Option<Directory>, path: &str) -> Option<String> {
    String::from_utf8(read_bytes(files, path, MAX_FILE).ok()?).ok()
}

/// Replaces the file only once the new bytes are on the disk, so that a crash leaves one or the other.
fn write_bytes(files: &mut Option<Directory>, path: &str, content: &[u8]) -> Result<(), FileError> {
    let files = files.as_mut().ok_or(FileError::Denied)?;
    let path = relative(path);
    let writing = match path.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.saving"),
        None => format!(".{path}.saving"),
    };
    let saved = (|| {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let mut file = files.open(&writing, flags, soon())?;
        file.write_all(0, content, soon())?;
        file.sync(soon())?;
        drop(file);
        files.rename(&writing, path, soon())?;
        files.sync(soon())
    })();
    saved.inspect_err(|_| {
        let _ = files.remove(&writing, soon());
    })
}

/// What's in a directory, "" being the top.
fn list_files(files: &mut Option<Directory>, folder: &str) -> Result<Vec<FileEntry>, FileError> {
    let top = files.as_mut().ok_or(FileError::Denied)?;
    let mut below;
    let directory = if folder.is_empty() {
        top
    } else {
        below = top.open_directory(folder, false, soon())?;
        &mut below
    };
    let (mut listed, mut cursor) = (Vec::new(), 0);
    loop {
        let (entries, next) = directory.list(cursor, soon())?;
        for entry in entries {
            listed.push(FileEntry { is_directory: entry.mode & 0o170000 == 0o040000, name: entry.name });
        }
        if next == 0 {
            return Ok(listed);
        }
        cursor = next;
    }
}

fn make_parent(files: &mut Option<Directory>, path: &str) {
    if let (Some(files), Some((above, _))) = (files.as_mut(), relative(path).rsplit_once('/')) {
        let _ = files.create_directory(above, soon());
    }
}

/// What every window needs to open: the mapped fonts and the user's languages.
struct Windows<'a> {
    fonts: &'a [&'static [u8]],
    tags: &'a [&'a str],
}
impl Windows<'_> {
    fn text(&self, cache: usize) -> TextSystem {
        let mut text = TextSystem::new(cache);
        for font in self.fonts {
            text.register(font);
        }
        text
    }
    fn open_tool(&self, app: &mut Scrawl, ui: &mut Ui<WindowBackend>, tool: ToolKind) -> Option<Ui<WindowBackend>> {
        let (width, height) = tool.size();
        let intl = Intl::new(self.tags);
        let title = intl.format(&tool.title());
        let title: String = title.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect();
        let window = ui.backend().open_another(width, height, &title, tool.over_page()).ok().and_then(|backend| {
            Ui::open(backend, UiOptions { width, height, scale: 1, text: self.text(1 << 20), intl }).ok()
        });
        match window {
            Some(mut window) => {
                app.tool_opened(ui, &mut window, tool);
                Some(window)
            }
            None => {
                app.tool_refused(ui, tool);
                None
            }
        }
    }
}

fn serve(
    app: &mut Scrawl,
    ui: &mut Ui<WindowBackend>,
    tool: &mut Option<Ui<WindowBackend>>,
    windows: &Windows,
    files: &mut Option<Directory>,
    messages: &Intl,
) -> bool {
    let requests = app.take_requests();
    let any = !requests.is_empty();
    for request in requests {
        match request {
            Request::OpenTool(chosen) => {
                // Its pixels go back to the window server's budget first.
                *tool = None;
                *tool = windows.open_tool(app, ui, chosen);
            }
            Request::ListFiles(folder) => {
                if let Some(window) = tool {
                    let entries = list_files(files, &folder).unwrap_or_default();
                    app.files_listed(window, &folder, entries);
                }
            }
            Request::Open(path) => match read(files, &path, messages) {
                Ok(content) => {
                    let autosave = read_text(files, &autosave_path(Some(&path)));
                    app.opened(ui, &path, &content, autosave);
                }
                Err(failure) => app.open_failed(ui, &path, &failure),
            },
            Request::Save { path, text, backup } => {
                if let Some((backup, previous)) = backup {
                    let _ = write_bytes(files, &backup, previous.as_bytes());
                }
                match write_bytes(files, &path, text.as_bytes()) {
                    Ok(()) => app.saved(ui, &path, &text),
                    Err(error) => app.save_failed(ui, &path, &failure(messages, error)),
                }
            }
            Request::Autosave { path, text } => {
                if let Err(error) = write_bytes(files, &path, text.as_bytes()) {
                    println!("autosave: {error:?}");
                }
            }
            Request::DropAutosave(path) => {
                if let Some(files) = files.as_mut() {
                    let _ = files.remove(relative(&path), soon());
                }
            }
            Request::ReadPicture(path) => {
                let bytes = read_bytes(files, &path, oscar_image::MAX_FILE).ok();
                app.picture_read(ui, &path, bytes.as_deref());
            }
            Request::CopyPicture { from, to } => {
                let bytes = read_bytes(files, &from, oscar_image::MAX_FILE).ok();
                let good = bytes.as_deref().is_some_and(|b| oscar_image::decode(b, 1, 1).is_some());
                make_parent(files, &to);
                let copied = good && bytes.as_deref().is_some_and(|b| write_bytes(files, &to, b).is_ok());
                app.picture_copied(ui, copied.then_some(to.as_str()), &from);
            }
            Request::SaveWords(text) => {
                if let Err(error) = write_bytes(files, WORDS_FILE, text.as_bytes()) {
                    println!("own words: {error:?}");
                }
            }
        }
    }
    any
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("scrawl bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let fonts: Vec<&'static [u8]> = b
        .handles
        .iter()
        .filter(|(name, _)| name.starts_with("file/") && name != WORDS)
        .filter_map(|(_, handle)| map_font(*handle).ok())
        .collect();
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let windows = Windows { fonts: &fonts, tags: &tags };
    let text = windows.text(4 << 20);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    let words = b.handle(WORDS).and_then(|handle| map_font(handle).ok()).unwrap_or(&[]);
    // SAFETY: the launcher gave this one handle to this program.
    let mut files = b.handle("files").and_then(|handle| Directory::new(unsafe { OwnedHandle::from_raw(handle) }).ok());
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
    let mut app = Scrawl::build(&mut ui, Dictionary::new(words));
    // The server refuses a minimum over the window's own size.
    let _ = ui.set_resizable(MIN_WIDTH.min(width), MIN_HEIGHT.min(height));
    if let Some(own) = read_text(&mut files, WORDS_FILE) {
        app.set_own_words(&mut ui, &own);
    }
    match b.value("args") {
        Some(path) => match read(&mut files, path, &messages) {
            Ok(content) => {
                let autosave = read_text(&mut files, &autosave_path(Some(path)));
                app.opened(&mut ui, path, &content, autosave);
            }
            Err(failure) => app.open_failed(&mut ui, path, &failure),
        },
        None => {
            let autosave = read_text(&mut files, &autosave_path(None));
            app.started(&mut ui, autosave);
        }
    }
    let mut tool: Option<Ui<WindowBackend>> = None;
    let mut retitle = true;
    let mut waiter = AnyWindow::new();
    // Requests served may have changed something to answer at once.
    let mut deadline = sys::clock();
    loop {
        if let Some(window) = &mut tool {
            app.sync_tool(&ui, window);
        }
        let mut open: Vec<&mut Ui<WindowBackend>> = Vec::with_capacity(2);
        open.push(&mut ui);
        open.extend(tool.as_mut());
        let (from, event) = match waiter.wait(&mut open, deadline) {
            Ok(answer) => answer,
            // A tool window that's gone is one the user closed.
            Err((1, _)) => (1, Event::CloseRequested),
            Err((_, e)) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        drop(open);
        match (from, &mut tool) {
            (1, Some(window)) => app.handle_tool(&mut ui, window, event),
            _ => retitle |= app.handle(&mut ui, event),
        }
        if !app.tool_open() {
            tool = None;
        }
        let served = serve(&mut app, &mut ui, &mut tool, &windows, &mut files, &messages);
        if retitle || served {
            retitle = false;
            let title = ui.intl().format(&app.title());
            // A title too long for the protocol keeps the previous one.
            let title: String = title.chars().filter(|c| !matches!(c, '\u{2068}' | '\u{2069}')).collect();
            let _ = ui.set_title(&title);
        }
        if app.closed {
            return 0;
        }
        deadline = if served { sys::clock() } else { app.deadline() };
    }
}
