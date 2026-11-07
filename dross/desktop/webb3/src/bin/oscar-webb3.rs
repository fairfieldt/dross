//! oscar-webb3: a native program on dross. Bootstrap: `window`, `network` and `resolver` (the network service),
//! `files` (a directory to save and attach files from, and to keep drafts and preferences under, in `.webb3/SERVER`, and pasted
//! keys in `.webb3/servers.json`; without it they last as long as the program, and nothing can be saved), `key` (a memory object holding the device key), `ca` (one holding PEM certificates to trust, for TLS), fonts as
//! `file/NAME`, values `proxy` (HOST:PORT of a SOCKS5 proxy to connect through), `webb3` (the server, HOST:PORT), `webb3-at` (with TLS, where to connect if not HOST; the server must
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
    protocol::filesystem::{Directory, File, FileError, open_flags},
    sync::{Receiver, Sender, channel},
    sys,
    thread::{Options, spawn_with},
};
use oscar_http::{native::NativeNetwork, socks::Socks5};
use oscar_tls::{MaybeTls, TlsConnector};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{AnyWindow, Event, FileEntry, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, Waker, preferences};
use oscar_webb3::{App, Disk, FileProblem, Files, HEIGHT, Net, News, ServerList, Store, WIDTH, endpoints::{Answer, Api}, files::{DiskError, SaveDisk, SaveFile, Stamp}, http::Client, m, route::Route, servers::origin_of};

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

/// Opens a directory in another, making it if need be.
fn made(directory: &mut Directory, name: &str) -> Result<Directory, FileError> {
    match directory.create_directory(name, soon()) {
        Ok(()) | Err(FileError::Exists) => directory.open_directory(name, true, soon()),
        Err(why) => Err(why),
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

/// The directory it was given, for saving files in. Only the thread that writes files uses this.
struct DirectorySaves(Directory);
struct DirectorySave(File);

/// How long the disk has to do one thing, with a good deal to write already waiting for it.
fn patiently() -> Deadline {
    Deadline::from_now(Duration::from_secs(120))
}

fn disk_error(error: FileError) -> DiskError {
    match error {
        FileError::NoSpace => DiskError::NoSpace,
        FileError::IsDirectory | FileError::NotDirectory | FileError::Invalid | FileError::Limit | FileError::NotFound => DiskError::BadName,
        _ => DiskError::Failed,
    }
}

impl SaveDisk for DirectorySaves {
    fn stamp(&mut self, path: &str) -> Result<Option<Stamp>, DiskError> {
        match self.0.info(path, patiently()) {
            Ok(info) if info.is_directory() => Err(DiskError::BadName),
            Ok(info) => Ok(Some(Stamp { inode: info.inode, size: info.size, modified: info.modified })),
            Err(FileError::NotFound) => Ok(None),
            Err(error) => Err(disk_error(error)),
        }
    }
    fn create(&mut self, path: &str) -> Result<Box<dyn SaveFile>, DiskError> {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let file = self.0.open(path, flags, patiently()).map_err(disk_error)?;
        Ok(Box::new(DirectorySave(file)))
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), DiskError> {
        self.0.rename(from, to, patiently()).map_err(disk_error)
    }
    fn remove(&mut self, path: &str) {
        let _ = self.0.remove(path, patiently());
    }
    fn sync(&mut self) -> Result<(), DiskError> {
        self.0.sync(patiently()).map_err(disk_error)
    }
}
impl SaveFile for DirectorySave {
    fn write(&mut self, at: u64, bytes: &[u8]) -> Result<(), DiskError> {
        self.0.write_all(at, bytes, patiently()).map_err(disk_error)
    }
    fn sync(&mut self) -> Result<(), DiskError> {
        self.0.sync(patiently()).map_err(disk_error)
    }
}

/// Somewhere to keep things, in a folder for this server within the directory it was given.
fn store(files: &mut Option<Directory>, server: &str) -> Option<Store> {
    let name: String = server.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' }).collect();
    let opened = made(files.as_mut()?, ".webb3").and_then(|mut ours| made(&mut ours, &name));
    match opened {
        Ok(directory) => Some(Store::open(Box::new(DirectoryDisk { directory: Some(directory), writes: None }))),
        Err(why) => {
            println!("webb3: nowhere to keep drafts: {why:?}");
            None
        }
    }
}

/// The servers there are pasted keys for, which belong to no one server.
fn server_list(files: &mut Option<Directory>) -> ServerList {
    let opened = files.as_mut().map(|files| made(files, ".webb3"));
    match opened {
        Some(Ok(directory)) => ServerList::open(Box::new(DirectoryDisk { directory: Some(directory), writes: None })),
        Some(Err(why)) => {
            println!("webb3: nowhere to keep servers: {why:?}");
            ServerList::in_memory()
        }
        None => ServerList::in_memory(),
    }
}

/// Where to connect, and with what.
struct Connection {
    /// HOST:PORT.
    address: String,
    key: String,
    /// With TLS, where to connect if not HOST.
    at: Option<String>,
    /// Whether it must have TLS: a pasted key is only ever sent that way.
    tls_only: bool,
}

/// The server the program was started with.
fn boot_connection(b: &Bootstrap) -> Option<Connection> {
    let key = b.handle("key").and_then(read_text)?;
    let address = b.value("webb3").map(String::from).filter(|address| !address.is_empty())?;
    Some(Connection { address, key, at: b.value("webb3-at").map(String::from), tls_only: false })
}

/// TLS if the program was given certificates to trust. Certificates that can't be read mean no connections.
fn connector(b: &Bootstrap, network: &NativeNetwork, connection: &Connection) -> Result<MaybeTls<Socks5<NativeNetwork>>, String> {
    let inner = Socks5 { inner: network.clone(), proxy: b.value("proxy").map(String::from) };
    let Some(ca) = b.handle("ca") else {
        if connection.tls_only {
            return Err(String::from("no certificates"));
        }
        return Ok(MaybeTls::Plain(inner));
    };
    let roots = read_text(ca).ok_or(String::from("no certificates"))?;
    Ok(MaybeTls::Tls(TlsConnector { inner, config: oscar_tls::config(roots.as_bytes(), now)?, peer: connection.at.clone() }))
}

/// A window's worth of client, for one server: what's kept for it, and the thread that talks to it.
fn begin(
    b: &Bootstrap,
    network: &NativeNetwork,
    ui: &mut Ui<WindowBackend>,
    app: &mut App,
    files: &mut Option<Directory>,
    servers: ServerList,
    waker: Waker,
) -> Option<(Net, Receiver<News>)> {
    let boot = boot_connection(b);
    let tls = b.handle("ca").is_some();
    let boot_address = boot.as_ref().map(|boot| origin_of(&boot.address, tls));
    let connection = match servers.current() {
        Some(server) => Some(Connection { address: server.host_port.clone(), key: server.key.clone(), at: None, tls_only: true }),
        None => boot,
    };
    match &connection {
        Some(connection) => app.set_origin(origin_of(&connection.address, tls)),
        None => app.set_origin(String::new()),
    }
    app.set_servers(servers, boot_address.as_deref(), tls);
    if let Some(connection) = &connection
        && let Some(store) = store(files, &connection.address)
    {
        app.attach_store(ui, store);
    }
    let Some(connection) = connection else {
        app.say(ui, m::no_key());
        // Somewhere to paste a key.
        app.go(ui, Route::Settings(Some(String::from("servers"))));
        return None;
    };
    let connector = match connector(b, network, &connection) {
        Ok(connector) => connector,
        Err(why) => {
            println!("webb3: {why}");
            app.say(ui, m::no_certificates());
            return None;
        }
    };
    let (news, arrivals) = channel();
    let client = Client { connector, address: connection.address, key: connection.key };
    let mut net = Net::start(client, move |item| {
        let _ = news.send(item);
        waker.wake();
    });
    // It reads what's attached, on a handle of its own.
    if let Some(own) = files.as_mut().and_then(|files| files.open_directory("", false, soon()).ok()) {
        net.set_files(Box::new(DirectoryFiles(own)));
    }
    if let Some(own) = files.as_mut().and_then(|files| files.open_directory("", true, soon()).ok()) {
        net.set_save_disk(Box::new(DirectorySaves(own)));
    }
    Some((net, arrivals))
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
    // SAFETY: the launcher gave this one handle to this program.
    let mut files = b.handle("files").and_then(|files| Directory::new(unsafe { OwnedHandle::from_raw(files) }).ok());
    let servers = server_list(&mut files);
    // Held here, as the last connector to go would close it, and there may be another server to come.
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let mut net = begin(&b, &network, &mut ui, &mut app, &mut files, servers, waker);
    let mut open = b.value_u64("open");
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
            // What the server last heard of this window stands for over a minute, unless it hears otherwise.
            if let Some((_, arrivals)) = net.as_ref().filter(|_| app.said_closing()) {
                let until = Deadline::from_now(Duration::from_secs(1));
                while let Ok(news) = arrivals.recv_until(until) {
                    if matches!(news, News::Answer(Answer::Presence(_)) | News::ApiFailed { call: Api::Presence { .. }, .. }) {
                        break;
                    }
                }
            }
            app.finish();
            return 0;
        }
        if app.take_switch() {
            // Closes every connection. What the old window was doing goes with it, and what it kept is on the disk.
            drop(net.take());
            file_window = None;
            open = None;
            let servers = app.take_servers();
            app.finish();
            app.dismantle(&mut ui);
            app = App::build(&mut ui, random);
            if now().is_some() {
                app.set_clock(now_ms);
            }
            net = begin(&b, &network, &mut ui, &mut app, &mut files, servers, waker);
            continue;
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
            if !app.file_window_event(&mut ui, window, event) {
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
                            News::Downloaded(id) => println!("webb3: saved file {id}"),
                            News::DownloadFailed { id, problem } => println!("webb3: didn't save file {id}: {problem:?}"),
                            _ => {}
                        }
                        let task = match (&item, open) {
                            (News::Lists { sessions, .. }, Some(number)) => {
                                sessions.iter().find(|s| s.number == number as i64).map(|s| s.id.clone())
                            }
                            _ => None,
                        };
                        app.hear(&mut ui, item);
                        if let Some(task) = task {
                            open = None;
                            app.open_task(&mut ui, &task);
                        }
                    }
                    app.heard(&mut ui);
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
