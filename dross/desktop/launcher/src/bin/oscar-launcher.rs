//! oscar-launcher: the program that holds the desktop's program images. The window server tells it when
//! the hot key is pressed; it opens its window, and starts what's chosen on a new connection it hands the
//! window server. Bootstrap: `windowd`, the private channel; `module/NAME`, images of the programs that
//! can be started; `file/NAME`, fonts passed on to them; values `iwad` for Doom, `quake` for where Quake's data is and
//! the environment Mesa needs for it, `server` for the chat, `webb3` for the webb3 client, `start`, a command to start
//! at once, and `locale`.
//! `services`, a view of the service broker: every start of a
//! program connects it afresh to the services its entry names, so any number can run. Its `programs` service holds the
//! list of programs as `apps.conf`, read at each opening, and their images as `bin/VERSION/NAME` for this window protocol,
//! read at each start. They take the place of what's built in. See `tools/ship.py`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec, vec::Vec};
use dross_abi::rights;
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    deadline::{Deadline, Duration},
    println,
    protocol::{
        directory::{Client, ENDPOINT_RIGHTS},
        schema::{PROTOCOL_FILES, PROTOCOL_NETWORK},
    },
    owned::OwnedHandle,
    protocol::filesystem::{Directory, FileError, open_flags},
    sys,
};
use oscar_desktop::protocol::VERSION;
use oscar_desktop_native::windowd::{
    LAUNCHER_CONNECT, LAUNCHER_CONNECT_CENTERED, LAUNCHER_HOT_KEY,
};
use oscar_intl::Intl;
use oscar_launcher::{HEIGHT, Launcher, Outcome, Program, Reach, WIDTH, app_line, m};
use oscar_text::TextSystem;
use oscar_text_native::map_font;
use oscar_ui::{BackendError, Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

const WINDOW_SERVER_BIT: u64 = 40;

/// What it takes to start one program.
struct Entry {
    command: &'static str,
    module: &'static str,
    name: fn() -> oscar_intl::Msg,
    size: (u32, u32),
    environment: Environment,
    /// What it reaches through the broker: bootstrap name, service, protocol.
    services: &'static [(&'static str, &'static str, u32)],
    /// The Linux helper it starts programs through, by the module it's in.
    helper: Option<&'static str>,
}
const NETWORK: (&str, &str, u32) = ("network", "net/connect", PROTOCOL_NETWORK);
const FILES: (&str, &str, u32) = ("files", "files", PROTOCOL_FILES);
const SOURCE: (&str, &str, u32) = ("files", "source", PROTOCOL_FILES);
/// The largest program it reads from the disk.
const MAX_PROGRAM: usize = 256 << 20;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Environment {
    Linux,
    Native,
}
const ENTRIES: &[Entry] = &[
    Entry {
        command: "terminal",
        module: "module/oscar-term",
        name: m::terminal,
        size: (760, 500),
        environment: Environment::Linux,
        services: &[],
        helper: None,
    },
    Entry {
        command: "notepad",
        module: "module/oscar-notepad",
        name: m::notepad,
        size: (560, 420),
        environment: Environment::Native,
        services: &[FILES],
        helper: None,
    },
    Entry {
        command: "six",
        module: "module/oscar-six",
        name: m::six,
        size: (900, 640),
        environment: Environment::Native,
        services: &[SOURCE],
        helper: Some("six-run"),
    },
    Entry {
        command: "scrawl",
        module: "module/oscar-scrawl",
        name: m::scrawl,
        size: (800, 600),
        environment: Environment::Native,
        services: &[FILES],
        helper: None,
    },
    Entry {
        command: "oscar chat",
        module: "module/oscar-chat-gui",
        name: m::chat,
        size: (520, 400),
        environment: Environment::Native,
        services: &[NETWORK],
        helper: None,
    },
    Entry {
        command: "doom",
        module: "module/oscar-doom",
        name: m::doom,
        size: (640, 400),
        environment: Environment::Linux,
        services: &[],
        helper: None,
    },
    Entry {
        command: "quake",
        module: "module/oscar-quake",
        name: m::quake,
        size: (960, 600),
        environment: Environment::Linux,
        services: &[],
        helper: None,
    },
    // QuakeSpasm, where the GPU has OpenGL and no Vulkan. It reads back each frame, so a small window shows many more of them:
    // desktop/quakegl/README.md.
    Entry {
        command: "quake",
        module: "module/oscar-quakegl",
        name: m::quake,
        size: (640, 400),
        environment: Environment::Linux,
        services: &[],
        helper: None,
    },
    Entry {
        command: "webb3",
        module: "module/oscar-webb3",
        name: m::webb3,
        size: (800, 640),
        environment: Environment::Native,
        services: &[FILES, NETWORK],
        helper: None,
    },
    Entry {
        command: "python",
        module: "module/oscar-python",
        name: m::python,
        size: (640, 400),
        environment: Environment::Native,
        services: &[FILES],
        helper: None,
    },
    Entry {
        command: "controls",
        module: "module/oscar-controls",
        name: m::controls,
        size: (640, 520),
        environment: Environment::Native,
        services: &[],
        helper: None,
    },
];
/// A program that can be started, from either list.
#[derive(Clone)]
struct App {
    command: String,
    program: String,
    name: String,
    size: (u32, u32),
    environment: Environment,
    services: Vec<(&'static str, &'static str, u32)>,
    helper: Option<&'static str>,
}
impl App {
    fn from_entry(entry: &Entry, intl: &Intl) -> Self {
        Self {
            command: String::from(entry.command),
            program: String::from(entry.module.trim_start_matches("module/")),
            name: intl.format(&(entry.name)()),
            size: entry.size,
            environment: entry.environment,
            services: entry.services.to_vec(),
            helper: entry.helper,
        }
    }
    fn from_line(line: oscar_launcher::AppLine) -> Self {
        // One program has a helper so far, and it's named after it.
        let helper = line.reach.contains(&Reach::Linux).then_some("six-run");
        Self {
            command: line.command,
            program: line.program,
            name: line.name,
            size: line.size,
            environment: if line.native { Environment::Native } else { Environment::Linux },
            services: line
                .reach
                .iter()
                .filter_map(|reach| match reach {
                    Reach::Files => Some(FILES),
                    Reach::Source => Some(SOURCE),
                    Reach::Network => Some(NETWORK),
                    Reach::Linux => None,
                })
                .collect(),
            helper,
        }
    }
}
/// Python has no window of its own: it's the console of a terminal started with it.
const TERMINAL: &str = "module/oscar-terminal";

struct Desktop<'a> {
    b: &'a Bootstrap,
    /// `grant/PROGRAM/NAME` handles, which reach only that program, as NAME. Memory, such as a key, goes to every start.
    /// A channel serves one client, so it goes to the first; `services` is what gives every start its own.
    grants: Vec<(String, Handle)>,
    services: Option<Client>,
    windowd: Handle,
    font_bytes: Vec<&'static [u8]>,
    tags: Vec<String>,
    available: Vec<App>,
    running: Vec<Handle>,
}
impl Desktop<'_> {
    fn text(&self) -> TextSystem {
        let mut system = TextSystem::new(1 << 20);
        for font in &self.font_bytes {
            system.register(font);
        }
        system
    }

    /// A new connection for this start of the program, for each service its entry names.
    fn connect(&mut self, entry: &App, mut boot: Builder) -> Result<Builder, Error> {
        let Some(broker) = &mut self.services else {
            // A directory given as a grant is at the same place, and it's this that says where.
            if entry.services.contains(&SOURCE)
                && let Some(path) = self.b.value("source-path")
            {
                boot = boot.value("files-path", path);
            }
            return Ok(boot);
        };
        for (name, service, protocol) in &entry.services {
            let until = Deadline::from_now(Duration::from_secs(35));
            let connection = match broker.connect(service, *protocol, ENDPOINT_RIGHTS, until) {
                Ok(connection) => {
                    // Where it is, for what it starts on the Linux side, which goes by paths.
                    if *service == SOURCE.1
                        && let Some(path) = self.b.value("source-path")
                    {
                        boot = boot.value("files-path", path);
                    }
                    Ok(connection)
                }
                // A boot image from before there was `source`.
                Err(_) if *service == SOURCE.1 => broker.connect(FILES.1, *protocol, ENDPOINT_RIGHTS, until),
                Err(error) => Err(error),
            };
            let connection = match connection {
                Ok(connection) => connection,
                // No disk here yet: these programs run without files, and can't save.
                Err(error) if *protocol == PROTOCOL_FILES => {
                    println!("launcher: {service}: {error:?}");
                    continue;
                }
                Err(error) => {
                    println!("launcher: {service}: {error:?}");
                    return Err(Error::NoResources);
                }
            };
            boot = boot.handle(name, connection.endpoint.into_raw());
        }
        Ok(boot)
    }

    /// The shipped version of a program, as memory, if there is one. Anything wrong with it leaves the built-in one.
    fn shipped(&mut self, program: &str) -> Option<Handle> {
        let bytes = self.read_shipped(&format!("bin/{VERSION}/{program}"))?;
        let size = (bytes.len() as u64).next_multiple_of(4096);
        let memory = sys::mem_create(size, 0).ok()?;
        let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE).ok();
        let Some(at) = at else {
            let _ = sys::close(memory);
            return None;
        };
        // SAFETY: the mapping just made holds at least this many bytes, and nothing else has it yet.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
        let _ = sys::vm_unmap(at, size);
        Some(memory)
    }

    /// A file from the `programs` service, if it's there.
    fn read_shipped(&mut self, path: &str) -> Option<Vec<u8>> {
        let until = || Deadline::from_now(Duration::from_secs(35));
        let connection = self.services.as_mut()?.connect("programs", PROTOCOL_FILES, ENDPOINT_RIGHTS, until()).ok()?;
        let mut programs = Directory::new(connection.endpoint).ok()?;
        programs
            .open(path, open_flags::READ, until())
            .and_then(|mut file| file.read_to_end(MAX_PROGRAM, until()))
            .inspect_err(|error| {
                if !matches!(error, FileError::NotFound) {
                    println!("launcher: {path}: {error:?}");
                }
            })
            .ok()
    }

    /// Finds out what can be started: the list on the disk, or else what's built in.
    fn refresh(&mut self) {
        if let Some(text) = self.read_shipped("apps.conf").and_then(|bytes| String::from_utf8(bytes).ok()) {
            self.available = text.lines().filter_map(app_line).map(App::from_line).collect();
            return;
        }
        let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        let intl = Intl::new(&tags);
        let b = self.b;
        self.available = ENTRIES
            .iter()
            .filter(|e| b.handle(e.module).is_some())
            .filter(|e| e.command != "python" || b.handle(TERMINAL).is_some())
            .map(|e| App::from_entry(e, &intl))
            .collect();
    }

    fn start(&mut self, entry: &App) -> Result<(), Error> {
        let (ours, theirs) = sys::channel_create()?;
        if let Err(error) = sys::channel_write(self.windowd, LAUNCHER_CONNECT, &[theirs]) {
            let _ = sys::close(ours);
            let _ = sys::close(theirs);
            return Err(error);
        }
        let (width, height) = entry.size;
        let mut boot = Builder::default()
            .handle("window", ours)
            .value("width", &format!("{width}"))
            .value("height", &format!("{height}"));
        if let Some(locale) = self.b.value("locale") {
            boot = boot.value("locale", locale);
        }
        for name in ["server", "server-wait", "proxy", "webb3", "webb3-at", "epoch", "open"] {
            if let Some(value) = self.b.value(name) {
                boot = boot.value(name, value);
            }
        }
        for (name, handle) in &self.b.handles {
            if name.starts_with("file/") {
                boot = boot.handle(
                    name,
                    sys::dup(*handle, rights::READ | rights::MAP | rights::TRANSFER)?,
                );
            }
        }
        let granted = format!("grant/{}/", entry.program);
        let mut used = Vec::new();
        for (at, (name, handle)) in self.grants.iter().enumerate() {
            if let Some(name) = name.strip_prefix(&granted) {
                if sys::mem_size(*handle).is_ok() {
                    boot = boot.handle(name, sys::dup(*handle, rights::READ | rights::MAP | rights::TRANSFER)?);
                } else {
                    boot = boot.handle(name, *handle);
                    used.push(at);
                }
            }
        }
        for at in used.into_iter().rev() {
            self.grants.remove(at);
        }
        // A helper's image goes with it, which it starts by itself and can read but not change.
        if let Some(helper) = entry.helper {
            let shipped_helper = self.shipped(helper);
            let image = shipped_helper.or(self.b.handle(&format!("module/{helper}")));
            if let Some(image) = image {
                boot = boot.handle("helper", sys::dup(image, rights::READ | rights::MAP | rights::TRANSFER)?);
            }
            if let Some(memory) = shipped_helper {
                let _ = sys::close(memory);
            }
        }
        let program = entry.program.as_str();
        let shipped = self.shipped(program);
        let image = shipped.or(self.b.handle(&format!("module/{program}"))).ok_or(Error::InvalidArgs)?;
        let started = self.run(entry, boot, image, program);
        if let Some(memory) = shipped {
            let _ = sys::close(memory);
        }
        if started.is_ok() {
            println!("launcher: started {program}{}", if shipped.is_some() { " from disk" } else { "" });
        }
        started
    }

    fn run(&mut self, entry: &App, boot: Builder, image: Handle, program: &str) -> Result<(), Error> {
        // The window goes to the terminal, and the program gets the other end of the terminal's stream.
        if entry.command == "python" {
            let shipped = self.shipped("oscar-terminal");
            let terminal = shipped.or(self.b.handle(TERMINAL)).ok_or(Error::InvalidArgs)?;
            let (stream, console) = sys::channel_create()?;
            let window = boot.handle("terminal", stream).value("title", &entry.name).send()?;
            let started = sys::spawn(terminal, "oscar-terminal", Some(window), u64::MAX);
            if let Some(memory) = shipped {
                let _ = sys::close(memory);
            }
            self.running.push(started?);
            let python = self.connect(entry, Builder::default().handle("console", console))?.send()?;
            self.running.push(sys::spawn(image, program, Some(python), u64::MAX)?);
            return Ok(());
        }
        let boot = self.connect(entry, boot)?.send()?;
        if entry.environment == Environment::Native {
            let process = sys::spawn(image, program, Some(boot), u64::MAX)?;
            self.running.push(process);
            return Ok(());
        }
        let iwad = self.b.value("iwad").unwrap_or("/freedoom1.wad");
        let doom = ["oscar-doom", "-iwad", iwad, "-warp", "1", "1", "-nosound"];
        let quake = ["oscar-quake", "-basedir", self.b.value("quake").unwrap_or("/root/quake")];
        let plain = [program];
        let argv: &[&str] = match entry.command.as_str() {
            "doom" => &doom,
            "quake" => &quake,
            _ => &plain,
        };
        let mut environment = vec![String::from("HOME=/root")];
        if entry.command == "quake" {
            environment.extend(graphics_environment(self.b));
        }
        let environment: Vec<&str> = environment.iter().map(String::as_str).collect();
        let process = sys::spawn_linux(image, argv, &environment, Some(boot))?;
        self.running.push(process);
        Ok(())
    }

    /// Lets go of programs that have ended.
    fn reap(&mut self) {
        self.running
            .retain(|process| match sys::process_wait(*process, 0) {
                Ok(_) => {
                    let _ = sys::close(*process);
                    false
                }
                Err(_) => true,
            });
    }

    fn programs(&self) -> Vec<Program> {
        self.available
            .iter()
            .map(|e| Program {
                command: e.command.clone(),
                name: e.name.clone(),
            })
            .collect()
    }

    /// The window, until it's dismissed or something is chosen. A hot key while open closes it.
    fn run_window(&mut self, notify: Handle) -> Result<Option<App>, BackendError> {
        self.refresh();
        let (ours, theirs) = sys::channel_create().map_err(|_| BackendError::Disconnected)?;
        sys::channel_write(self.windowd, LAUNCHER_CONNECT_CENTERED, &[theirs])
            .map_err(|_| BackendError::Disconnected)?;
        let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        let intl = Intl::new(&tags);
        let title = intl.format(&m::title());
        let backend = WindowBackend::open_shared(ours, WIDTH, HEIGHT, &title, notify)
            .map_err(|_| BackendError::Disconnected)?;
        let options = UiOptions {
            width: WIDTH,
            height: HEIGHT,
            scale: 1,
            text: self.text(),
            intl,
        };
        let mut ui = Ui::open(backend, options)?;
        let programs = self.programs();
        let mut launcher = Launcher::build(&mut ui, &programs);
        loop {
            match ui.wait(sys::after_ms(100))? {
                Event::Timeout => {}
                Event::Ready(_) => {}
                event => match launcher.handle(&mut ui, event) {
                    Outcome::Stay => {}
                    Outcome::Dismiss => return Ok(None),
                    Outcome::Launch(index) => return Ok(Some(self.available[index].clone())),
                },
            }
            if self.hot_key_pressed() {
                return Ok(None);
            }
        }
    }

    fn hot_key_pressed(&mut self) -> bool {
        let mut bytes = [0u8; 16];
        let mut pressed = false;
        while let Ok((n, _)) = sys::channel_read(self.windowd, &mut bytes, &mut [], 0) {
            pressed |= &bytes[..n] == LAUNCHER_HOT_KEY;
        }
        pressed
    }
}

/// What a program that draws with Mesa needs, as the session gives its GPU window server.
fn graphics_environment(b: &Bootstrap) -> Vec<String> {
    let mut environment: Vec<String> = ["LD_LIBRARY_PATH", "LD_PRELOAD", "VK_DRIVER_FILES", "GPUD_SOCKET", "EGL_PLATFORM", "LIBGL_ALWAYS_SOFTWARE", "GALLIUM_DRIVER"]
        .iter()
        .filter_map(|key| b.value(key).map(|value| format!("{key}={value}")))
        .collect();
    environment.push(String::from("DROSS_BOOTSTRAP=1"));
    environment
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let windowd = b.handle("windowd").expect("window server channel");
    let notify = sys::notify_create().expect("notification");
    sys::channel_bind(windowd, notify, 1 << WINDOW_SERVER_BIT).expect("bind window server");
    let mut font_bytes = vec![];
    for (name, handle) in &b.handles {
        if name.starts_with("file/") {
            font_bytes.push(map_font(*handle).expect("font"));
        }
    }
    let tags = preferences(&b);
    let grants = b
        .handles
        .iter()
        .filter(|(name, _)| name.starts_with("grant/"))
        .map(|(name, handle)| (name.clone(), *handle))
        .collect();
    let mut desktop = Desktop {
        b: &b,
        grants,
        // SAFETY: the bootstrap's handle, which only this uses.
        services: b.handle("services").map(|h| Client::new(unsafe { OwnedHandle::from_raw(h) })),
        windowd,
        font_bytes,
        tags,
        available: Vec::new(),
        running: Vec::new(),
    };
    desktop.refresh();
    println!("launcher: {} programs", desktop.available.len());
    let first = b
        .value("start")
        .and_then(|c| desktop.available.iter().find(|e| e.command == c))
        .cloned();
    if let Some(entry) = first
        && let Err(error) = desktop.start(&entry)
    {
        println!("launcher: {} didn't start: {error:?}", entry.command);
    }
    loop {
        match sys::notify_wait(notify, sys::after_ms(1000)) {
            Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(_) => return 1,
        }
        desktop.reap();
        if !desktop.hot_key_pressed() {
            continue;
        }
        match desktop.run_window(notify) {
            Ok(Some(entry)) => {
                if let Err(error) = desktop.start(&entry) {
                    println!("launcher: {} didn't start: {error:?}", entry.command);
                }
            }
            Ok(None) => {}
            Err(error) => {
                // The window server has gone: the session is over.
                println!("launcher: {error:?}");
                return 0;
            }
        }
    }
}
