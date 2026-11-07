//! oscar-six: a native program on dross, for files in the directory it is given. Bootstrap: `window`, `files` (a directory
//! capability), fonts as `file/NAME`, values `width`, `height`, `locale`, `args` (a file to open). A file's path is relative to
//! the directory; a leading slash means the same.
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
    protocol::filesystem::{Directory, FileError, MAX_TRANSFER, open_flags},
    sync::channel,
    sys,
    thread::{self, Options},
};
use oscar_intl::Intl;
use oscar_six::{Failure, HEIGHT, MAX_FILE, MIN_HEIGHT, MIN_WIDTH, Request, Six, WIDTH, buffer::Snapshot, m, vim::After};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{AnyWindow, Event, FileEntry, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

const WORKER_STACK: u64 = 256 << 10;
/// A permission set that needs no asking for, as every new file gets it.
const NEW_FILE_BITS: u32 = 0o644;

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

/// What the worker has done.
enum News {
    Read { buffer: usize, path: String, result: Result<Vec<u8>, FileError> },
    Written { buffer: usize, path: String, result: Result<(), FileError>, after: After },
    Listed { folder: String, entries: Vec<FileEntry> },
}

/// What goes to the worker, which reads and writes so that the window never waits on the disk.
enum Job {
    Read { buffer: usize, path: String },
    Write { buffer: usize, path: String, text: Snapshot, after: After },
    List(String),
}

fn read(files: &mut Directory, path: &str) -> Result<Vec<u8>, FileError> {
    let mut file = files.open(relative(path), open_flags::READ, soon())?;
    file.read_to_end(MAX_FILE, soon())
}

/// Replaces the file only once the new text is on the disk, so that a crash leaves one or the other. It keeps the old file's
/// permissions. A file's bytes go out in the pieces a request can carry.
fn write(files: &mut Directory, path: &str, text: &Snapshot) -> Result<(), FileError> {
    let path = relative(path);
    let saving = match path.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.saving"),
        None => format!(".{path}.saving"),
    };
    let bits = match files.info(path, soon()) {
        Ok(info) => info.mode & 0o777,
        Err(FileError::NotFound) => NEW_FILE_BITS,
        Err(error) => return Err(error),
    };
    let saved = (|| {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let mut file = files.open(&saving, flags, soon())?;
        let mut pending: Vec<u8> = Vec::with_capacity(MAX_TRANSFER);
        let mut offset = 0u64;
        let mut failed = None;
        text.chunks(|mut piece| {
            while !piece.is_empty() && failed.is_none() {
                let room = MAX_TRANSFER - pending.len();
                let (now, later) = piece.split_at(room.min(piece.len()));
                pending.extend_from_slice(now);
                piece = later;
                if pending.len() == MAX_TRANSFER {
                    match file.write_all(offset, &pending, soon()) {
                        Ok(()) => offset += pending.len() as u64,
                        Err(error) => failed = Some(error),
                    }
                    pending.clear();
                }
            }
        });
        if let Some(error) = failed {
            return Err(error);
        }
        file.write_all(offset, &pending, soon())?;
        if bits != NEW_FILE_BITS {
            file.set_permissions(bits, soon())?;
        }
        file.sync(soon())?;
        drop(file);
        files.rename(&saving, path, soon())?;
        files.sync(soon())
    })();
    saved.inspect_err(|_| {
        let _ = files.remove(&saving, soon());
    })
}

/// What's in a directory, "" being the top.
fn list_files(files: &mut Directory, folder: &str) -> Result<Vec<FileEntry>, FileError> {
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
        for entry in entries {
            listed.push(FileEntry { is_directory: entry.mode & 0o170000 == 0o040000, name: entry.name });
        }
        if next == 0 {
            return Ok(listed);
        }
        cursor = next;
    }
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("six bootstrap");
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
    let files = b.handle("files").and_then(|handle| Directory::new(unsafe { OwnedHandle::from_raw(handle) }).ok());
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let waker = backend.waker();
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = Six::build(&mut ui, width, height);
    // The server refuses a minimum over the window's own size.
    let _ = ui.set_resizable(MIN_WIDTH.min(width), MIN_HEIGHT.min(height));

    let (jobs, work) = channel::<Job>();
    let (news, arrivals) = channel::<News>();
    let worker = Options { stack_bytes: WORKER_STACK, ..Options::default() };
    let started = thread::spawn_with(worker, move || {
        let mut files = files;
        let tell = |item: News| {
            let _ = news.send(item);
            waker.wake();
        };
        for job in work.iter() {
            let Some(files) = files.as_mut() else {
                match job {
                    Job::Read { buffer, path } => tell(News::Read { buffer, path, result: Err(FileError::Denied) }),
                    Job::Write { buffer, path, after, .. } => tell(News::Written { buffer, path, result: Err(FileError::Denied), after }),
                    Job::List(folder) => tell(News::Listed { folder, entries: Vec::new() }),
                }
                continue;
            };
            match job {
                Job::Read { buffer, path } => {
                    let result = match read(files, &path) {
                        // A new file is one that isn't there yet.
                        Err(FileError::NotFound) => Ok(Vec::new()),
                        other => other,
                    };
                    tell(News::Read { buffer, path, result });
                }
                Job::Write { buffer, path, text, after } => {
                    let result = write(files, &path, &text);
                    tell(News::Written { buffer, path, result, after });
                }
                Job::List(folder) => {
                    let entries = list_files(files, &folder).unwrap_or_default();
                    tell(News::Listed { folder, entries });
                }
            }
        }
    });
    if let Err(e) = started {
        println!("can't start the file thread: {e:?}");
        return 1;
    }

    if let Some(path) = b.value("args") {
        app.open_at_start(&mut ui, path);
    }
    let mut dialog: Option<Ui<WindowBackend>> = None;
    let mut waiter = AnyWindow::new();
    loop {
        if app.closed {
            return 0;
        }
        let mut open: Vec<&mut Ui<WindowBackend>> = Vec::with_capacity(2);
        open.push(&mut ui);
        open.extend(dialog.as_mut());
        let (from, event) = match waiter.wait(&mut open, u64::MAX) {
            Ok(answer) => answer,
            // A dialog that's gone is one that was closed.
            Err((1, _)) => (1, Event::CloseRequested),
            Err((_, e)) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        drop(open);
        match (from, &mut dialog) {
            (1, Some(window)) => app.dialog_event(window, event),
            _ => {
                if event == Event::Woken {
                    for item in arrivals.try_iter() {
                        match item {
                            News::Read { buffer, path, result } => {
                                let result = result.map_err(|error| failure(ui.intl(), error));
                                app.read_done(&mut ui, buffer, &path, result);
                            }
                            News::Written { buffer, path, result, after } => {
                                let result = result.map_err(|error| failure(ui.intl(), error));
                                app.write_done(&mut ui, buffer, &path, result, after);
                            }
                            News::Listed { folder, entries } => {
                                if let Some(window) = &mut dialog {
                                    app.dialog_listed(window, &folder, entries);
                                }
                            }
                        }
                    }
                } else {
                    app.handle(&mut ui, event);
                }
            }
        }
        for request in app.take_requests() {
            let _ = match request {
                Request::Read { buffer, path } => jobs.send(Job::Read { buffer, path }),
                Request::Write { buffer, path, text, after } => jobs.send(Job::Write { buffer, path, text, after }),
                Request::List(folder) => jobs.send(Job::List(folder)),
                Request::ShowFileWindow => {
                    dialog = app.open_file_window(&mut ui);
                    Ok(())
                }
                Request::CloseFileWindow => {
                    dialog = None;
                    Ok(())
                }
            };
        }
        // Asking for a listing can come from opening the window, just above.
        for request in app.take_requests() {
            if let Request::List(folder) = request {
                let _ = jobs.send(Job::List(folder));
            }
        }
    }
}
