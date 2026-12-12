//! oscar-six: a native program on dross, for files in the directory it is given. Bootstrap: `window`, `files` (a directory
//! capability), fonts as `file/NAME`, values `width`, `height`, `locale`, `args` (a file to open). A file's path is relative to
//! the directory; a leading slash means the same.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
use oscar_six::{
    CONFIG_FILE, Failure, HEIGHT, MAX_FILE, MIN_HEIGHT, MIN_WIDTH, Request, Six, WIDTH,
    buffer::Snapshot,
    m,
    project::{Hit, Ignore, IgnoreStack, search_bytes},
    vim::{After, Pattern},
};
use six_run::{Ask, Tell};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{AnyWindow, Event, FileEntry, Scale, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

const WORKER_STACK: u64 = 256 << 10;
/// How many threads read files to search them, each with its own connection to the filesystem service.
const SEARCHERS: usize = 3;
/// Files past this aren't searched: they're not what's being looked for. Each searcher reads a file whole, so a 32-bit
/// machine, which may have 112 MB in all, searches smaller ones.
#[cfg(target_pointer_width = "64")]
const MOST_SEARCHED: usize = 16 << 20;
#[cfg(target_pointer_width = "32")]
const MOST_SEARCHED: usize = 2 << 20;
/// Hits from one file, and how many a search goes on to.
const MOST_IN_A_FILE: usize = 200;
const MOST_FILES: usize = 200_000;
/// How often to try again to give the helper what its channel wouldn't take, in nanoseconds.
const HELPER_RETRY: u64 = 2_000_000;
/// How deep a walk goes: further than anyone's tree, short of a stack's end.
const MOST_DEPTH: usize = 48;
/// A permission set that needs no asking for, as every new file gets it.
const NEW_FILE_BITS: u32 = 0o644;

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

/// `has_files` says whether there are any: a machine with no disk has none to refuse.
fn failure(intl: &Intl, error: FileError, has_files: bool) -> Failure {
    if !has_files {
        return Failure::Other(intl.format(&m::no_files()));
    }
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
    TreeListed { folder: String, entries: Vec<FileEntry> },
    Files(Vec<String>),
    Hits(Vec<Hit>),
    SearchDone,
    Config(String),
}

/// What goes to the worker, which reads and writes so that the window never waits on the disk.
enum Job {
    Read { buffer: usize, path: String },
    Write { buffer: usize, path: String, text: Snapshot, after: After },
    List(String),
    ListTree(String),
    FindFiles,
    Config,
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

/// Every file below a directory that `.gitignore` leaves in, up to a limit. `keep_going` can stop it early.
fn walk(files: &mut Directory, folder: &str, depth: usize, ignore: &mut IgnoreStack, found: &mut Vec<String>, keep_going: &dyn Fn() -> bool) {
    if depth > MOST_DEPTH || found.len() >= MOST_FILES || !keep_going() {
        return;
    }
    let Ok(entries) = list_all(files, folder) else { return };
    if entries.iter().any(|entry| entry.name == ".gitignore") {
        let path = if folder.is_empty() { String::from(".gitignore") } else { format!("{folder}/.gitignore") };
        if let Ok(bytes) = read(files, &path) {
            ignore.add(folder, Ignore::parse(&String::from_utf8_lossy(&bytes)));
        }
    }
    let mut below = Vec::new();
    for entry in entries {
        let path = if folder.is_empty() { entry.name.clone() } else { format!("{folder}/{}", entry.name) };
        let (is_directory, is_file) = (entry.mode & 0o170000 == 0o040000, entry.mode & 0o170000 == 0o100000);
        if !(is_directory || is_file) || ignore.ignored(&path, is_directory) {
            continue;
        }
        if is_directory {
            below.push(path);
        } else {
            found.push(path);
        }
    }
    for path in below {
        walk(files, &path, depth + 1, ignore, found, keep_going);
    }
    ignore.leave(folder);
}

fn list_all(files: &mut Directory, folder: &str) -> Result<Vec<dross_rt::protocol::filesystem::Entry>, FileError> {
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
        listed.extend(entries);
        if next == 0 {
            return Ok(listed);
        }
        cursor = next;
    }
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

/// The Linux helper, once it's been asked for.
struct Helper {
    image: Option<Handle>,
    launch: Option<Handle>,
    channel: Option<Handle>,
    source: u32,
    /// What the channel won't take yet, in order.
    waiting: alloc::collections::VecDeque<Vec<u8>>,
}
impl Helper {
    /// Sends it something, starting it first if need be. False if there's no helper to start.
    fn send(&mut self, ui: &mut Ui<WindowBackend>, ask: &Ask) -> bool {
        if self.channel.is_none() && !self.start(ui) {
            return false;
        }
        self.waiting.extend(ask.clone().pieces());
        self.flush()
    }
    /// Sends what the channel will take. False if there's no one on the other end.
    fn flush(&mut self) -> bool {
        let Some(channel) = self.channel else { return false };
        while let Some(message) = self.waiting.front() {
            match sys::channel_write(channel, message, &[]) {
                Ok(()) => {
                    self.waiting.pop_front();
                }
                Err(dross_rt::Error::PeerClosed) => {
                    self.waiting.clear();
                    return false;
                }
                Err(_) => return true,
            }
        }
        true
    }
    fn start(&mut self, ui: &mut Ui<WindowBackend>) -> bool {
        let Some(image) = self.image else { return false };
        let Ok((ours, theirs)) = sys::channel_create() else { return false };
        let boot = dross_rt::bootstrap::Builder::default().handle("control", theirs);
        let boot = match boot.send() {
            Ok(boot) => boot,
            Err(_) => {
                let _ = sys::close(theirs);
                let _ = sys::close(ours);
                return false;
            }
        };
        let process = match sys::spawn_linux_on(self.launch, image, &["six-run"], &["HOME=/root"], Some(boot)) {
            Ok(process) => process,
            Err(error) => {
                println!("can't start six-run: {error:?}");
                let _ = sys::close(boot);
                let _ = sys::close(ours);
                return false;
            }
        };
        let _ = sys::close(process);
        match ui.backend_mut().watch(ours) {
            Ok(source) => self.source = source,
            Err(_) => {
                let _ = sys::close(ours);
                return false;
            }
        }
        self.channel = Some(ours);
        true
    }
    /// Everything it has said, for each thing the program is to hear. False if it's gone, so that what it was doing won't end.
    fn read(&mut self, mut heard: impl FnMut(Tell)) -> bool {
        let Some(channel) = self.channel else { return false };
        let mut bytes = alloc::vec![0u8; 64 << 10];
        loop {
            match sys::channel_read(channel, &mut bytes, &mut [], 0) {
                Ok((length, _)) => {
                    if let Some(tell) = Tell::decode(&bytes[..length]) {
                        heard(tell);
                    }
                }
                Err(dross_rt::Error::PeerClosed) => {
                    self.waiting.clear();
                    return false;
                }
                Err(_) => return true,
            }
        }
    }
}

/// The threads that look for text: one that walks the tree and those that read what it finds. A search with a newer generation
/// than theirs takes over from one under way. Case follows what's typed.
fn start_search(mut directories: Vec<Directory>, work: dross_rt::sync::Receiver<(u64, String)>, generation: Arc<AtomicU64>, news: dross_rt::sync::Sender<News>, waker: oscar_ui_native::Waker) {
    let Some(mut walker) = directories.pop() else { return };
    let (paths_to_read, paths) = channel::<(u64, String, Arc<Pattern>)>();
    let paths = Arc::new(paths);
    let pending = Arc::new(AtomicUsize::new(0));
    let walking = Arc::new(AtomicBool::new(false));
    let options = Options { stack_bytes: WORKER_STACK, ..Options::default() };
    for mut directory in directories {
        let (paths, pending, walking, generation, news) = (paths.clone(), pending.clone(), walking.clone(), generation.clone(), news.clone());
        let _ = thread::spawn_with(options, move || {
            for (number, path, pattern) in core::iter::from_fn(|| paths.recv().ok()) {
                if number == generation.load(Ordering::Relaxed)
                    && let Ok(mut file) = directory.open(&path, open_flags::READ, soon())
                    && let Ok(bytes) = file.read_to_end(MOST_SEARCHED, soon())
                {
                    let hits = search_bytes(&pattern, &path, &bytes, MOST_IN_A_FILE);
                    if !hits.is_empty() {
                        let _ = news.send(News::Hits(hits));
                        waker.wake();
                    }
                }
                let left = pending.fetch_sub(1, Ordering::AcqRel) - 1;
                if left == 0 && !walking.load(Ordering::Acquire) && number == generation.load(Ordering::Relaxed) {
                    let _ = news.send(News::SearchDone);
                    waker.wake();
                }
            }
        });
    }
    let _ = thread::spawn_with(options, move || {
        for (number, query) in work.iter() {
            // What's typed decides the case, as with smart case in the editor.
            let Ok(pattern) = Pattern::new(&query, true, true, false) else {
                let _ = news.send(News::SearchDone);
                waker.wake();
                continue;
            };
            let pattern = Arc::new(pattern);
            walking.store(true, Ordering::Release);
            let current = || generation.load(Ordering::Relaxed) == number;
            let mut found = Vec::new();
            walk(&mut walker, "", 0, &mut IgnoreStack::new(), &mut found, &current);
            for path in found {
                if !current() {
                    break;
                }
                pending.fetch_add(1, Ordering::AcqRel);
                let _ = paths_to_read.send((number, path, pattern.clone()));
            }
            walking.store(false, Ordering::Release);
            if pending.load(Ordering::Acquire) == 0 && current() {
                let _ = news.send(News::SearchDone);
                waker.wake();
            }
        }
    });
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
    // It connects again through the launcher's files-view when fsd restarts.
    let mut files = Directory::from_bootstrap(&b, "files");
    let has_files = files.is_some();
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
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text, intl }) {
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
    // Searching has connections of its own, so that a save never waits behind it.
    let (search_jobs, search_work) = channel::<(u64, String)>();
    let generation = Arc::new(AtomicU64::new(0));
    let mut searchers = Vec::new();
    if let Some(root) = files.as_mut() {
        for _ in 0..SEARCHERS + 1 {
            if let Ok(directory) = root.open_directory("", false, soon()) {
                searchers.push(directory);
            }
        }
    }
    let worker = Options { stack_bytes: WORKER_STACK, ..Options::default() };
    start_search(searchers, search_work, generation.clone(), news.clone(), waker);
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
                    Job::ListTree(folder) => tell(News::TreeListed { folder, entries: Vec::new() }),
                    Job::FindFiles => tell(News::Files(Vec::new())),
                    Job::Config => {}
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
                Job::ListTree(folder) => {
                    let entries = list_files(files, &folder).unwrap_or_default();
                    tell(News::TreeListed { folder, entries });
                }
                Job::FindFiles => {
                    let mut found = Vec::new();
                    walk(files, "", 0, &mut IgnoreStack::new(), &mut found, &|| true);
                    tell(News::Files(found));
                }
                Job::Config => {
                    if let Ok(bytes) = read(files, CONFIG_FILE)
                        && let Ok(text) = String::from_utf8(bytes)
                    {
                        tell(News::Config(text));
                    }
                }
            }
        }
    });
    if let Err(e) = started {
        println!("can't start the file thread: {e:?}");
        return 1;
    }
    if let Some(path) = b.value("files-path") {
        app.set_files_path(path);
    }
    let _ = jobs.send(Job::Config);

    if let Some(path) = b.value("args") {
        app.open_at_start(&mut ui, path);
    }
    let mut dialog: Option<Ui<WindowBackend>> = None;
    let mut waiter = AnyWindow::new();
    let mut helper = Helper { image: b.handle("helper"), launch: b.handle("unix-launch"), channel: None, source: 0, waiting: Default::default() };
    loop {
        if app.closed {
            return 0;
        }
        for said in app.take_log() {
            println!("{said}");
        }
        // Soon, if the helper hasn't taken everything yet.
        let deadline = if helper.waiting.is_empty() { u64::MAX } else { sys::clock() + HELPER_RETRY };
        let mut open: Vec<&mut Ui<WindowBackend>> = Vec::with_capacity(2);
        open.push(&mut ui);
        open.extend(dialog.as_mut());
        let (from, event) = match waiter.wait(&mut open, deadline) {
            Ok(answer) => answer,
            // A dialog that's gone is one that was closed.
            Err((1, _)) => (1, Event::CloseRequested),
            Err((_, e)) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        drop(open);
        if !helper.waiting.is_empty() && !helper.flush() {
            app.helper_missing(&mut ui);
        }
        match (from, &mut dialog) {
            (1, Some(window)) => app.dialog_event(window, event),
            _ => {
                if let Event::Ready(source) = event
                    && source == helper.source
                {
                    let mut told = Vec::new();
                    let alive = helper.read(|tell| told.push(tell));
                    for tell in told {
                        app.helper_told(&mut ui, tell);
                    }
                    if !alive {
                        println!("the helper has gone");
                        app.helper_missing(&mut ui);
                    }
                } else if event == Event::Woken {
                    for item in arrivals.try_iter() {
                        match item {
                            News::Read { buffer, path, result } => {
                                let result = result.map_err(|error| failure(ui.intl(), error, has_files));
                                app.read_done(&mut ui, buffer, &path, result);
                            }
                            News::Written { buffer, path, result, after } => {
                                let result = result.map_err(|error| failure(ui.intl(), error, has_files));
                                app.write_done(&mut ui, buffer, &path, result, after);
                            }
                            News::Listed { folder, entries } => {
                                if let Some(window) = &mut dialog {
                                    app.dialog_listed(window, &folder, entries);
                                }
                            }
                            News::TreeListed { folder, entries } => app.tree_listed(&mut ui, &folder, entries),
                            News::Files(paths) => app.files_found(&mut ui, paths),
                            News::Hits(hits) => app.hits_found(&mut ui, hits),
                            News::SearchDone => app.search_done(&mut ui),
                            News::Config(text) => app.apply_config(&mut ui, &text),
                        }
                    }
                } else {
                    app.handle(&mut ui, event);
                }
            }
        }
        // Opening a window can ask for its listing, so this goes round until nothing's left.
        loop {
            let requests = app.take_requests();
            if requests.is_empty() {
                break;
            }
            for request in requests {
                let _ = match request {
                    Request::Read { buffer, path } => jobs.send(Job::Read { buffer, path }),
                    Request::Write { buffer, path, text, after } => jobs.send(Job::Write { buffer, path, text, after }),
                    Request::List(folder) => jobs.send(Job::List(folder)),
                    Request::ListTree(folder) => jobs.send(Job::ListTree(folder)),
                    Request::FindFiles => jobs.send(Job::FindFiles),
                    Request::SearchFiles(pattern) => {
                        let number = generation.fetch_add(1, Ordering::Relaxed) + 1;
                        let _ = search_jobs.send((number, pattern));
                        Ok(())
                    }
                    Request::Helper(ask) => {
                        if !helper.send(&mut ui, &ask) {
                            app.helper_missing(&mut ui);
                        }
                        Ok(())
                    }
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
        }
    }
}
