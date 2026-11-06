//! oscar-webb3: a native program on dross. Bootstrap: `window`, `network` and `resolver` (the network service),
//! `files` (a directory to keep drafts and preferences under, in `.webb3/SERVER`; without it they last as long as the
//! program), `key` (a memory object holding the device key), `ca` (one holding PEM certificates to trust, for TLS), fonts as
//! `file/NAME`, values `webb3` (the server, HOST:PORT), `webb3-at` (with TLS, where to connect if not HOST; the server must
//! still prove it is HOST), `epoch` (the time at boot, for checking certificates and saying how old things are), `open` (a
//! task's number, to open once the list comes), `width`, `height`, `locale`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::sync::atomic::{AtomicU64, Ordering};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::{Directory, FileError, open_flags},
    sync::{Receiver, Sender, channel},
    sys,
    thread::{Options, spawn_with},
};
use oscar_http::native::NativeNetwork;
use oscar_tls::{MaybeTls, TlsConnector};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{AnyWindow, Event, FileEntry, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_webb3::{App, Disk, FileProblem, Files, HEIGHT, Net, News, Store, WIDTH, http::Client, m};

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    sys::random(&mut bytes).expect("random bytes");
    bytes
}

/// What a memory object holds, up to the padding of a boot module, which is whole pages.
fn read_text(memory: Handle) -> Option<String> {
    let size = sys::mem_size(memory).ok()?;
    let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: mapped readable for `size` bytes just now, and unmapped after this copy.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
    let _ = sys::vm_unmap(at, size);
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!text.is_empty()).then(|| text.to_string())
}

/// Seconds since 1970 when the machine booted, from `epoch`. No clock is set until it's known.
static BOOT_EPOCH: AtomicU64 = AtomicU64::new(0);
fn now() -> Option<u64> {
    let boot = BOOT_EPOCH.load(Ordering::Relaxed);
    (boot != 0).then(|| boot + sys::clock() / 1_000_000_000)
}
/// The same in milliseconds, for the window, once `now` works.
fn now_ms() -> i64 {
    (BOOT_EPOCH.load(Ordering::Relaxed) * 1000 + sys::clock() / 1_000_000) as i64
}

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(10))
}

/// Replaces the file only once the new text is on the disk, so that a crash leaves one or the other.
fn save(directory: &mut Directory, name: &str, bytes: &[u8]) -> Result<(), FileError> {
    let saving = format!(".{name}.saving");
    let saved = (|| {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let mut file = directory.open(&saving, flags, soon())?;
        file.write_all(0, bytes, soon())?;
        file.sync(soon())?;
        drop(file);
        directory.rename(&saving, name, soon())?;
        directory.sync(soon())
    })();
    saved.inspect_err(|_| {
        let _ = directory.remove(&saving, soon());
    })
}

/// What's for the thread that writes.
enum Write {
    File(String, Vec<u8>),
    Finish,
}

/// Saves on a thread of its own, as waiting for a disk would hold up the window. It starts at the first write.
struct DirectoryDisk {
    directory: Option<Directory>,
    writes: Option<(Sender<Write>, Receiver<()>)>,
}
impl DirectoryDisk {
    fn start(&mut self) {
        let Some(mut directory) = self.directory.take() else { return };
        let (writes, wanted) = channel();
        let (finished, done) = channel();
        let writer = spawn_with(Options { stack_bytes: 256 << 10, ..Options::default() }, move || {
            while let Ok(first) = wanted.recv() {
                // If it has fallen behind, only the newest of each file matters.
                let mut files: Vec<(String, Vec<u8>)> = Vec::new();
                let mut finishing = false;
                for write in core::iter::once(first).chain(wanted.try_iter()) {
                    match write {
                        Write::File(name, bytes) => {
                            files.retain(|(other, _)| *other != name);
                            files.push((name, bytes));
                        }
                        Write::Finish => finishing = true,
                    }
                }
                for (name, bytes) in files {
                    if let Err(why) = save(&mut directory, &name, &bytes) {
                        println!("webb3: can't save {name}: {why:?}");
                    }
                }
                if finishing {
                    let _ = finished.send(());
                    return;
                }
            }
        });
        match writer {
            Ok(writer) => {
                writer.detach();
                self.writes = Some((writes, done));
            }
            Err(why) => println!("webb3: can't start saving: {why:?}"),
        }
    }
}
impl Disk for DirectoryDisk {
    fn read(&mut self, name: &str, limit: usize) -> Option<Vec<u8>> {
        let mut file = self.directory.as_mut()?.open(name, open_flags::READ, soon()).ok()?;
        file.read_to_end(limit, soon()).ok()
    }
    fn write(&mut self, name: &str, bytes: Vec<u8>) {
        if self.writes.is_none() {
            self.start();
        }
        if let Some((writes, _)) = &self.writes {
            let _ = writes.send(Write::File(String::from(name), bytes));
        }
    }
    fn finish(&mut self) {
        if let Some((writes, done)) = &self.writes
            && writes.send(Write::Finish).is_ok()
        {
            let _ = done.recv_until(soon());
        }
    }
}

/// The directory it was given, for reading files to attach. Paths in it are relative to the top. Waiting for it holds up
/// only the network thread, which reads these.
struct DirectoryFiles(Directory);
impl Files for DirectoryFiles {
    fn list(&mut self, folder: &str) -> Option<Vec<FileEntry>> {
        let mut below;
        let directory = if folder.is_empty() {
            &mut self.0
        } else {
            below = self.0.open_directory(folder, false, soon()).ok()?;
            &mut below
        };
        let mut listed = Vec::new();
        let mut cursor = 0;
        loop {
            let (entries, next) = directory.list(cursor, soon()).ok()?;
            listed.extend(entries.into_iter().map(|entry| FileEntry { is_directory: entry.mode & 0o170000 == 0o040000, name: entry.name }));
            if next == 0 {
                return Some(listed);
            }
            cursor = next;
        }
    }
    fn size(&mut self, path: &str) -> Result<u64, FileProblem> {
        match self.0.info(path, soon()) {
            Ok(info) if !info.is_directory() => Ok(info.size),
            _ => Err(FileProblem::Unreadable),
        }
    }
    fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>, FileProblem> {
        let mut file = self.0.open(path, open_flags::READ, soon()).map_err(|_| FileProblem::Unreadable)?;
        match file.read_to_end(limit, Deadline::from_now(Duration::from_secs(30))) {
            Ok(bytes) => Ok(bytes),
            Err(FileError::TooLarge) => Err(FileProblem::TooLarge),
            Err(_) => Err(FileProblem::Unreadable),
        }
    }
}

/// Somewhere to keep things, in a folder for this server within the directory it was given, and the directory itself.
fn store(b: &Bootstrap, server: &str) -> (Option<Store>, Option<DirectoryFiles>) {
    // SAFETY: the launcher gave this one handle to this program.
    let Some(mut files) = b.handle("files").and_then(|handle| Directory::new(unsafe { OwnedHandle::from_raw(handle) }).ok()) else {
        return (None, None);
    };
    let name: String = server.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
    let opened = (|| {
        let made = |directory: &mut Directory, name: &str| match directory.create_directory(name, soon()) {
            Ok(()) | Err(FileError::Exists) => directory.open_directory(name, true, soon()),
            Err(why) => Err(why),
        };
        let mut ours = made(&mut files, ".webb3")?;
        made(&mut ours, &name)
    })();
    let store = match opened {
        Ok(directory) => Some(Store::open(Box::new(DirectoryDisk { directory: Some(directory), writes: None }))),
        Err(why) => {
            println!("webb3: nowhere to keep drafts: {why:?}");
            None
        }
    };
    (store, Some(DirectoryFiles(files)))
}

/// TLS if the program was given certificates to trust. Certificates that can't be read mean no connections.
fn connector(b: &Bootstrap) -> Result<MaybeTls<NativeNetwork>, String> {
    let inner = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let Some(ca) = b.handle("ca") else { return Ok(MaybeTls::Plain(inner)) };
    let roots = read_text(ca).ok_or(String::from("no certificates"))?;
    let peer = b.value("webb3-at").map(String::from);
    Ok(MaybeTls::Tls(TlsConnector { inner, config: oscar_tls::config(roots.as_bytes(), now)?, peer }))
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("webb3 bootstrap");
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
    let mut app = App::build(&mut ui, random);
    BOOT_EPOCH.store(b.value_u64("epoch").unwrap_or(0), Ordering::Relaxed);
    if now().is_some() {
        app.set_clock(now_ms);
    }
    let _ = ui.set_resizable(oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    let key = b.handle("key").and_then(read_text).unwrap_or_default();
    let address = b.value("webb3").map(String::from).unwrap_or_default();
    let (kept, files) = store(&b, &address);
    if let Some(kept) = kept {
        app.attach_store(&mut ui, kept);
    }
    let mut net = None;
    let connector = connector(&b);
    let mut open = b.value_u64("open");
    if key.is_empty() || address.is_empty() {
        app.say(&mut ui, m::no_key());
    } else if let Err(why) = connector {
        println!("webb3: {why}");
        app.say(&mut ui, m::no_certificates());
    } else if let Ok(connector) = connector {
        let (news, arrivals) = channel();
        net = Some((
            Net::start(Client { connector, address, key }, move |item| {
                let _ = news.send(item);
                waker.wake();
            }),
            arrivals,
        ));
        if let (Some((net, _)), Some(files)) = (&mut net, files) {
            net.set_files(Box::new(files));
        }
    }
    // The window that chooses a file to attach, while it's open.
    let mut file_window: Option<Ui<WindowBackend>> = None;
    let mut waiter = AnyWindow::new();
    loop {
        if app.file_window_wanted() {
            file_window = app.open_file_window(&mut ui);
        }
        if let Some(window) = &mut file_window {
            app.sync_file_window(window);
        }
        if let Some((net, _)) = &mut net {
            for request in app.take_requests() {
                net.request(request);
            }
        }
        if app.closed {
            app.finish();
            return 0;
        }
        let mut windows: Vec<&mut Ui<WindowBackend>> = Vec::with_capacity(2);
        windows.push(&mut ui);
        windows.extend(file_window.as_mut());
        let (from, event) = match waiter.wait(&mut windows, app.wake_at()) {
            Ok(answer) => answer,
            // A file window that's gone is one the user closed.
            Err((1, _)) => (1, Event::CloseRequested),
            Err((_, e)) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        drop(windows);
        if let (1, Some(window)) = (from, &mut file_window) {
            if !app.file_window_event(window, event) {
                file_window = None;
            }
            continue;
        }
        match event {
            Event::Woken => {
                if let Some((_, arrivals)) = &net {
                    let news: Vec<_> = arrivals.try_iter().collect();
                    for item in news {
                        // How the connection is doing, for the log: counts and errors, not what the tasks say.
                        match &item {
                            News::Lists { sessions, machines, .. } => {
                                println!("webb3: {} tasks, {} machines", sessions.len(), machines.len());
                            }
                            News::Page { page, .. } => println!("webb3: a page of {} items", page.items.len()),
                            News::Image { picture, .. } => println!("webb3: a picture, shown: {}", picture.is_some()),
                            News::Offline(why) | News::Failed(why) | News::Refused(why) => println!("webb3: {why}"),
                            News::SignedOut => println!("webb3: the server refused the key"),
                            _ => {}
                        }
                        let task = match (&item, open) {
                            (News::Lists { sessions, .. }, Some(number)) => {
                                sessions.iter().find(|s| s.number == number as i64).map(|s| s.id.clone())
                            }
                            _ => None,
                        };
                        app.news(&mut ui, item);
                        if let Some(task) = task {
                            open = None;
                            app.open_task(&mut ui, &task);
                        }
                    }
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
