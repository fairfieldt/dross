//! oscar-launcher: the program that holds the desktop's program images. The window server tells it when
//! the hot key is pressed; it opens its window, and starts what's chosen on a new connection it hands the
//! window server. Bootstrap: `windowd`, the private channel; `module/NAME`, images of the programs that
//! can be started; `fonts-pack` or `file/NAME`, the fonts it draws with; values `iwad` for Doom, `server` for the chat,
//! `webb3` for the webb3 client, `start`, a command to start
//! at once, `touch`, 1 where fingers are the only pointer, and `locale`. `graphics-provider` selects the
//! renderer contract for the `gpu` connections and the `vulkan-driver` module. Native entries request
//! a renderer with `gpu` reach. Each renderer gets a connection of its own.
//! The window server hears the list of programs as `APPS`, for the touch shell's Home, and says `OPEN` with a command tapped there.
//! Optional `control`: `stop` terminates/waits the owned programs, replies i64 zero only after verified reap, then exits.
//! Run as an init `service` (with `%shipped`), a stop on `service/stop` does the same, and the shipped build starts in its
//! place on the same windowd channel; a later run skips `%start`.
//! `services`, a view of the service broker: every start of a
//! program connects it afresh to the services its entry names, so any number can run. Its `programs` service holds the
//! list of programs as `apps.conf`, read at each opening, and their images as `bin/VERSION/NAME` for this window protocol,
//! read at each start. They take the place of what's built in. An optional `apps` memory object is a complete image's list
//! (desktop/oscar/catalog.toml), used where nothing was shipped. Of either list, only the programs that are here to start
//! are offered: an image that came with the boot, or one shipped to `bin/VERSION`.
//! `disk-programs`, the image's id for the programs it keeps on the disk rather than in its bundle (i586/build-graph.py):
//! `images/ID/programs` lists them as `NAME SHA256`, each in `store/SHA256`, put there with the image (`cargo xtask
//! install`), so each image starts its own and one rolled back to starts its own again. A program shipped to
//! `bin/VERSION` since the image was built comes first, as it does before a module.
//! See `tools/ship.py`.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../../../native/src/session_spawn_native.rs"]
mod spawn;
use alloc::{format, string::String, vec::Vec};
use dross_abi::rights;
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    shell_grant,
    protocol::filesystem::{Directory, FileError, open_flags},
    protocol::{
        directory::{self, Client, ENDPOINT_RIGHTS},
        gpu,
        schema::{PROTOCOL_BLUETOOTH_CONTROL, PROTOCOL_CAMERA, PROTOCOL_FILES, PROTOCOL_LOCATION_CONTROL, PROTOCOL_NETWORK},
    },
    sys,
};
use oscar_desktop::protocol::VERSION;
use oscar_desktop_native::windowd::{
    LAUNCHER_ACTIVATE, LAUNCHER_APPS, LAUNCHER_CLOSE_APP, LAUNCHER_CLOSE_APPS, LAUNCHER_OPEN, LAUNCHER_CONNECT_APP, LAUNCHER_CONNECT_CENTERED, LAUNCHER_HOT_KEY,
    LAUNCHER_ADJUSTS, LAUNCHER_CONNECT_SYSTEM, LAUNCHER_POINTER, LAUNCHER_POWER_KEY, LAUNCHER_SURFACES,
};
use oscar_desktop_native::windowd::LAUNCHER_SYNC_CAP;
use oscar_intl::Intl;
use oscar_launcher::{Decision, HEIGHT, Launcher, MenuAction, Outcome, PERMISSION_HEIGHT, PERMISSION_WIDTH, POWER_HEIGHT, POWER_TOUCH_HEIGHT, POWER_WIDTH, Permission, PowerDialog, Program, Reach, WIDTH, app_line, handshake, m, menu_actions};
use oscar_launcher::routing::{CheckedExits, Connections, Driver, Graphics, Provider, reap_children};
use oscar_text::TextSystem;
use oscar_text_native::{map_font, packed_fonts};
use oscar_ui::{BackendError, Event, Scale, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

// Builder holds borrowed numeric slots. Keep each new capability owned until
// the bootstrap send MOVEs it; the native spawn adapter then commits owners.
fn retained_handle(boot: Builder, owners: &mut Vec<OwnedHandle>, name: &str, handle: OwnedHandle) -> Builder {
    let raw = handle.as_handle().as_raw();
    owners.push(handle);
    boot.handle(name, raw)
}

/// How often the list of programs is read again while nothing asks for it.
const LOOK_MS: u64 = 3000;
const WINDOW_SERVER_BIT: u64 = 40;
const CONTROL_BIT: u64 = 41;
/// Every app's `picker` channel and the chooser's answer.
const PICKER_BIT: u64 = 42;
/// powerd's `power-menu`: the power button's `pwrb` (powerd::platform::Prompt).
const POWER_BIT: u64 = 43;
const SHELL_BIT: u64 = 44;
/// What powerd sends when the power button asks for the dialog, and what it hears back when the dialog is up
/// (powerd::platform::ASK and SHOWN).
const POWER_ASK: &[u8] = b"pwrb";
const POWER_SHOWN: &[u8] = b"show";
/// The file chooser's window, where the app's own doesn't bound it.
const CHOOSER_SIZE: (u32, u32) = (560, 380);

/// The broker service behind a reach: bootstrap name, service, protocol. One table for an application's
/// catalog line and for a program started from a shell that asks for a reach.
fn reach_service(reach: &Reach) -> Option<(&'static str, &'static str, u32)> {
    match reach {
        Reach::Files => Some(FILES),
        Reach::Source => Some(SOURCE),
        Reach::Network => Some(NETWORK),
        Reach::Camera => Some(CAMERA),
        Reach::Microphone => Some(MICROPHONE),
        Reach::Location => Some(LOCATION),
        Reach::Bluetooth => Some(BLUETOOTH),
        Reach::Wifi => Some(WIFI),
        Reach::Settings => Some(SETTINGS),
        Reach::Resources => Some(RESOURCES),
        Reach::Telemetry => Some(TELEMETRY),
        Reach::Linux | Reach::Gpu | Reach::Audio | Reach::Picker | Reach::Test => None,
    }
}
/// What a program started from a shell may ask the user for.
const SHELL_REACHES: &[Reach] = &[Reach::Microphone, Reach::Bluetooth, Reach::Settings, Reach::Wifi];

/// What it takes to start one program.
struct Entry {
    command: &'static str,
    module: &'static str,
    name: fn() -> oscar_intl::Msg,
    size: (u32, u32),
    environment: Environment,
    gpu: bool,
    /// What it reaches through the broker: bootstrap name, service, protocol.
    services: &'static [(&'static str, &'static str, u32)],
    /// The Linux helper it starts programs through, by the module it's in.
    helper: Option<&'static str>,
    /// It gets a view of the playback service (`audio-view`), when the launcher's view has the service.
    audio: bool,
    /// Its folder at the root of the user's files, passed alone as `files` (`folder:NAME` in apps.conf).
    folder: Option<&'static str>,
}
const NETWORK: (&str, &str, u32) = ("network", "net/connect", PROTOCOL_NETWORK);
/// Name lookup, which network reach brings with it (netd's `net/resolve`).
const RESOLVE: (&str, &str, u32) = ("resolver", "net/resolve", dross_rt::protocol::schema::PROTOCOL_RESOLVER);
const LOCATION: (&str, &str, u32) = ("location", "location/control", PROTOCOL_LOCATION_CONTROL);
const BLUETOOTH: (&str, &str, u32) = ("bluetooth", "bluetooth/control", PROTOCOL_BLUETOOTH_CONTROL);
const WIFI: (&str, &str, u32) = ("wifi", "wifi/control", dross_rt::protocol::schema::PROTOCOL_WIFI_CONTROL);
const SETTINGS: (&str, &str, u32) = ("settings", "desktop/settings", dross_rt::protocol::schema::PROTOCOL_SETTINGS);
/// The playback service (audiod::factory), as a view: `audio-view`.
const AUDIO: (&str, &str, u32) = ("audio-view", "audio", dross_rt::protocol::schema::PROTOCOL_AUDIO);
/// The shared read-only files: fonts, CA roots, word lists (oscar-resourced).
const RESOURCES: (&str, &str, u32) = (oscar_resources::client::BOOTSTRAP, oscar_resources::SERVICE, dross_rt::protocol::schema::PROTOCOL_RESOURCES);
const TELEMETRY: (&str, &str, u32) = (dross_abi::telemetry::BOOTSTRAP, dross_abi::telemetry::SERVICE, dross_rt::protocol::schema::PROTOCOL_TELEMETRY);
const FILES: (&str, &str, u32) = ("files", "files", PROTOCOL_FILES);
const SOURCE: (&str, &str, u32) = ("files", "source", PROTOCOL_FILES);
const MICROPHONE: (&str, &str, u32) = ("microphone", "microphone", dross_rt::protocol::schema::PROTOCOL_MICROPHONE);
/// Only a program whose entry names this can turn the camera on.
const CAMERA: (&str, &str, u32) = ("camera", "camera", PROTOCOL_CAMERA);
/// The largest program it reads from the disk.
const MAX_PROGRAM: usize = 256 << 20;
/// The layout of the programs one run hands the next (`Desktop::hand_over`), so a run never reads another build's.
const LAUNCHER_HANDOFF: u64 = 1;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Environment {
    Linux,
    Native,
}
const ENTRIES: &[Entry] = &[
    Entry {
        command: "browser", module: "module/oscar-browser-window", name: m::browser,
        size: (800, 600), environment: Environment::Native, gpu: true,
        services: &[], helper: None, audio: false,
        folder: None,
    },
    Entry {
        command: "gps", module: "module/oscar-gps", name: m::gps,
        size: (340, 300), environment: Environment::Native, gpu: false,
        services: &[LOCATION, RESOURCES], helper: None, audio: false,
        folder: None,
    },
    Entry {
        command: "settings", module: "module/oscar-settings", name: m::settings,
        size: (720, 480), environment: Environment::Native, gpu: false,
        services: &[BLUETOOTH, WIFI, SETTINGS, RESOURCES], helper: None, audio: false,
        folder: None,
    },
    Entry {
        command: "terminal",
        module: "module/oscar-term",
        name: m::terminal,
        size: (760, 500),
        environment: Environment::Linux,
        gpu: false,
        services: &[RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "notepad",
        module: "module/oscar-notepad",
        name: m::notepad,
        size: (560, 420),
        environment: Environment::Native,
        gpu: false,
        services: &[FILES, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "recorder",
        module: "module/oscar-recorder",
        name: m::recorder,
        size: (320, 132),
        environment: Environment::Native,
        gpu: false,
        services: &[FILES, MICROPHONE, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "six",
        module: "module/oscar-six",
        name: m::six,
        size: (900, 640),
        environment: Environment::Native,
        gpu: false,
        services: &[SOURCE, RESOURCES],
        helper: Some("six-run"),
        audio: false,
        folder: None,
    },
    Entry {
        command: "scrawl",
        module: "module/oscar-scrawl",
        name: m::scrawl,
        size: (800, 600),
        environment: Environment::Native,
        gpu: false,
        services: &[FILES, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "oscar chat",
        module: "module/oscar-chat-gui",
        name: m::chat,
        size: (520, 400),
        environment: Environment::Native,
        gpu: false,
        services: &[NETWORK, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "doom",
        module: "module/oscar-doom",
        name: m::doom,
        size: (640, 400),
        environment: Environment::Linux,
        gpu: false,
        services: &[],
        helper: None,
        audio: false,
        folder: None,
    },
    // vkQuake, native, on the Vulkan driver module the platform grants, with the player's data, saves and settings in
    // the folder Quake of their files: desktop/quake/README.md.
    Entry {
        command: "quake",
        module: "module/oscar-quake",
        name: m::quake,
        size: (960, 600),
        environment: Environment::Native,
        gpu: true,
        services: &[],
        helper: None,
        audio: true,
        folder: Some("Quake"),
    },
    Entry {
        command: "lichess",
        module: "module/oscar-lichess",
        name: m::lichess,
        size: (720, 800),
        environment: Environment::Native,
        gpu: false,
        services: &[NETWORK, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "webb3",
        module: "module/oscar-webb3",
        name: m::webb3,
        size: (800, 640),
        environment: Environment::Native,
        gpu: false,
        services: &[FILES, NETWORK, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    // Rag, the reader for the qoi Reddit service: `rag` names the server.
    Entry {
        command: "rag",
        module: "module/oscar-rag",
        name: m::rag,
        size: (960, 680),
        environment: Environment::Native,
        gpu: false,
        services: &[FILES, NETWORK, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "python",
        module: "module/oscar-python",
        name: m::python,
        size: (640, 400),
        environment: Environment::Native,
        gpu: false,
        services: &[FILES, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "controls",
        module: "module/oscar-controls",
        name: m::controls,
        size: (640, 520),
        environment: Environment::Native,
        gpu: false,
        services: &[RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
    Entry {
        command: "camera",
        module: "module/oscar-camera-view",
        name: m::camera,
        size: (640, 400),
        environment: Environment::Native,
        gpu: false,
        services: &[CAMERA, RESOURCES],
        helper: None,
        audio: false,
        folder: None,
    },
];
/// The status a supervised app's supervisor ends with when the app lost its GPU or died of a fault
/// (oscar_native_supervisor::START_AGAIN): the launcher starts the app again, and it opens what it kept.
const START_AGAIN: i64 = 75;

/// A program that can be started, from either list.
#[derive(Clone)]
struct App {
    command: String,
    program: String,
    name: String,
    size: (u32, u32),
    environment: Environment,
    gpu: bool,
    services: Vec<(&'static str, &'static str, u32)>,
    helper: Option<&'static str>,
    audio: bool,
    folder: Option<String>,
    /// It may ask for a file through the system picker (oscar_file_chooser).
    picker: bool,
    /// A test program: started by `open`, not in the list shown (it comes after every shown one).
    test: bool,
}
impl App {
    fn from_entry(entry: &Entry, intl: &Intl) -> Self {
        Self {
            command: String::from(entry.command),
            program: String::from(entry.module.trim_start_matches("module/")),
            name: intl.format(&(entry.name)()),
            size: entry.size,
            environment: entry.environment,
            gpu: entry.gpu,
            services: entry.services.to_vec(),
            helper: entry.helper,
            audio: entry.audio,
            folder: entry.folder.map(String::from),
            picker: false,
            test: false,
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
            environment: if line.native {
                Environment::Native
            } else {
                Environment::Linux
            },
            gpu: line.reach.contains(&Reach::Gpu),
            services: line
                .reach
                .iter()
                .filter_map(reach_service)
                .collect(),
            helper,
            audio: line.reach.contains(&Reach::Audio),
            folder: line.folder,
            picker: line.reach.contains(&Reach::Picker),
            test: line.reach.contains(&Reach::Test),
        }
    }
}
/// Python has no window of its own: it's the console of a terminal started with it.
const TERMINAL: &str = "module/oscar-terminal";

/// Where a queued start reports its result.
enum StartReply {
    /// `launcher: COMMAND didn't start: ERROR` on failure; silence on success (`%start`, a menu
    /// choice, a Home tap, a shell `open` before this mirror).
    Log,
    /// The browser's automatic restart, which has its own failure line.
    BrowserRestart,
    /// A shell's `open NAME`: reply on this channel with the status.
    Shell { channel: Handle, id: u64 },
}

/// A start waiting for, or holding, the one ACTIVATE request in flight.
struct PendingStart {
    entry: App,
    argument: Option<String>,
    replies: Vec<StartReply>,
}

struct Desktop<'a> {
    pending_hot_key: bool,
    /// The power button (powerd's `pwrb`) or the power key (the window server's LAUNCHER_POWER_KEY) asked for the power
    /// dialog.
    pending_power: bool,
    /// Commands tapped on Home, not yet started.
    pending_open: Vec<String>,
    /// The list Home was last told, so that it hears only of a change.
    published: Vec<u8>,
    /// How many surfaces the window server gives a shared window, as it said (LAUNCHER_SURFACES); programs get it as
    /// `window-surfaces`. None from a server that doesn't say.
    window_surfaces: Option<u32>,
    /// The window server sent the explicit `SYNC` capability marker (`LAUNCHER_SYNC_CAP`).
    sync_capable: bool,
    /// The window server tells a client that asks what it adjusted (LAUNCHER_ADJUSTS); programs get `window-adjusted`.
    window_adjusts: bool,
    /// The window server can hide the pointer and says when the mouse's other button is let go (LAUNCHER_POINTER);
    /// programs get `window-pointer`.
    window_pointer: bool,
    stopping: bool,
    /// Init asked this run to stop with a next run to follow (a restart, a shipped build): the programs go on, handed
    /// to that run (`hand_over`), rather than being ended.
    restarting: bool,
    b: &'a Bootstrap,
    /// `grant/PROGRAM/NAME` handles, which reach only that program, as NAME. Memory, such as a key, goes to every start.
    /// A channel serves one client, so it goes to the first; `services` is what gives every start its own.
    grants: Vec<(String, Handle)>,
    services: Option<Client>,
    /// The resource service, for the browser's assets: made from a view of it the first time they're needed.
    resources: Option<oscar_resources::client::Resources>,
    windowd: Handle,
    font_bytes: Vec<&'static [u8]>,
    tags: Vec<String>,
    available: Vec<App>,
    running: Vec<Handle>,
    /// Which program each running process is (a duplicate of its handle), for a shell's `close NAME`.
    named: Vec<(Handle, String)>,
    /// Each started process's job: the account it is charged to, which everything it starts is charged below
    /// (sys::process_account). Ending the job ends the app with all it started, so nothing is left running untracked.
    jobs: Vec<Job>,
    /// What the shell's `open NAME ARGUMENT` gives the app it starts: the browser's start page.
    /// Held only while one queued start's post-reply work runs.
    open_argument: Option<String>,
    /// One ACTIVATE in flight at most, gated by the startup fence; queued starts wait here.
    activations: handshake::Activations<PendingStart>,
    /// The last reply to a shell close request, while `close_from_shell` waits for it.
    close_reply: Option<bool>,
    /// When (sys::clock) the browser was last started again after it lost its GPU, if it was.
    browser_gpu_restart: Option<u64>,
    /// The image's programs, as one pack: each copied into a memory of its own when it starts.
    pack: ProgramPack,
    managed: Vec<(Handle, Handle)>,
    graphics_owned: Vec<Handle>,
    checked_exits: CheckedExits,
    /// The commands last logged as listed, so a change in the list shows in the log once.
    listed: String,
    /// What the list has that this machine can't run, by command.
    /// This run, when init runs the launcher as a service a shipped build replaces.
    service: dross_rt::service::Service,
    /// Shipped files retired because this image is newer than what they were built from, logged once each.
    retired: Vec<String>,
    /// What the last shipped program read from disk was: its record and size, for the `started` line.
    shipped_source: Option<String>,
    /// The image's disk programs (`disk-programs`): (NAME, SHA256) from `images/ID/programs`, once it was read, and
    /// when it was last looked for while it wasn't there.
    image_programs: Option<Vec<(String, String)>>,
    image_programs_looked: Option<u64>,
    notify: Handle,
    /// Each running app with `picker` reach: its channel, closed when its job ends.
    pickers: Vec<PickerClient>,
    /// The `picker` channel of the app being started, kept with its process once it runs.
    new_picker: Option<Handle>,
    /// The one request the chooser is showing.
    picking: Option<Picking>,
    /// The image's shared toolkit (`toolkit`), lent to every native program it starts (`toolkit_for`).
    toolkit: Option<Handle>,
    /// The toolkits read so far, by identity: the image's, and any shipped for a program built against another.
    toolkits: Vec<(dross_rt::toolkit::Identity, Handle)>,
}
impl Desktop<'_> {
    fn stop_requested(&mut self) -> bool {
        // Init's `service` line: a shipped launcher is replacing this one (dross_rt::service), or, with HALT, the
        // session is ending.
        match self.service.stop_kind() {
            Some(dross_rt::service::Stop::Next) => (self.stopping, self.restarting) = (true, true),
            Some(dross_rt::service::Stop::Halt) => (self.stopping, self.restarting) = (true, false),
            None => {}
        }
        if let Some(control) = self.b.handle("control") {
            let mut bytes = [0; 16];
            match sys::channel_read(control, &mut bytes, &mut [], 0) {
                Ok((4, 0)) if &bytes[..4] == b"stop" => (self.stopping, self.restarting) = (true, false),
                Err(Error::PeerClosed) => (self.stopping, self.restarting) = (true, false),
                _ => {}
            }
        }
        self.stopping
    }

    /// For a restart: every running program, with what this run knows of it, goes to the next run, which ends them at
    /// the session's end; none is stopped. Their windows are windowd's, their services their own connections and
    /// views, so they go on as they were. False if init refused the handoff (the caller then ends them).
    fn hand_over(&mut self) -> bool {
        let mut w = dross_rt::service::Writer::default();
        w.u64(LAUNCHER_HANDOFF).u64(self.running.len() as u64);
        let pid = |process: Handle| sys::process_info(process).map(|info| info.pid).ok();
        for &process in &self.running {
            let control = self.managed.iter().find(|(p, _)| *p == process).map(|(_, control)| *control);
            let name = self.named.iter().find(|(copy, _)| pid(*copy) == pid(process)).map_or("", |(_, name)| name.as_str());
            w.handle(process).u64(self.graphics_owned.contains(&process) as u64).u64(control.is_some() as u64);
            if let Some(control) = control {
                w.handle(control);
            }
            w.bytes(name.as_bytes());
        }
        if let Err(error) = self.service.stopped(&w.bytes, &w.handles) {
            println!("launcher: the programs could not be handed to the next run ({error:?}); ending them");
            return false;
        }
        // The handles went with the handoff; what this run kept besides (names, jobs) is its own to close.
        println!("launcher: {} programs handed to the next run", self.running.len());
        self.running.clear();
        self.managed.clear();
        self.graphics_owned.clear();
        for (copy, _) in core::mem::take(&mut self.named) {
            let _ = sys::close(copy);
        }
        for job in core::mem::take(&mut self.jobs) {
            let _ = sys::close(job.leader);
            let _ = sys::close(job.account);
        }
        true
    }

    /// The programs the last run handed over (`hand_over`), taken on as if this run had started them.
    fn take_over(&mut self) {
        let Some(handoff) = self.service.handoff() else { return };
        let mut r = dross_rt::service::Reader::new(&handoff);
        if r.u64() != Some(LAUNCHER_HANDOFF) {
            println!("launcher: the last run's handoff is not one this build reads; its programs go on untracked");
            return;
        }
        let count = r.u64().unwrap_or(0);
        let mut taken = 0;
        for _ in 0..count {
            let (Some(process), Some(graphics), Some(managed)) = (r.handle(), r.u64(), r.u64()) else { break };
            let control = if managed != 0 { r.handle() } else { None };
            let name = r.bytes().and_then(|b| core::str::from_utf8(b).ok()).map(String::from).unwrap_or_default();
            self.running.push(process);
            if graphics != 0 {
                self.graphics_owned.push(process);
            }
            if let Some(control) = control {
                self.managed.push((process, control));
            }
            if let Ok(copy) = sys::dup(process, rights::ALL) {
                self.named.push((copy, name.clone()));
            }
            if let (Ok(leader), Ok(account)) = (sys::dup(process, rights::ALL), sys::process_account(process)) {
                self.jobs.push(Job { leader, account, program: name });
            }
            taken += 1;
        }
        println!("launcher: run {} took over {taken} programs from the last run", self.service.start());
    }

    /// These are owned process capabilities, including Python's interpreter
    /// and console. Terminate concurrently, then wait against one deadline.
    fn stop_children(&mut self) -> bool {
        // A graphics owner needs its ordinary close event while windowd can
        // still acknowledge its last frame. A process wait proves it finished.
        let _ = sys::channel_write(self.windowd, LAUNCHER_CLOSE_APPS, &[]);
        if let Some(picking) = self.picking.take() {
            self.end_chooser(picking, false);
        }
        // A supervised app (the browser) owns processes of its own. Ask its
        // supervisor to close/reap them; never kill that ownership boundary.
        let managed_until = sys::after_ms(20_000);
        for (_, control) in &self.managed {
            let _ = sys::channel_write(*control, b"stop", &[]);
        }
        let until = sys::after_ms(5_000);
        // Whether every program has stopped is checked against the jobs, after the waits below: what an app that
        // ended with a failure earlier left running was ended with it then (end_jobs).
        let mut clean = true;
        for process in &self.running {
            println!(
                "launcher: stop owned child {:?}",
                sys::process_info(*process)
            );
            if self.managed.iter().any(|(p, _)| p == process) {
                continue;
            }
            if self.graphics_owned.contains(process) {
                continue;
            }
            if sys::process_wait(*process, 0).is_err()
                && sys::process_terminate(*process, 0).is_err()
            {
                clean = false;
            }
        }
        let mut retained = Vec::new();
        for process in core::mem::take(&mut self.running) {
            let info = sys::process_info(process);
            let managed = self.managed.iter().position(|(p, _)| *p == process);
            let exit = sys::process_wait(
                process,
                if managed.is_some() {
                    managed_until
                } else {
                    until
                },
            );
            if (managed.is_some() || self.graphics_owned.contains(&process)) && exit != Ok(0) {
                clean = false;
            }
            if let Ok(status) = exit {
                self.checked_exits.record(managed.is_some() || self.graphics_owned.contains(&process), status);
            }
            println!("launcher: owned child {info:?} reaped {exit:?}");
            if exit.is_ok() {
                self.graphics_owned.retain(|child| *child != process);
                if let Some(i) = managed {
                    let (_, ch) = self.managed.remove(i);
                    let _ = sys::close(ch);
                }
                let _ = sys::close(process);
            } else {
                clean = false;
                retained.push(process);
            }
        }
        self.running = retained;
        // Nothing any app started may outlive the session's programs.
        if !self.end_jobs(true) {
            clean = false;
        }
        clean
    }
    /// Initial content bounds supplied by the shell on a small display, in compositor coordinates.
    fn fit(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let limit = |name: &str, requested: u32, minimum: u32| {
            self.b
                .value_u64(name)
                .and_then(|n| u32::try_from(n).ok())
                .map_or(requested, |n| requested.min(n.max(minimum)))
        };
        (
            limit("max-width", width, 120),
            limit("max-height", height, 80),
        )
    }

    fn text(&self) -> TextSystem {
        let mut system = TextSystem::new(1 << 20);
        for font in &self.font_bytes {
            system.register(font);
        }
        system
    }

    /// A new connection for this start of the program, for each service its entry names.
    fn connect(&mut self, entry: &App, mut boot: Builder, owners: &mut Vec<OwnedHandle>) -> Result<Builder, Error> {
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
            if entry.program == "oscar-ladybird" && *service == NETWORK.1 {
                // The browser delegates a fresh connection to each independently
                // restartable RequestServer. Its view cannot reach other services.
                let allowed = [("net/connect", PROTOCOL_NETWORK), ("net/datagram", PROTOCOL_NETWORK),
                    ("net/resolve", dross_rt::protocol::schema::PROTOCOL_RESOLVER)];
                let rules: Vec<_> = broker.list(until).map_err(|_| Error::NoResources)?.into_iter()
                    .filter(|rule| allowed.iter().any(|(path, protocol)| rule.name == *path && rule.protocol == *protocol))
                    .collect();
                if !rules.is_empty() {
                    let view = broker.delegate(&rules, until).map_err(|_| Error::NoResources)?
                        .into_endpoint().ok_or(Error::NoResources)?;
                    boot = retained_handle(boot, owners, "services", view);
                }
                // Original RequestControlClient resolves names in the browser,
                // while the network workers own their separate connections.
                if !self.b.handles.iter().any(|(n, _)| n == &format!("grant/{}/resolver", entry.program)) {
                    match broker.connect(RESOLVE.1, RESOLVE.2, ENDPOINT_RIGHTS, until) {
                        Ok(resolver) => boot = retained_handle(boot, owners, RESOLVE.0, resolver.endpoint),
                        Err(error) => println!("launcher: {}: {error:?}", RESOLVE.1),
                    }
                }
                continue;
            }
            // Settings can keep a view of the Bluetooth service alone: after its owner restarts it
            // needs a fresh connection, not a repeat of a command from the old run.
            if *service == BLUETOOTH.1 && entry.program == "oscar-settings"
                && let Some(bt_view) = view(broker, service, *protocol, until)
            {
                boot = retained_handle(boot, owners, "bluetooth-view", bt_view);
            }
            // These services restart under the programs that use them: those get a view of the one service
            // alone, through which they connect again, as the tray does through its own.
            if [SETTINGS.1, RESOURCES.1, TELEMETRY.1].contains(service) {
                match view(broker, service, *protocol, until) {
                    Some(view) => boot = retained_handle(boot, owners, name, view),
                    None => println!("launcher: no view of {service}"),
                }
                continue;
            }
            // The service the connection is to, for its view.
            let mut reached = *service;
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
                Err(_) if *service == SOURCE.1 => {
                    reached = FILES.1;
                    broker.connect(FILES.1, *protocol, ENDPOINT_RIGHTS, until)
                }
                Err(error) => Err(error),
            };
            let connection = match connection {
                Ok(connection) => connection,
                // No disk here yet: these programs run without files, and can't save. A machine with no network or
                // no receiver is the same: the program starts, finds its service missing and says so itself.
                Err(error)
                    if *protocol == PROTOCOL_FILES
                        || *service == NETWORK.1
                        || *service == LOCATION.1
                        || *service == BLUETOOTH.1
                        || *service == WIFI.1
                        || *service == SETTINGS.1 =>
                {
                    println!("launcher: {service}: {error:?}");
                    continue;
                }
                // Missing capture devices leave the app without capture authority.
                Err(error) if matches!(*protocol, PROTOCOL_CAMERA | dross_rt::protocol::schema::PROTOCOL_MICROPHONE) => {
                    println!("launcher: {service}: {error:?}");
                    continue;
                }
                Err(error) => {
                    println!("launcher: {service}: {error:?}");
                    return Err(Error::NoResources);
                }
            };
            boot = retained_handle(boot, owners, name, connection.endpoint);
            // A view of its own for each files reach, through which the app's Directory connects again when fsd
            // restarts (filesystem::Directory::from_bootstrap; DRIVER-RESTART.md, "Clients reconnect").
            if *protocol == PROTOCOL_FILES {
                let rule = directory::Rule { name: String::from(reached), protocol: *protocol, rights: ENDPOINT_RIGHTS };
                match broker.delegate(&[rule], until).ok().and_then(Client::into_endpoint) {
                    Some(view) => {
                        boot = retained_handle(boot, owners, &format!("{name}-view"), view);
                        if reached != *name {
                            boot = boot.value(&format!("{name}-service"), reached);
                        }
                    }
                    None => println!("launcher: no view of {reached}"),
                }
            }
            // A view of its own for location, through which the app connects again when the service restarts
            // (DRIVER-RESTART.md, "Clients reconnect"; oscar_location_control::client::Client::reconnecting).
            if *service == LOCATION.1 {
                let until = Deadline::from_now(Duration::from_secs(5));
                let rule = broker.list(until).ok().and_then(|rules| rules.into_iter().find(|r| r.name == LOCATION.1));
                match rule.map(|rule| broker.delegate(&[rule], until)) {
                    Some(Ok(view)) => {
                        if let Some(view) = view.into_endpoint() {
                            boot = retained_handle(boot, owners, "location-view", view);
                        }
                    }
                    Some(Err(error)) => println!("launcher: a view for {service}: {error:?}"),
                    None => println!("launcher: no rule for {service} to give a view of"),
                }
            }
            // Network reach carries name lookup too: a resolver of its own from netd's `net/resolve`, beside
            // `network`, so no app needs its own DNS or proxy settings. A netd without it leaves the app as before.
            if *service == NETWORK.1 && !self.b.handles.iter().any(|(n, _)| n == &format!("grant/{}/resolver", entry.program)) {
                match broker.connect(RESOLVE.1, RESOLVE.2, ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(5))) {
                    Ok(resolver) => boot = retained_handle(boot, owners, RESOLVE.0, resolver.endpoint),
                    Err(error) => println!("launcher: {}: {error:?}", RESOLVE.1),
                }
            }
        }
        Ok(boot)
    }

    /// Starts native program `name` from `image` (spawn::native), lent the toolkit it was linked against.
    fn spawn_native(&mut self, image: Handle, name: &str, boot: Builder, owners: Vec<OwnedHandle>) -> Result<Handle, Error> {
        let toolkit = self.toolkit_for(image);
        spawn::native(image, name, toolkit, boot, owners)
    }

    /// The shared toolkit to lend a native program started from `image` (dross_rt::toolkit): the image's own, granted
    /// as `toolkit`, or, for a program linked against another (shipped from another build), that toolkit as kept
    /// beside it: in the image's disk programs (`disk-programs`), else shipped to `bin/VERSION/oscar-toolkit.ID`, read
    /// once and kept. A program linked against none is lent the image's, which it ignores.
    fn toolkit_for(&mut self, image: Handle) -> Option<Handle> {
        let Some(needed) = dross_rt::toolkit::needed(image) else { return self.toolkit };
        if let Some((_, toolkit)) = self.toolkits.iter().find(|(identity, _)| *identity == needed) {
            return Some(*toolkit);
        }
        let name = format!("oscar-toolkit.{}", dross_rt::toolkit::hex(&needed));
        let path = self.image_program(&name).unwrap_or_else(|| format!("bin/{VERSION}/{name}"));
        match self.read_shipped_image(&path) {
            Some((memory, _)) if dross_rt::toolkit::identity(memory) == Some(needed) => {
                println!("launcher: the shipped {path}");
                self.toolkits.push((needed, memory));
                Some(memory)
            }
            other => {
                if let Some((memory, _)) = other {
                    let _ = sys::close(memory);
                }
                println!("launcher: no toolkit {} here for the program to start", dross_rt::toolkit::hex(&needed));
                self.toolkit
            }
        }
    }

    /// The shipped version of a program, as memory, if there is one: one shipped to `bin/VERSION` (unless it is older
    /// than this image's own), else the image's own on the disk (`disk-programs`). Anything wrong with it leaves the
    /// built-in one.
    fn shipped(&mut self, program: &str) -> Option<Handle> {
        let store = self.image_program(program);
        let own = self.has_module(program) || store.is_some();
        self.shipped_source = None;
        let path = format!("bin/{VERSION}/{program}");
        if let Some((memory, length)) = self.read_shipped_image(&path) {
            if self.is_current(&path, own, length) {
                return Some(memory);
            }
            let _ = sys::close(memory);
        }
        let store = store?;
        let (memory, length) = self.read_shipped_image(&store)?;
        self.shipped_source = Some(format!("the image's own, {store}, {length} bytes"));
        Some(memory)
    }

    /// Where this image keeps `program` on the disk (`store/SHA256`), if its list (`images/ID/programs`) names it.
    /// The list is read once it's there, and looked for at most every 30 s until then; an image with no
    /// `disk-programs`, or whose list isn't on this disk, has none.
    fn image_program(&mut self, program: &str) -> Option<String> {
        if self.image_programs.is_none() {
            let id = String::from(self.b.value("disk-programs")?);
            let now = sys::clock();
            if self.image_programs_looked.is_some_and(|then| now.saturating_sub(then) < 30_000_000_000) {
                return None;
            }
            self.image_programs_looked = Some(now);
            let text = String::from_utf8(self.read_shipped(&format!("images/{id}/programs"))?).ok()?;
            let list: Vec<(String, String)> = text
                .lines()
                .filter_map(|line| {
                    let (name, sha) = line.split_once(' ')?;
                    (sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
                        .then(|| (String::from(name), String::from(sha)))
                })
                .collect();
            println!("launcher: the image's disk programs: images/{id}/programs, {} programs", list.len());
            self.image_programs = Some(list);
        }
        let list = self.image_programs.as_ref()?;
        list.iter().find(|(name, _)| name == program).map(|(_, sha)| format!("store/{sha}"))
    }

    /// A shipped program, read straight into memory of its own size. Read into a growing buffer first and then copied,
    /// a program of 9 MB peaked at 25 MiB in the launcher (16 MiB of buffer beside the copy), more than the VAIO's
    /// 112 MB leave for apps (desktop/oscar/platforms/vaio.toml); this way it is its own size until the process is made.
    fn read_shipped_image(&mut self, path: &str) -> Option<(Handle, usize)> {
        let until = || Deadline::from_now(Duration::from_secs(35));
        let connection = self
            .services
            .as_mut()?
            .connect("programs", PROTOCOL_FILES, ENDPOINT_RIGHTS, until())
            .ok()?;
        let mut programs = Directory::new(connection.endpoint).ok()?;
        programs
            .open(path, open_flags::READ, until())
            .and_then(|mut file| {
                let deadline = until();
                let length = usize::try_from(file.info(deadline)?.size).map_err(|_| FileError::TooLarge)?;
                if length == 0 {
                    return Err(FileError::Invalid);
                }
                if length > MAX_PROGRAM {
                    return Err(FileError::TooLarge);
                }
                let size = (length as u64).next_multiple_of(4096);
                let memory = sys::mem_create(size, 0).map_err(|_| FileError::TooLarge)?;
                let Ok(at) = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE) else {
                    let _ = sys::close(memory);
                    return Err(FileError::TooLarge);
                };
                // SAFETY: the mapping just made holds `size` >= `length` bytes, and nothing else has it yet; the slice
                // is gone before the unmap.
                let read = file.read_exact_at(0, unsafe { core::slice::from_raw_parts_mut(at as *mut u8, length) }, deadline);
                let _ = sys::vm_unmap(at, size);
                // The whole file: nothing after the length it gave.
                let read = read.and_then(|()| match file.read(length as u64, 1, deadline)?.is_empty() {
                    true => Ok(()),
                    false => Err(FileError::Failed),
                });
                match read {
                    Ok(()) => Ok((memory, length)),
                    Err(error) => {
                        let _ = sys::close(memory);
                        Err(error)
                    }
                }
            })
            .inspect_err(|error| {
                if !matches!(error, FileError::NotFound) {
                    println!("launcher: {path}: {error:?}");
                }
            })
            .ok()
    }

    /// The Vulkan driver module for a GPU program it starts, without write access: one shipped as
    /// `bin/VERSION/NAME`, where `vulkan-driver` names it (`vulkan-honeykrisp`), so a new driver applies to the
    /// next program started, otherwise its own granted one. None if it has neither.
    fn vulkan_driver(&mut self) -> Result<Option<OwnedHandle>, Error> {
        let b = self.b;
        if let Some(name) = b.value(gpu::VULKAN_DRIVER)
            .filter(|n| n.starts_with("vulkan-") && !n.contains('/'))
            && let Some(memory) = self.shipped(name)
        {
            let driver = sys::dup(memory, gpu::DRIVER_RIGHTS);
            let _ = sys::close(memory);
            println!("launcher: the shipped {name}");
            return Ok(Some(unsafe { OwnedHandle::from_raw(driver?) }));
        }
        Ok(gpu::driver(b)?.map(|h| unsafe { OwnedHandle::from_raw(h) }))
    }

    fn graphics_provider(&self, program: &str) -> Result<Provider, Error> {
        let profile = self.b.value("graphics-provider");
        Provider::select(profile, self.b.value(gpu::VULKAN_DRIVER)).ok_or_else(|| {
            println!("launcher: {program}: unknown graphics provider {profile:?}");
            Error::InvalidArgs
        })
    }

    fn graphics_driver(&mut self, program: &str, graphics: Graphics) -> Result<Option<OwnedHandle>, Error> {
        let count = |grant: &str| self.b.handles.iter().filter(|(name, _)| name == grant).count();
        if let Err(issue) = graphics.validate(count("gpu"), count(gpu::VULKAN_DRIVER)) {
            println!("launcher: {program}: graphics requires {} {} grant(s), found {}",
                issue.expected, issue.name, issue.found);
            return Err(if issue.found == 0 { Error::NoResources } else { Error::InvalidArgs });
        }
        if graphics.driver == Driver::None {
            return Ok(None);
        }
        self.vulkan_driver().map_err(|error| {
            println!("launcher: {program}: could not delegate {}: {error:?}", gpu::VULKAN_DRIVER);
            error
        })
    }

    /// Keep each fresh renderer and delegated factory owned until bootstrap MOVE.
    fn renderers(&self, program: &str, graphics: Graphics, mut boot: Builder, owners: &mut Vec<OwnedHandle>) -> Result<Builder, Error> {
        if graphics.connections == Connections::None {
            return Ok(boot);
        }
        let mut factories = self.b.handles.iter().filter(|(name, _)| name == "gpu").map(|(_, h)| *h);
        let count = factories.clone().count();
        owners.try_reserve(count + 1).map_err(|_| Error::NoMemory)?;
        if count == 1 {
            // The module uses the single factory to reconnect after service restart. The
            // multi-GPU bootstrap has always carried renderers in grant order.
            let factory = factories.clone().next().unwrap();
            match sys::dup(factory, rights::ALL) {
                Ok(copy) => {
                    // SAFETY: dup returned a new slot owned by this launcher.
                    owners.push(unsafe { OwnedHandle::from_raw(copy) });
                    boot = boot.handle(gpu::FACTORY, copy);
                }
                Err(_) if graphics.connections == Connections::Legacy => {}
                Err(error) => {
                    println!("launcher: {program}: could not delegate the gpu factory: {error:?}");
                    return Err(error);
                }
            }
        }
        for (index, factory) in factories.by_ref().enumerate() {
            let raw = gpu::connect(factory).map_err(|error| {
                println!("launcher: {program}: gpu grant {} could not open a renderer: {error:?}", index + 1);
                error
            })?;
            // SAFETY: CONNECT returned one new owned slot. Keep its kernel type unchecked here.
            owners.push(unsafe { OwnedHandle::from_raw(raw) });
            boot = boot.handle("gpu", raw);
        }
        Ok(boot)
    }

    /// Whether the image has program `name`, given alone or in its pack.
    fn has_module(&self, name: &str) -> bool {
        self.b.handle(&format!("module/{name}")).is_some() || self.pack.has(name)
    }
    /// The image's own program `name`: given alone, or copied out of its pack the first time it starts.
    fn module(&mut self, name: &str) -> Option<Handle> {
        self.b.handle(&format!("module/{name}")).or_else(|| self.pack.module(name))
    }

    /// A shipped file, unless this image has its own copy (`own`) and is newer than what the file was built from: the
    /// image's `%image-time` (when it was built) against when the file was shipped, in its `NAME.source` (tools/ship.py). A file with no
    /// record, or an older one, is retired, and the log says so once.
    fn current_shipped(&mut self, path: &str, own: bool) -> Option<Vec<u8>> {
        let bytes = self.read_shipped(path)?;
        self.is_current(path, own, bytes.len()).then_some(bytes)
    }

    /// Whether the shipped file at `path`, of `length` bytes, is the one to use (`current_shipped`).
    fn is_current(&mut self, path: &str, own: bool, length: usize) -> bool {
        let record = self.read_shipped(&format!("{path}.source")).and_then(|bytes| String::from_utf8(bytes).ok()).and_then(|text| {
            let (sha, time) = text.trim().split_once(' ')?;
            Some((String::from(sha), time.parse::<u64>().ok()?))
        });
        // What the log says it ran: the record ship.py wrote beside it, and the size of the bytes that ran, as the two
        // could disagree.
        let source = match &record {
            Some((sha, time)) => format!("{sha}, shipped at {time}, {length} bytes"),
            None => format!("no record, {length} bytes"),
        };
        let Some(image) = self.b.value("image-time").and_then(|time| time.parse::<u64>().ok()).filter(|_| own) else {
            self.shipped_source = Some(source);
            return true;
        };
        let why = match record {
            None => String::from("no record of what it was built from"),
            Some((sha, time)) if time < image => format!("from {sha}, shipped before this image was built"),
            Some(_) => {
                self.shipped_source = Some(source);
                return true;
            }
        };
        if !self.retired.iter().any(|retired| retired == path) {
            println!("launcher: the shipped {path} ({why}) is retired; using the image's");
            self.retired.push(String::from(path));
        }
        false
    }

    /// A file from the `programs` service, if it's there.
    fn read_shipped(&mut self, path: &str) -> Option<Vec<u8>> {
        let until = || Deadline::from_now(Duration::from_secs(35));
        let connection = self
            .services
            .as_mut()?
            .connect("programs", PROTOCOL_FILES, ENDPOINT_RIGHTS, until())
            .ok()?;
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

    /// Which of these programs can be started here: its image came with the boot, or is on the disk where
    /// tools/ship.py puts it. One look at the disk for all of them.
    fn present(&mut self, programs: &[String]) -> Vec<bool> {
        let stored: Vec<bool> = programs.iter().map(|program| self.image_program(program).is_some()).collect();
        let until = || Deadline::from_now(Duration::from_secs(35));
        let mut shipped = self
            .services
            .as_mut()
            .and_then(|broker| broker.connect("programs", PROTOCOL_FILES, ENDPOINT_RIGHTS, until()).ok())
            .and_then(|connection| Directory::new(connection.endpoint).ok());
        programs
            .iter()
            .zip(stored)
            .map(|(program, stored)| {
                self.has_module(program)
                    || stored
                    || shipped.as_mut().is_some_and(|directory| {
                        directory.open(&format!("bin/{VERSION}/{program}"), open_flags::READ, until()).is_ok()
                    })
            })
            .collect()
    }

    /// Finds out what can be started: the list on the disk, or else what's built in, and of either only the
    /// programs that are here to start.
    fn refresh(&mut self) {
        self.load();
        let listed = self.available.iter().map(|app| app.command.as_str()).collect::<Vec<_>>().join(" ");
        if listed != self.listed {
            println!("launcher: lists {listed}");
            self.listed = listed;
        }
    }

    /// What can be started: the image's list, the list on the disk, or else what's built in.
    fn load(&mut self) {
        // A list shipped to the running machine (tools/ship.py --apps) comes first, so a new app shows without a new
        // image; then the one a full image supplies with its program modules.
        let own = self.b.handle("apps").is_some();
        let shipped = self
            .current_shipped("apps.conf", own)
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let bundled = || self.b.handle("apps").and_then(|memory| {
            let size = sys::mem_size(memory).ok()?;
            if size > 64 << 10 {
                return None;
            }
            let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
            // SAFETY: this mapping is readable for size bytes and is copied before unmapping.
            let bytes =
                unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec();
            let _ = sys::vm_unmap(at, size);
            String::from_utf8(bytes)
                .ok()
                .map(|text| String::from(text.trim_end_matches('\0')))
        });
        if let Some(text) = shipped.or_else(bundled) {
            let listed: Vec<App> = text.lines().filter_map(app_line).map(App::from_line).collect();
            // Of the list, only the programs that are here to start: an image from the boot, or one shipped to the disk.
            let programs: Vec<String> = listed.iter().map(|app| app.program.clone()).collect();
            let present = self.present(&programs);
            self.available = listed.into_iter().zip(present).filter(|(_, here)| *here).map(|(app, _)| app).collect();
            // Test programs last, so the shown list's positions are the same in `available`.
            self.available.sort_by_key(|app| app.test);
            return;
        }
        let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        let intl = Intl::new(&tags);
        let b = self.b;
        let mut programs: Vec<String> = ENTRIES.iter().map(|e| String::from(e.module.trim_start_matches("module/"))).collect();
        // Python's terminal and the browser's supervisor, each given alone, in the image's program pack, or shipped
        // beside its app.
        programs.push(String::from(TERMINAL.trim_start_matches("module/")));
        programs.push(String::from("oscar-native-supervisor"));
        let mut present = self.present(&programs);
        let supervisor = present.pop().unwrap_or(false);
        let terminal = present.pop().unwrap_or(false);
        let provider = Provider::select(b.value("graphics-provider"), b.value(gpu::VULKAN_DRIVER));
        self.available = ENTRIES
            .iter()
            .zip(present)
            .filter(|(_, here)| *here)
            .map(|(e, _)| e)
            // Older bootstraps listed the browser only with a renderer or an explicit software setting.
            .filter(|e| e.command != "browser" || supervisor && (provider != Some(Provider::Legacy)
                || b.handle("gpu").is_some() || b.value("gpu-software") == Some("1")))
            .filter(|e| e.command != "python" || terminal)
            .map(|e| App::from_entry(e, &intl))
            .collect();
    }

    /// Rejects a program the launcher never starts on the generic route before queueing it.
    fn validate_start(entry: &App) -> Result<(), Error> {
        // The browser is a supervised local-page application. Its fixed route
        // deliberately bypasses generic file/grant/argument inheritance.
        if entry.program == "oscar-browser-window" &&
            (entry.environment != Environment::Native || !entry.gpu ||
             !entry.services.is_empty() || entry.helper.is_some()) {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }

    /// Queues an app start for the launcher's event loop. The ACTIVATE reply is an event, not
    /// a blocking read, so a slow window server (its first render on the physical VAIO) cannot
    /// time a start out or stop the launcher serving input and shell requests. On success the
    /// result is reported through `reply`; only an immediately invalid entry returns Err here.
    fn queue_start(&mut self, entry: App, argument: Option<String>, reply: StartReply) -> Result<(), Error> {
        Self::validate_start(&entry)?;
        // A second tap or shell open for the same app before the first has its window would ask windowd to
        // activate it before it has a window, find nothing, and start a duplicate. Merge the requests into
        // the pending one and answer each when it finishes.
        if let Some(existing) = self.activations.find_mut(|pending| pending.entry.program == entry.program && pending.argument == argument) {
            existing.replies.push(reply);
            return Ok(());
        }
        self.activations.push(PendingStart { entry, argument, replies: Vec::from([reply]) });
        self.advance_starts();
        Ok(())
    }

    /// Starts an app, and notes which program its processes are.
    fn start(&mut self, entry: &App) -> Result<(), Error> {
        let argument = self.open_argument.take();
        self.queue_start(entry.clone(), argument, StartReply::Log)
    }

    /// Sends the startup barrier if needed, then the next queued ACTIVATE once the barrier has
    /// answered and no earlier activation is in flight. Never waits for a reply here.
    fn advance_starts(&mut self) {
        if self.activations.barrier_needed() {
            let request = self.activations.barrier_request();
            match sys::channel_write(self.windowd, &request, &[]) {
                Ok(()) => self.activations.barrier_sent(),
                Err(Error::ShouldWait) => return,
                Err(error) => {
                    self.fail_starts(error);
                    return;
                }
            }
        }
        if !self.activations.ready() || self.activations.active().is_some() {
            return;
        }
        let Some(pending) = self.activations.pop_waiting() else { return };
        let mut request = LAUNCHER_ACTIVATE.to_vec();
        request.extend_from_slice(pending.entry.program.as_bytes());
        match sys::channel_write(self.windowd, &request, &[]) {
            Ok(()) => self.activations.set_active(pending),
            Err(Error::ShouldWait) => self.activations.restore_front(pending),
            Err(error) => {
                self.report_start(&pending.entry, pending.replies, Err(error));
                self.fail_starts(error);
            }
        }
    }

    /// Fails every queued and in-flight start with `error`.
    fn fail_starts(&mut self, error: Error) {
        let mut pending = Vec::new();
        self.activations.cancel(|item| pending.push(item));
        for PendingStart { entry, replies, .. } in pending {
            self.report_start(&entry, replies, Err(error));
        }
    }

    /// Cancels queued starts at service shutdown. An in-flight ACTIVATE reply may still arrive
    /// after this run exits; the next run's startup fence discards it before its own requests.
    fn cancel_starts(&mut self) {
        let mut pending = Vec::new();
        self.activations.cancel(|item| pending.push(item));
        for PendingStart { replies, .. } in pending {
            for reply in replies {
                if let StartReply::Shell { channel, id } = reply {
                    let _ = sys::channel_write(channel, &shell_grant::open_reply(id, Error::AccessDenied as i32), &[]);
                }
            }
        }
    }

    /// Reports a start's final result to every request merged into it.
    fn report_start(&self, entry: &App, replies: Vec<StartReply>, result: Result<(), Error>) {
        let mut announced = false;
        for reply in replies {
            match reply {
                StartReply::Log => {
                    if let Err(error) = result {
                        if !announced {
                            println!("launcher: {} didn't start: {error:?}", entry.command);
                            announced = true;
                        }
                    }
                }
                StartReply::BrowserRestart => {
                    if let Err(error) = result {
                        if !announced {
                            println!("launcher: the browser didn't start again: {error:?}");
                            announced = true;
                        }
                    }
                }
                StartReply::Shell { channel, id } => {
                    let status = match result {
                        Ok(()) => 0,
                        Err(error) => {
                            if !announced {
                                println!("launcher: {} didn't start: {error:?}", entry.command);
                                announced = true;
                            }
                            error as i32
                        }
                    };
                    let _ = sys::channel_write(channel, &shell_grant::open_reply(id, status), &[]);
                }
            }
        }
    }

    /// Handles the ACTIVATE reply for the one request in flight; found means the app was
    /// already running and its window came forward, otherwise the queued start runs.
    fn resolve_activation(&mut self, pending: PendingStart, found: bool) {
        let PendingStart { entry, argument, replies } = pending;
        let before = self.running.len();
        let has_argument = argument.is_some();
        self.open_argument = argument;
        let result = if found {
            println!("launcher: activated {}", entry.program);
            // Its window came forward, but a page to open in it can't be given to a browser that is running.
            if has_argument { Err(Error::Busy) } else { Ok(()) }
        } else {
            self.start_after_activation(&entry)
        };
        self.open_argument = None;
        let program = entry.program.clone();
        let result = self.finish_start(before, &program, result);
        self.report_start(&entry, replies, result);
        self.advance_starts();
    }

    /// Notes which processes a completed start launched (and the picker it opened, if any).
    fn finish_start(&mut self, before: usize, program: &str, result: Result<(), Error>) -> Result<(), Error> {
        // What it started holds its own image: the next program asked for at start can use the memory.
        self.pack.forget();
        if let Some(channel) = self.new_picker.take() {
            let leader = self.running.get(before).filter(|_| result.is_ok()).and_then(|process| sys::dup(*process, rights::ALL).ok());
            match leader {
                Some(leader) => {
                    let _ = sys::channel_bind(channel, self.notify, 1 << PICKER_BIT);
                    self.pickers.push(PickerClient { channel, leader, program: String::from(program) });
                }
                None => {
                    let _ = sys::close(channel);
                }
            }
        }
        for process in self.running[before.min(self.running.len())..].to_vec() {
            if let Ok(copy) = sys::dup(process, rights::ALL) {
                self.named.push((copy, String::from(program)));
            }
            match (sys::dup(process, rights::ALL), sys::process_account(process)) {
                (Ok(leader), Ok(account)) => self.jobs.push(Job { leader, account, program: String::from(program) }),
                (leader, account) => {
                    println!("launcher: {} has no job to end it by: {:?}", program, account.as_ref().err());
                    for handle in [leader.ok(), account.ok()].into_iter().flatten() {
                        let _ = sys::close(handle);
                    }
                }
            }
        }
        result
    }

    /// Ends what is left of each job whose first process has ended (or of every job, with `all`), waits for it, and
    /// lets go of the empty ones. False if a job still has a process running.
    fn end_jobs(&mut self, all: bool) -> bool {
        let mut ended = true;
        for job in core::mem::take(&mut self.jobs) {
            let leader_gone = sys::process_wait(job.leader, 0).is_ok();
            if !leader_gone && !all {
                self.jobs.push(job);
                continue;
            }
            let left = sys::account_processes(job.account).unwrap_or(0);
            if left != 0 {
                let what = if leader_gone { "ended" } else { "is stopping" };
                println!("launcher: {} {what}, leaving {left} of its processes running; ending them", job.program);
                let _ = sys::account_terminate(job.account, -9);
                let until = sys::after_ms(2000);
                while sys::account_processes(job.account).unwrap_or(0) != 0 && sys::clock() < until {
                    dross_rt::thread::sleep(Duration::from_millis(10));
                }
            }
            if sys::account_processes(job.account).unwrap_or(0) != 0 {
                println!("launcher: {} still has processes running after they were ended", job.program);
                ended = false;
                self.jobs.push(job);
            } else {
                let _ = sys::close(job.leader);
                let _ = sys::close(job.account);
            }
        }
        ended
    }
    /// Starts an entry after its ACTIVATE reply said no window of it is open.
    fn start_after_activation(&mut self, entry: &App) -> Result<(), Error> {
        if entry.program == "oscar-ladybird" && self.named.iter().any(|(process, name)|
            name == &entry.program && sys::process_wait(*process, 0).is_err()) {
            // The first instance may still be opening its window. Keep its
            // profile exclusive during that interval as well as after activation.
            return Err(Error::Busy);
        }
        let provider = self.graphics_provider(&entry.program)?;
        if entry.program == "oscar-browser-window" {
            return self.start_browser(entry.picker, provider);
        }
        let native = entry.environment == Environment::Native;
        let graphics = provider.for_app(native, entry.gpu);
        if entry.gpu && graphics.connections == Connections::None {
            println!("launcher: {}: the graphics provider has no renderer for this program", entry.program);
            return Err(Error::NotSupported);
        }
        let driver = self.graphics_driver(&entry.program, graphics)?;
        let mut owners = Vec::new();
        let mut boot = self.renderers(&entry.program, graphics, Builder::default(), &mut owners)?;
        if let Some(driver) = driver {
            boot = boot.handle(gpu::VULKAN_DRIVER, driver.as_handle().as_raw());
            owners.push(driver);
        }
        let (ours, theirs) = sys::channel_create()?;
        // SAFETY: channel_create returned two owned slots. Sending moves only the server's end.
        owners.push(unsafe { OwnedHandle::from_raw(ours) });
        let server: OwnedHandle = unsafe { OwnedHandle::from_raw(theirs) };
        let mut request = LAUNCHER_CONNECT_APP.to_vec();
        request.extend_from_slice(entry.program.as_bytes());
        sys::channel_write(self.windowd, &request, &[theirs])?;
        let _ = server.into_raw();
        let (width, height) = self.fit(entry.size);
        boot = boot.handle("window", ours)
            .value("program", &entry.program)
            .value("width", &format!("{width}"))
            .value("height", &format!("{height}"));
        if let Some(locale) = self.b.value("locale") {
            boot = boot.value("locale", locale);
        }
        if let Some(count) = self.window_surfaces {
            boot = boot.value("window-surfaces", &format!("{count}"));
        }
        if self.window_adjusts {
            boot = boot.value("window-adjusted", "1");
        }
        if self.window_pointer {
            boot = boot.value("window-pointer", "1");
        }
        // A view of the audio service alone, through which the program connects for its streams, and again after the
        // service restarts (audiod::playback). The broker holds it, so it outlives this launcher's run too.
        if entry.audio {
            match self.services.as_mut().and_then(|broker| view(broker, AUDIO.1, AUDIO.2, Deadline::from_now(Duration::from_secs(5)))) {
                Some(view) => boot = retained_handle(boot, &mut owners, AUDIO.0, view),
                None => println!("launcher: no view of {}: the program runs silent", AUDIO.1),
            }
        }
        for name in [
            "server",
            "server-wait",
            "proxy",
            "webb3",
            "webb3-at",
            "rag",
            "rag-at",
            "epoch",
            "boot-epoch",
            "open",
            "map",
            "gpu-backend",
            "gpu-bus",
            "gpu-software",
            "demo",
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
            "VK_DRIVER_FILES",
            "EGL_PLATFORM",
            "DRI_PRIME",
            "LIBGL_ALWAYS_SOFTWARE",
            "GALLIUM_DRIVER",
            // What Settings' About page shows: the image's build time and commit, and the machine's model and chip
            // where the platform reports them.
            "image-time",
            "image-commit",
            "board",
            "chip",
        ] {
            if let Some(value) = self.b.value(name).filter(|_| graphics.inherits(name)) {
                boot = boot.value(name, value);
            }
        }
        if let Some(backend) = graphics.backend {
            boot = boot.value("gpu-backend", backend);
        }
        for (_, value) in self.b.values.iter().filter(|(key, _)| key == "arg") {
            boot = boot.value("arg", value);
        }
        if entry.picker {
            boot = self.picker_channel(boot, &mut owners)?;
        }
        let granted = format!("grant/{}/", entry.program);
        let mut used = Vec::new();
        for (at, (name, handle)) in self.grants.iter().enumerate() {
            if let Some(name) = name.strip_prefix(&granted) {
                if sys::mem_size(*handle).is_ok() {
                    boot = boot.handle(
                        name,
                        sys::dup(*handle, rights::READ | rights::MAP | rights::TRANSFER)?,
                    );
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
            let image = shipped_helper.or_else(|| self.module(helper));
            let grant = image.map(|image| sys::dup(image, rights::READ | rights::MAP | rights::TRANSFER));
            if let Some(memory) = shipped_helper {
                let _ = sys::close(memory);
            }
            if let Some(grant) = grant {
                let grant = grant?;
                // SAFETY: each dup gives this launch one owned slot until the bootstrap moves it.
                owners.push(unsafe { OwnedHandle::from_raw(grant) });
                boot = boot.handle("helper", grant);
                if let Some(endpoint) = self.b.handle("unix-launch") {
                    let grant = sys::dup(endpoint, rights::READ | rights::WRITE | rights::TRANSFER)?;
                    owners.push(unsafe { OwnedHandle::from_raw(grant) });
                    boot = boot.handle("unix-launch", grant);
                }
            }
        }
        let program = entry.program.as_str();
        let shipped = self.shipped(program);
        let source = self.shipped_source.take();
        let image = shipped
            .or_else(|| self.module(program))
            .ok_or(Error::InvalidArgs)?;
        let started = self.run(entry, boot, owners, image, graphics);
        if let Some(memory) = shipped {
            let _ = sys::close(memory);
        }
        if started.is_ok() {
            match source.filter(|_| shipped.is_some()) {
                Some(source) => println!("launcher: started {program} from disk ({source})"),
                None => println!("launcher: started {program}"),
            }
        }
        started
    }

    /// A fresh confined endpoint for `.apps/oscar-browser-window`, made if missing. The broad
    /// directory stays here. Without a writable files service the browser keeps its data in memory.
    /// `folder`, at the root of the user's files, made if it isn't there, as a directory capability for one program:
    /// writable where the user's files are. None without a files service, or where it can't be made or opened.
    fn user_folder(&mut self, folder: &str) -> Option<OwnedHandle> {
        if !oscar_launcher::folder_name(folder) {
            return None;
        }
        let broker = self.services.as_mut()?;
        let until = Deadline::from_now(Duration::from_secs(10));
        let opened = broker.connect(FILES.1, FILES.2, ENDPOINT_RIGHTS, until)
            .map_err(|error| format!("{error:?}"))
            .and_then(|connection| Directory::new(connection.endpoint).map_err(|error| format!("{error:?}")))
            .and_then(|mut root| {
                // On a read-only disk only an existing folder can be opened, and only for reading.
                match root.create_directory(folder, until) {
                    Ok(()) | Err(FileError::Exists) => {}
                    Err(error) => println!("launcher: folder {folder}: {error:?}"),
                }
                root.open_directory_endpoint(folder, true, until)
                    .or_else(|_| root.open_directory_endpoint(folder, false, until))
                    .map_err(|error| format!("{error:?}"))
            });
        match opened {
            Ok(directory) => Some(directory),
            Err(error) => {
                println!("launcher: folder {folder}: {error}");
                None
            }
        }
    }

    fn browser_profile(&mut self, program: &str) -> Result<Option<OwnedHandle>, Error> {
        let Some(broker) = self.services.as_mut() else { return Ok(None) };
        let until = Deadline::from_now(Duration::from_secs(10));
        let profile = broker.connect(FILES.1, FILES.2, ENDPOINT_RIGHTS, until)
            .map_err(|error| format!("{error:?}"))
            .and_then(|connection| Directory::new(connection.endpoint).map_err(|error| format!("{error:?}")))
            .and_then(|mut root| {
                let path = format!(".apps/{program}");
                for directory in [".apps", path.as_str()] {
                    match root.create_directory(directory, until) {
                        Ok(()) | Err(FileError::Exists) => {}
                        Err(error) => return Err(format!("{directory}: {error:?}")),
                    }
                }
                root.open_directory_endpoint(&path, true, until)
                    .map_err(|error| format!("{error:?}"))
            });
        match profile {
            Ok(profile) => {
                println!("launcher: browser profile granted");
                Ok(Some(profile))
            }
            Err(error) => {
                println!("launcher: browser profile: {error}");
                Ok(None)
            }
        }
    }

    /// File `name` from the resource service, as a read-only memory.
    fn resource(&mut self, name: &str) -> Option<OwnedHandle> {
        self.resource_with_length(name).map(|(memory, _)| memory)
    }

    fn resource_with_length(&mut self, name: &str) -> Option<(OwnedHandle, u64)> {
        if self.resources.is_none() {
            let view = view(self.services.as_mut()?, RESOURCES.1, RESOURCES.2, Deadline::from_now(Duration::from_secs(10)))?;
            self.resources = Some(oscar_resources::client::Resources::from_view(view));
        }
        // SAFETY: a memory handle the service gave this launcher alone.
        self.resources.as_mut()?.memory(name).map(|(memory, length)| (unsafe { OwnedHandle::from_raw(memory) }, length))
    }

    fn ladybird_grants(&mut self, mut boot: Builder, owners: &mut Vec<OwnedHandle>) -> Result<Builder, Error> {
        for (program, grant) in [
            ("oscar-ladybird-compositor", "ladybird-compositor-image"),
            ("oscar-ladybird-request-server", "ladybird-request-server-image"),
            ("oscar-ladybird-image-decoder", "ladybird-image-decoder-image"),
            ("oscar-ladybird-web-content", "ladybird-web-content-image"),
            ("oscar-ladybird-media-server", "ladybird-media-server-image"),
            ("oscar-ladybird-audio-server", "ladybird-audio-server-image"),
            ("oscar-ladybird-video-decoder", "ladybird-video-decoder-image"),
            ("oscar-ladybird-web-rtc", "ladybird-web-rtc-image"),
        ] {
            let shipped: Option<OwnedHandle> = self.shipped(program).map(|memory| unsafe { OwnedHandle::from_raw(memory) });
            let image = shipped.as_ref().map(|memory| memory.as_handle().as_raw())
                .or_else(|| self.module(program)).ok_or(Error::NotFound)?;
            let image: OwnedHandle = unsafe { OwnedHandle::from_raw(sys::dup(image,
                rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE)?) };
            boot = boot.handle(grant, image.as_handle().as_raw());
            owners.push(image);
        }
        for (name, grant) in [("ladybird/resources", "ladybird-resources"),
            (oscar_resources::CA_ROOTS, "ladybird-ca-roots"), ("fonts/NotoSans-Regular.ttf", "ladybird-ui-font")] {
            let (memory, length) = self.resource_with_length(name).ok_or(Error::NotFound)?;
            boot = boot.handle(grant, memory.as_handle().as_raw()).value(&format!("{grant}-size"), &format!("{length}"));
            owners.push(memory);
        }
        let profile = self.browser_profile("oscar-ladybird")?.ok_or(Error::NotFound)?;
        boot = boot.handle("files", profile.as_handle().as_raw());
        owners.push(profile);
        if let Some(url) = self.open_argument.clone() {
            let selected = oscar_launcher::browser_launch::local_file(&url).map_err(|_| Error::InvalidArgs)?;
            if let Some(path) = selected {
                let file = self.open_picked(&path, oscar_file_chooser::OPEN).ok_or(Error::NotFound)?;
                boot = boot.handle("ladybird-open-file", file.as_handle().as_raw()).value("ladybird-open-url", &url);
                owners.push(file);
            }
            boot = boot.value("arg", &url);
        }
        Ok(boot)
    }

    fn start_browser(&mut self, picker: bool, provider: Provider) -> Result<(), Error> {
        let b = self.b;
        let fixture = match b.value("browser-page") {
            None => false, Some("fixture") => true, _ => return Err(Error::InvalidArgs),
        };
        // An explicit start page, from the shell's `open browser URL` or the image; the browser parses it again and
        // refuses what it can't load.
        let opened = self.open_argument.clone();
        let url = opened.as_deref().or(b.value("browser-url"));
        if url.is_some_and(|url| fixture || !oscar_launcher::browser_launch::accepts_argument("oscar-browser-window", url)) {
            return Err(Error::InvalidArgs);
        }
        let graphics = provider.for_browser(b.value("gpu-software") == Some("1"));
        let driver = self.graphics_driver("oscar-browser-window", graphics)?;
        // A shipped browser and supervisor take the place of the built-in ones, as for the other programs. A platform
        // that keeps the browser on its disk (the catalog's `disk`) has only the shipped ones.
        let shipped_supervisor: Option<OwnedHandle> =
            self.shipped("oscar-native-supervisor").map(|memory| unsafe { OwnedHandle::from_raw(memory) });
        let supervisor = match &shipped_supervisor {
            Some(memory) => memory.as_handle().as_raw(),
            None => self.module("oscar-native-supervisor").ok_or(Error::NotFound)?,
        };
        let shipped: Option<OwnedHandle> = self.shipped("oscar-browser-window").map(|memory| unsafe { OwnedHandle::from_raw(memory) });
        let image = match &shipped {
            Some(memory) => memory.as_handle().as_raw(),
            None => self.module("oscar-browser-window").ok_or(Error::NotFound)?,
        };
        let mut owners: Vec<OwnedHandle> = Vec::new();
        let mut boot = Builder::default().value("child-name", "oscar-browser-window")
            .value("run-ms", if fixture { "45000" } else { "0" })
            .value("boot-epoch", b.value("boot-epoch").ok_or_else(|| {
                println!("launcher: browser: no boot-epoch to give it");
                Error::InvalidArgs
            })?);
        // Each from the resource service, or, from an image before it, the launcher's own grant of it.
        for (role, length, digest, resource) in [
            ("asset/tls-roots", "asset-bytes/tls-roots", "asset-sha256/tls-roots", oscar_resources::CA_ROOTS),
            ("font/noto-sans", "font-bytes/noto-sans", "font-sha256/noto-sans", "fonts/NotoSans-Regular.ttf"),
            ("font/noto-sans-bold", "font-bytes/noto-sans-bold", "font-sha256/noto-sans-bold", "fonts/NotoSans-Bold.ttf"),
        ] {
            let handles = b.handles.iter().filter(|(n,_)| n==role).count();
            let lengths = b.values.iter().filter(|(n,_)| n==length).count();
            let digests = b.values.iter().filter(|(n,_)| n==digest).count();
            if handles > 1 || lengths != 1 || digests != 1 {
                println!("launcher: browser {role}: {handles} grants, {lengths} {length}, {digests} {digest}; one each needed");
                return Err(Error::InvalidArgs);
            }
            let bytes = b.value(length).ok_or(Error::InvalidArgs)?;
            let hash = b.value(digest).ok_or(Error::InvalidArgs)?;
            if bytes.parse::<u64>().ok().is_none_or(|n| n == 0 || n > 1<<20) ||
                hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
                println!("launcher: browser {role}: {length}={bytes} {digest}={hash} aren't a length and a SHA-256");
                return Err(Error::InvalidArgs);
            }
            let fetched = match b.handle(role) {
                Some(_) => None,
                None => Some(self.resource(resource).ok_or(Error::NotFound)?),
            };
            let memory = fetched.as_ref().map_or_else(|| b.handle(role).ok_or(Error::NotFound), |m| Ok(m.as_handle().as_raw()))?;
            // Each step says what failed, as a browser that doesn't start says only the error.
            let failed = |what: &'static str| move |error: Error| { println!("launcher: browser {role}: {what}: {error:?}"); error };
            if sys::mem_size(memory).map_err(failed("size"))? < bytes.parse::<u64>().unwrap().next_multiple_of(4096) {
                return Err(Error::OutOfRange);
            }
            // Copy only the declared payload. The child never gets trailing
            // pages from a larger asset container or any writable alias.
            let span=bytes.parse::<u64>().unwrap().next_multiple_of(4096);
            let raw=sys::dup(memory,rights::READ|rights::MAP).map_err(failed("duplicate"))?;
            let source=unsafe{OwnedHandle::from_raw(raw)}.try_into_memory().map_err(|e|e.error).map_err(failed("memory"))?;
            let copy=dross_rt::owned::Memory::create(span,0).map_err(failed("copy"))?;
            let from=source.map(0,span,dross_abi::vm::READ).map_err(failed("map"))?;
            let to=copy.map(0,span,dross_abi::vm::READ|dross_abi::vm::WRITE).map_err(failed("map copy"))?;
            for offset in 0..bytes.parse::<usize>().unwrap() {
                unsafe { core::ptr::write((to.address() as *mut u8).add(offset),
                    core::ptr::read_volatile((from.address() as *const u8).add(offset))); }
            }
            drop(from);drop(to);drop(source);
            let grant=copy.as_handle().try_duplicate(rights::READ|rights::MAP|rights::TRANSFER).map_err(failed("grant"))?;
            drop(copy);boot = boot.handle(role, grant.as_handle().as_raw()).value(length, bytes).value(digest, hash);
            owners.push(grant.into_untyped());
        }
        let child = sys::dup(image, rights::READ | rights::MAP | rights::TRANSFER)
            .map_err(|error| { println!("launcher: browser program: duplicate: {error:?}"); error })?;
        owners.push(unsafe { OwnedHandle::from_raw(child) });boot = boot.handle("child", child);
        // The GPU when the service gives a renderer; otherwise the CPU, so the browser still opens when the GPU is
        // down or lost (the page renders more slowly, nothing else changes).
        let renderer = if graphics.connections == Connections::None {
            None
        } else {
            match gpu::connect(b.handle("gpu").unwrap()).and_then(|raw| {
                // The common CONNECT returns a renderer Channel, never a factory.
                let original = unsafe { OwnedHandle::from_raw(raw) };
                sys::channel_progress(raw)?;
                original.try_duplicate(rights::READ | rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER)
            }) {
                Ok(grant) => Some(grant),
                Err(error) => {
                    println!("launcher: browser has no GPU ({error:?}); rendering on the CPU");
                    None
                }
            }
        };
        match renderer {
            Some(grant) => {
                boot = boot.handle("gpu", grant.as_handle().as_raw());
                owners.push(grant);
                // The platform's Vulkan driver goes with the renderer (toolchain/driver-module).
                if let Some(driver) = driver {
                    boot = boot.handle(gpu::VULKAN_DRIVER, driver.as_handle().as_raw());
                    owners.push(driver);
                }
            }
            None => boot = boot.value("arg", "--software"),
        }
        if fixture { boot = boot.value("arg", "--window-fixture"); }
        if let Some(url) = url { boot = boot.value("arg", &format!("--url={url}")); }
        // Each start gets a fresh connect-only factory from the broker. Without one the browser
        // still runs local pages, so a missing network is reported, not fatal.
        if let Some(broker) = self.services.as_mut() {
            match broker.connect(NETWORK.1, NETWORK.2, ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(10))) {
                Ok(connection) => {
                    println!("launcher: browser network connected");
                    boot = boot.handle("network-tcp", connection.endpoint.as_handle().as_raw());
                    owners.push(connection.endpoint);
                }
                Err(error) => println!("launcher: browser network: {error:?}"),
            }
        }
        // Its profile: a directory of its own within the user's files, never the files themselves.
        // Without a files service (no disk) it keeps its data in memory.
        if let Some(profile) = self.browser_profile("oscar-browser-window")? {
            boot = boot.handle("files", profile.as_handle().as_raw());
            owners.push(profile);
        }
        // Name lookup: a resolver of its own from netd's `net/resolve`, as every app with network reach gets. A test
        // packet that grants one instead (toolchain/servo-runtime) gives it to the first start only.
        if let Some(at) = self.grants.iter().position(|(name, _)| name == "grant/oscar-browser-window/resolver") {
            let (_, resolver) = self.grants.remove(at);
            println!("launcher: browser resolver granted");
            boot = boot.handle("resolver", resolver);
            owners.push(unsafe { OwnedHandle::from_raw(resolver) });
        } else if let Some(broker) = self.services.as_mut() {
            match broker.connect(RESOLVE.1, RESOLVE.2, ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(5))) {
                Ok(resolver) => {
                    boot = boot.handle(RESOLVE.0, resolver.endpoint.as_handle().as_raw());
                    owners.push(resolver.endpoint);
                }
                Err(error) => println!("launcher: browser {}: {error:?}", RESOLVE.1),
            }
        }
        let (ours, theirs) = sys::channel_create()?;
        owners.push(unsafe { OwnedHandle::from_raw(ours) });
        let server: OwnedHandle = unsafe { OwnedHandle::from_raw(theirs) };
        let mut request = LAUNCHER_CONNECT_APP.to_vec();request.extend_from_slice(b"oscar-browser-window");
        sys::channel_write(self.windowd, &request, &[theirs])?;
        let _ = server.into_raw(); // Successful send MOVEd this slot.
        boot = boot.handle("window", ours);
        let (control, child_control) = sys::channel_create()?;
        let control: OwnedHandle = unsafe { OwnedHandle::from_raw(control) };
        owners.push(unsafe { OwnedHandle::from_raw(child_control) });
        boot = boot.handle("session-control", child_control);
        // The system picker, which its supervisor passes on: it asks for a file there, and gets only the one chosen.
        if picker {
            let (ours, theirs) = sys::channel_create()?;
            owners.push(unsafe { OwnedHandle::from_raw(theirs) });
            boot = boot.handle(oscar_file_chooser::BOOTSTRAP, theirs);
            self.new_picker = Some(ours);
        }
        let process = self.spawn_native(supervisor, "oscar-native-supervisor", boot, owners)?;
        self.managed.push((process, control.into_raw()));self.running.push(process);
        println!("launcher: started oscar-browser-window supervised");
        Ok(())
    }

    fn run(
        &mut self,
        entry: &App,
        boot: Builder,
        mut owners: Vec<OwnedHandle>,
        image: Handle,
        graphics: Graphics,
    ) -> Result<(), Error> {
        let program = entry.program.as_str();
        // The window goes to the terminal, and the program gets the other end of the terminal's stream.
        if entry.command == "python" {
            let shipped = self.shipped("oscar-terminal");
            let terminal = shipped
                .or_else(|| self.module("oscar-terminal"))
                .ok_or(Error::InvalidArgs)?;
            let (stream, console) = sys::channel_create()?;
            let console = unsafe { OwnedHandle::from_raw(console) };
            let mut boot = retained_handle(boot, &mut owners, "terminal", unsafe { OwnedHandle::from_raw(stream) }).value("title", &entry.name);
            // The terminal draws the program's text, with the fonts the program's reach gives.
            if entry.services.contains(&RESOURCES)
                && let Some(broker) = &mut self.services
                && let Some(view) = view(broker, RESOURCES.1, RESOURCES.2, Deadline::from_now(Duration::from_secs(35)))
            {
                boot = retained_handle(boot, &mut owners, RESOURCES.0, view);
            }
            let started = self.spawn_native(terminal, "oscar-terminal", boot, owners);
            if let Some(memory) = shipped {
                let _ = sys::close(memory);
            }
            self.running.push(started?);
            let mut python_owners = Vec::new();
            let boot = retained_handle(Builder::default(), &mut python_owners, "console", console);
            let boot = self.connect(entry, boot, &mut python_owners)?;
            let started = self.spawn_native(image, program, boot, python_owners)?;
            self.running.push(started);
            return Ok(());
        }
        let mut boot = self.connect(entry, boot, &mut owners)?;
        if program == "oscar-ladybird" {
            boot = self.ladybird_grants(boot, &mut owners)?;
        }
        if let Some(directory) = entry.folder.as_deref().and_then(|name| self.user_folder(name)) {
            boot = boot.handle("files", directory.as_handle().as_raw());
            owners.push(directory);
        }
        if entry.environment == Environment::Native {
            let process = self.spawn_native(image, program, boot, owners)?;
            if graphics.checked_close {
                // CloseRequested and a normal exit are required before stopping the compositor.
                self.graphics_owned.push(process);
            }
            self.running.push(process);
            return Ok(());
        }
        let boot = boot.send()?;
        for owner in owners {
            let _ = owner.into_raw();
        }
        let iwad = self.b.value("iwad").unwrap_or("/freedoom1.wad");
        let doom = ["oscar-doom", "-iwad", iwad, "-warp", "1", "1", "-nosound"];
        let plain = [program];
        let argv: &[&str] = if entry.command == "doom" { &doom } else { &plain };
        // A Linux GPU app reads the bootstrap itself. The preload uses the handles the SDK publishes.
        let mut loader = Vec::new();
        if graphics.linux_loader {
            for key in ["LD_LIBRARY_PATH", "LD_PRELOAD", "VK_DRIVER_FILES", "EGL_PLATFORM", "DRI_PRIME"] {
                if let Some(value) = self.b.value(key) {
                    loader.push(format!("{key}={value}"));
                }
            }
            loader.push(String::from("DROSS_BOOTSTRAP=1"));
        }
        let environment: Vec<_> = core::iter::once("HOME=/root")
            .chain(loader.iter().map(String::as_str)).collect();
        let process = match sys::spawn_linux_on(self.b.handle("unix-launch"), image, argv, &environment, Some(boot)) {
            Ok(p) => p,
            Err(e) => {
                let _ = sys::close(boot);
                return Err(e);
            }
        };
        if graphics.checked_close {
            self.graphics_owned.push(process);
        }
        self.running.push(process);
        Ok(())
    }

    /// Lets go of programs that have ended.
    fn reap(&mut self) {
        // A program that ends with a failure says so, by name: a GPU owner's or a supervised app's also keeps this
        // launcher from claiming a clean stop at the session's end (stop_children).
        let names: Vec<(u64, String)> = self.named.iter()
            .filter_map(|(process, name)| Some((sys::process_info(*process).ok()?.pid, name.clone()))).collect();
        let mut gpu_lost = false;
        reap_children(&mut self.running, &mut self.graphics_owned, &mut self.managed,
            &mut self.checked_exits, |process| {
                let status = sys::process_wait(process, 0).ok()?;
                if status != 0 {
                    let pid = sys::process_info(process).map(|info| info.pid).unwrap_or(0);
                    let name = names.iter().find(|(p, _)| *p == pid).map_or("a program", |(_, name)| name.as_str());
                    println!("launcher: {name} (pid {pid}) ended with status {status}");
                    // Its supervisor says it lost its GPU or died of a fault (oscar_native_supervisor::START_AGAIN).
                    gpu_lost |= name == "oscar-browser-window" && status == START_AGAIN;
                }
                Some(status)
            },
            |handle| { let _ = sys::close(handle); });
        // An app whose first process has ended is over: anything it started that is still running ends with it.
        self.end_jobs(false);
        // Its picker goes with it, and a chooser open for it closes.
        for client in core::mem::take(&mut self.pickers) {
            if sys::process_wait(client.leader, 0).is_ok() {
                self.forget_picker(client);
            } else {
                self.pickers.push(client);
            }
        }
        if gpu_lost {
            self.restart_browser();
        }
        self.named.retain(|(process, _)| {
            let gone = sys::process_wait(*process, 0).is_ok();
            if gone {
                let _ = sys::close(*process);
            }
            !gone
        });
    }

    /// Starts the browser again after it lost its GPU (its owner restarted or failed) or died of a fault: on a fresh
    /// connection from the GPU's factory, it opens the tabs it kept. Not twice within 10 s, so a GPU that keeps failing
    /// doesn't keep it starting; the next open does.
    fn restart_browser(&mut self) {
        let now = sys::clock();
        if self.browser_gpu_restart.is_some_and(|then| now.saturating_sub(then) < 10_000_000_000) {
            println!("launcher: the browser ended again within 10 s; not starting it again");
            return;
        }
        self.browser_gpu_restart = Some(now);
        let Some(entry) = self.available.iter().find(|app| app.command == "browser").cloned() else {
            return;
        };
        self.open_argument = None;
        println!("launcher: the browser lost its GPU or failed; starting it again");
        if let Err(error) = self.queue_start(entry, None, StartReply::BrowserRestart) {
            println!("launcher: the browser didn't start again: {error:?}");
        }
    }

    /// Ends an app's process and everything it started (its job: a supervised app with its supervisor), and
    /// waits briefly for it to go.
    fn end_job(&self, process: Handle) {
        let pid = sys::process_info(process).map(|info| info.pid).ok();
        match self.jobs.iter().find(|job| sys::process_info(job.leader).map(|info| info.pid).ok() == pid) {
            Some(job) => { let _ = sys::account_terminate(job.account, -9); }
            None => { let _ = sys::process_terminate(process, -9); }
        }
        let _ = sys::process_wait(process, sys::after_ms(2000));
    }

    /// A shell's `close NAME`: the app's windows are asked to close, as their close buttons do, and its processes are
    /// waited for; one still running after CLOSE_MS is ended. NotFound if the app isn't running.
    fn close_from_shell(&mut self, request: &shell_grant::Request) -> i32 {
        const CLOSE_MS: u64 = 10_000;
        // Past the supervisor's own stop deadline (oscar_native_supervisor::STOP_MS, 15 s).
        const SUPERVISED_CLOSE_MS: u64 = 20_000;
        self.reap();
        let program = self.available.iter().find(|e| e.command == request.reach || e.program == request.reach)
            .map(|e| e.program.clone()).unwrap_or_else(|| request.reach.clone());
        let processes: Vec<Handle> = self.named.iter().filter(|(_, name)| *name == program).map(|(p, _)| *p).collect();
        // `close -f APP`: end it at once, with no close request and no wait (an app that won't close, or a test
        // that needs it gone mid-frame).
        let force = match request.argument.as_str() {
            "" => false,
            "force" => true,
            _ => return Error::InvalidArgs as i32,
        };
        if force {
            if processes.is_empty() {
                println!("launcher: close -f {} from a shell (pid {}): not running", request.reach, request.pid);
                return Error::NotFound as i32;
            }
            println!("launcher: close -f {program} from a shell (pid {}): ending it now", request.pid);
            for process in processes {
                self.end_job(process);
            }
            self.reap();
            println!("launcher: ended {program}");
            return 0;
        }
        let mut asked = LAUNCHER_CLOSE_APP.to_vec();
        asked.extend_from_slice(program.as_bytes());
        let mut windows = false;
        self.close_reply = None;
        if sys::channel_write(self.windowd, &asked, &[]).is_ok() {
            let until = sys::after_ms(2000);
            while sys::clock() < until {
                self.pump_windowd();
                if let Some(found) = self.close_reply.take() {
                    windows = found;
                    break;
                }
                dross_rt::thread::sleep(Duration::from_millis(10));
            }
        }
        if !windows && processes.is_empty() {
            println!("launcher: close {} from a shell (pid {}): not running", request.reach, request.pid);
            return Error::NotFound as i32;
        }
        println!("launcher: close {program} from a shell (pid {})", request.pid);
        // A supervised app (the browser) is stopped by its supervisor, which ends the app itself if it won't stop
        // in time; ending only the supervisor would leave the app and its window behind.
        // `named` holds copies of the process handles, so match the managed ones by process id.
        let pid = |process: Handle| sys::process_info(process).ok().map(|info| info.pid);
        let pids: Vec<u64> = processes.iter().filter_map(|process| pid(*process)).collect();
        let mut supervised = false;
        for (process, control) in &self.managed {
            if pid(*process).is_some_and(|id| pids.contains(&id)) {
                supervised = true;
                let _ = sys::channel_write(*control, b"stop", &[]);
            }
        }
        let until = sys::after_ms(if supervised { SUPERVISED_CLOSE_MS } else { CLOSE_MS });
        for process in processes {
            if sys::process_wait(process, until).is_err() {
                // The whole job, so that an app its supervisor started doesn't outlive it.
                println!("launcher: {program} did not close in time; ending it and all it started");
                self.end_job(process);
            }
        }
        self.reap();
        println!("launcher: closed {program}");
        0
    }

    /// A `picker` channel for the app being started: its end goes in `boot`, this end is kept once the app runs.
    fn picker_channel(&mut self, boot: Builder, owners: &mut Vec<OwnedHandle>) -> Result<Builder, Error> {
        let (ours, theirs) = sys::channel_create()?;
        if let Some(earlier) = self.new_picker.replace(ours) {
            let _ = sys::close(earlier);
        }
        Ok(retained_handle(boot, owners, oscar_file_chooser::BOOTSTRAP, unsafe { OwnedHandle::from_raw(theirs) }))
    }

    fn forget_picker(&mut self, client: PickerClient) {
        if self.picking.as_ref().is_some_and(|picking| picking.channel == client.channel) {
            let picking = self.picking.take().unwrap();
            self.end_chooser(picking, false);
        }
        let _ = sys::close(client.channel);
        let _ = sys::close(client.leader);
    }

    /// Answers the apps' `picker` requests, and the chooser's answer to the one it shows.
    fn serve_pickers(&mut self) {
        self.chooser_answered();
        let mut closed = Vec::new();
        for at in 0..self.pickers.len() {
            loop {
                let channel = self.pickers[at].channel;
                let mut bytes = [0u8; 512];
                let mut handles = [Handle(0); 2];
                match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
                    Ok((n, count)) => self.picker_request(at, &bytes[..n], &handles[..count]),
                    Err(Error::PeerClosed) => {
                        closed.push(at);
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        for at in closed.into_iter().rev() {
            let client = self.pickers.remove(at);
            self.forget_picker(client);
        }
    }

    fn picker_reply(channel: Handle, id: u64, status: i32, name: &str, file: Option<Handle>) {
        let reply = oscar_file_chooser::Reply { id, status, name: String::from(name) };
        let handles: Vec<Handle> = file.into_iter().collect();
        if sys::channel_write(channel, &reply.encode(), &handles).is_err() {
            for handle in handles {
                let _ = sys::close(handle);
            }
        }
    }

    /// One request from app `at`: it starts the chooser, unless one is open already.
    fn picker_request(&mut self, at: usize, bytes: &[u8], handles: &[Handle]) {
        use oscar_file_chooser::{BAD_STATE, CANCEL, CANCELED, MALFORMED, Request, SAVE};
        let channel = self.pickers[at].channel;
        let program = self.pickers[at].program.clone();
        let request = Request::decode(bytes);
        if let Some(request) = request.as_ref().filter(|request| request.op == CANCEL && handles.is_empty()) {
            if self.picking.as_ref().is_some_and(|picking| picking.channel == channel && picking.id == request.id) {
                let picking = self.picking.take().unwrap();
                self.end_chooser(picking, false);
            }
            Self::picker_reply(channel, request.id, CANCELED, "", None);
            return;
        }
        let (Some(request), &[window]) = (request.clone().filter(|request| request.op != CANCEL), handles) else {
            for handle in handles {
                let _ = sys::close(*handle);
            }
            println!("launcher: {program} sent the picker something it doesn't take");
            Self::picker_reply(channel, request.map_or(0, |r| r.id), MALFORMED, "", None);
            return;
        };
        if self.picking.is_some() {
            let _ = sys::close(window);
            Self::picker_reply(channel, request.id, BAD_STATE, "", None);
            return;
        }
        let what = if request.op == SAVE { "save" } else { "open" };
        match self.start_chooser(&request, window) {
            Ok((chooser, answer)) => {
                println!("launcher: {program} asks for a file to {what}");
                self.picking = Some(Picking { channel, id: request.id, op: request.op, chooser, answer, program });
            }
            Err(status) => {
                println!("launcher: {program} asked for a file to {what}; no chooser ({status})");
                Self::picker_reply(channel, request.id, status, "", None);
            }
        }
    }

    /// Starts oscar-file-chooser in `window` over the user's files, read-only. Its process and the channel it answers on.
    fn start_chooser(&mut self, request: &oscar_file_chooser::Request, window: Handle) -> Result<(Handle, Handle), i32> {
        use oscar_file_chooser::{CHOOSER, SAVE, UNAVAILABLE};
        // The request moved this window here. Retain it and every acquired
        // attachment until the bootstrap MOVE succeeds, including early exits.
        let window = unsafe { OwnedHandle::from_raw(window) };
        let shipped: Option<OwnedHandle> = self.shipped(CHOOSER).map(|image| unsafe { OwnedHandle::from_raw(image) });
        let image = shipped.as_ref().map(|image| image.as_handle().as_raw())
            .or_else(|| self.module(CHOOSER)).ok_or(UNAVAILABLE)?;
        let until = Deadline::from_now(Duration::from_secs(10));
        let files = self
            .services
            .as_mut()
            .and_then(|broker| broker.connect(FILES.1, FILES.2, ENDPOINT_RIGHTS, until).ok())
            .and_then(|connection| Directory::new(connection.endpoint).ok())
            .and_then(|mut root| root.open_directory_endpoint("", false, until).ok());
        let files = files.ok_or(UNAVAILABLE)?;
        let (answer, theirs) = sys::channel_create().map_err(|_| UNAVAILABLE)?;
        let answer: OwnedHandle = unsafe { OwnedHandle::from_raw(answer) };
        let theirs = unsafe { OwnedHandle::from_raw(theirs) };
        let (width, height) = self.fit(CHOOSER_SIZE);
        let mut owners = Vec::new();
        let boot = retained_handle(Builder::default(), &mut owners, "window", window);
        let boot = retained_handle(boot, &mut owners, "files", files);
        let mut boot = retained_handle(boot, &mut owners, "answer", theirs)
            .value("mode", if request.op == SAVE { "save" } else { "open" })
            .value("extensions", &request.extensions.join(","))
            .value("name", &request.name)
            .value("width", &format!("{width}"))
            .value("height", &format!("{height}"));
        if let Some(locale) = self.b.value("locale") {
            boot = boot.value("locale", locale);
        }
        // Its fonts, as the apps get theirs; or the launcher's own pack.
        let resources = self.services.as_mut().and_then(|broker| view(broker, RESOURCES.1, RESOURCES.2, until));
        match resources {
            Some(view) => boot = retained_handle(boot, &mut owners, RESOURCES.0, view),
            None => {
                if let Some(pack) = self.b.handle("fonts-pack").and_then(|pack| sys::dup(pack, rights::READ | rights::MAP | rights::TRANSFER).ok()) {
                    boot = retained_handle(boot, &mut owners, "fonts-pack", unsafe { OwnedHandle::from_raw(pack) });
                }
            }
        }
        match self.spawn_native(image, CHOOSER, boot, owners) {
            Ok(process) => {
                let _ = sys::channel_bind(answer.as_handle().as_raw(), self.notify, 1 << PICKER_BIT);
                Ok((process, answer.into_raw()))
            }
            Err(error) => {
                println!("launcher: {CHOOSER}: {error:?}");
                Err(UNAVAILABLE)
            }
        }
    }

    /// The chooser's answer, if it has given one or ended: the app gets the file chosen, opened here, or a cancel.
    fn chooser_answered(&mut self) {
        use oscar_file_chooser::{Answer, CANCELED, MAX_PATH, OK};
        let Some(picking) = &self.picking else { return };
        let mut bytes = [0u8; 8 + MAX_PATH];
        let answer = match sys::channel_read(picking.answer, &mut bytes, &mut [], 0) {
            Ok((n, _)) => Answer::decode(&bytes[..n]),
            Err(Error::PeerClosed) => None,
            // Ended without a word: as if canceled.
            Err(_) if sys::process_wait(picking.chooser, 0).is_ok() => None,
            Err(_) => return,
        };
        let picking = self.picking.take().unwrap();
        let picked = match answer {
            Some(Answer { status: OK, path }) => self.open_picked(&path, picking.op).map(|file| (path, file)),
            _ => None,
        };
        match picked {
            Some((path, file)) => {
                println!("launcher: {} was given the file it asked for", picking.program);
                Self::picker_reply(picking.channel, picking.id, OK, oscar_file_chooser::leaf(&path), Some(file.into_raw()));
            }
            None => {
                println!("launcher: {}'s file request ended with no file", picking.program);
                Self::picker_reply(picking.channel, picking.id, CANCELED, "", None);
            }
        }
        self.end_chooser(picking, true);
    }

    /// The file at `path` in the user's files, open as an app with `files` reach would open it: for reading, or for
    /// SAVE written from empty. None for a path the picker can't give, or one that won't open.
    fn open_picked(&mut self, path: &str, op: u32) -> Option<OwnedHandle> {
        use dross_rt::protocol::filesystem::open_flags::{CREATE, READ, TRUNCATE, WRITE};
        if !oscar_file_chooser::chosen(path) {
            return None;
        }
        let flags = if op == oscar_file_chooser::SAVE { READ | WRITE | CREATE | TRUNCATE } else { READ };
        let until = Deadline::from_now(Duration::from_secs(10));
        let connection = self.services.as_mut()?.connect(FILES.1, FILES.2, ENDPOINT_RIGHTS, until).ok()?;
        let file = Directory::new(connection.endpoint)
            .and_then(|mut root| root.open(path, flags, until))
            .inspect_err(|error| println!("launcher: the picked file didn't open: {error:?}"))
            .ok()?;
        file.duplicate_endpoint().ok()
    }

    /// Lets the chooser go: it has answered (`answered`) and ends by itself, or is ended now.
    fn end_chooser(&mut self, picking: Picking, answered: bool) {
        let _ = sys::close(picking.answer);
        if !answered || sys::process_wait(picking.chooser, sys::after_ms(2000)).is_err() {
            let _ = sys::process_terminate(picking.chooser, -9);
            let _ = sys::process_wait(picking.chooser, sys::after_ms(2000));
        }
        let _ = sys::close(picking.chooser);
    }

    /// The window, until it's dismissed or something is chosen. A hot key while open closes it.
    /// Answers programs started from a shell that ask for a reach (dross_rt::shell_grant, from unixd on
    /// `shell-grants`): by the user's standing grant, or by asking. A yes is the connection an application with
    /// that reach in its catalog line gets, from the same view. Nothing here outlives the request: the standing
    /// grants are in the user's files.
    fn shell_grants(&mut self, notify: Handle) {
        let Some(channel) = self.b.handle("shell-grants") else { return };
        loop {
            let mut bytes = [0u8; oscar_launcher::browser_launch::SHELL_REQUEST_BYTES];
            let mut handles = [Handle(0); 2];
            let Ok((length, count)) = sys::channel_read(channel, &mut bytes, &mut handles, 0) else { return };
            for handle in &handles[..count] {
                let _ = sys::close(*handle);
            }
            let Some(request) = shell_grant::Request::decode(&bytes[..length]) else { continue };
            if request.kind == shell_grant::Kind::Open || request.kind == shell_grant::Kind::Close {
                let status = if request.kind == shell_grant::Kind::Open {
                    self.open_from_shell(&request, channel)
                } else {
                    Some(self.close_from_shell(&request))
                };
                if let Some(status) = status
                    && sys::channel_write(channel, &shell_grant::open_reply(request.id, status), &[]).is_err()
                {
                    return;
                }
                continue;
            }
            let sent = match self.decide_shell(&request, notify) {
                Some(connection) => {
                    let handle = connection.into_raw();
                    let sent = sys::channel_write(channel, &shell_grant::reply(request.id, 0), &[handle]);
                    if sent.is_err() {
                        let _ = sys::close(handle);
                    }
                    sent
                }
                None => sys::channel_write(channel, &shell_grant::reply(request.id, Error::AccessDenied as i32), &[]),
            };
            if sent.is_err() {
                return;
            }
        }
    }
    /// The shell's `open NAME`: starts the app by its catalog name (or program) in the user's session, with the same
    /// grants as when it is chosen here. 0, or the Error it failed with as i32.
    fn open_from_shell(&mut self, request: &shell_grant::Request, channel: Handle) -> Option<i32> {
        self.refresh();
        let Some(entry) = self.available.iter().find(|e| e.command == request.reach || e.program == request.reach).cloned() else {
            println!("launcher: open {} from a shell (pid {}): no such app", request.reach, request.pid);
            return Some(Error::NotFound as i32);
        };
        println!("launcher: open {} from a shell (pid {})", entry.command, request.pid);
        // Only the browser takes an argument, a page to start at; anything else given one doesn't start.
        let argument = if request.argument.is_empty() {
            None
        } else if !oscar_launcher::browser_launch::accepts_argument(&entry.program, &request.argument) {
            println!("launcher: {} takes no such argument", entry.command);
            return Some(Error::InvalidArgs as i32);
        } else {
            Some(request.argument.clone())
        };
        let command = entry.command.clone();
        match self.queue_start(entry, argument, StartReply::Shell { channel, id: request.id }) {
            Ok(()) => None,
            Err(error) => {
                println!("launcher: {command} didn't start: {error:?}");
                Some(error as i32)
            }
        }
    }
    fn decide_shell(&mut self, request: &shell_grant::Request, notify: Handle) -> Option<OwnedHandle> {
        let reach = oscar_launcher::reach_word(&request.reach).filter(|reach| SHELL_REACHES.contains(reach))?;
        let (_, service, protocol) = reach_service(&reach)?;
        let standing = self.permissions().is_some_and(|text| shell_grant::standing::allows(&text, &request.reach));
        if !standing {
            // Where unixd says it came from: an SSH login and its address, the terminal, and its parents.
            let origin = oscar_launcher::Origin::parse(&request.argument);
            let decision = self.ask(notify, &reach, &request.command, origin.as_ref()).unwrap_or(Decision::Deny);
            println!("launcher: shell program {} (pid {}, {}) asked for {}: {decision:?}", request.command, request.pid,
                     if request.argument.is_empty() { "origin not given" } else { &request.argument }, request.reach);
            match decision {
                Decision::Deny => return None,
                Decision::Always => self.remember(&request.reach),
                Decision::Once => {}
            }
        } else {
            println!("launcher: shell program {} (pid {}) has {} by the standing grant", request.command, request.pid, request.reach);
        }
        let until = Deadline::from_now(Duration::from_secs(10));
        self.services.as_mut()?.connect(service, protocol, ENDPOINT_RIGHTS, until).ok().map(|connection| connection.endpoint)
    }
    /// settingsd, which keeps the standing grants with the desktop's other settings.
    fn settings(&mut self) -> Option<oscar_settingsd::client::Client> {
        let until = Deadline::from_now(Duration::from_secs(5));
        let connection = self.services.as_mut()?.connect(SETTINGS.1, SETTINGS.2, ENDPOINT_RIGHTS, until).ok()?;
        Some(oscar_settingsd::client::Client::new(connection.endpoint))
    }
    /// The user's standing grants, a line each.
    fn permissions(&mut self) -> Option<String> {
        let lines = self.settings()?.grants(Deadline::from_now(Duration::from_secs(5))).ok()?;
        Some(lines.join("\n"))
    }
    fn remember(&mut self, reach: &str) {
        let line = format!("shell {reach} allow");
        let saved = self.settings().is_some_and(|mut settings| settings.grant(&line, Deadline::from_now(Duration::from_secs(5))).is_ok());
        if !saved {
            println!("launcher: the standing grant for {reach} wasn't saved; it will be asked again");
        }
    }
    /// Puts the question in a window of its own and waits for the user, a little less long than the asker does.
    fn ask(&mut self, notify: Handle, reach: &Reach, command: &str, origin: Option<&oscar_launcher::Origin>) -> Result<Decision, BackendError> {
        let (ours, theirs) = sys::channel_create().map_err(|_| BackendError::Disconnected)?;
        sys::channel_write(self.windowd, LAUNCHER_CONNECT_CENTERED, &[theirs]).map_err(|_| BackendError::Disconnected)?;
        let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        let intl = Intl::new(&tags);
        let title = intl.format(&m::permission_title());
        let (width, height) = self.fit((PERMISSION_WIDTH, PERMISSION_HEIGHT));
        let backend = WindowBackend::open_shared(ours, width, height, &title, notify).map_err(|_| BackendError::Disconnected)?;
        let mut ui = Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text: self.text(), intl })?;
        let Some(prompt) = Permission::build(&mut ui, reach, command, origin) else { return Ok(Decision::Deny) };
        let until = sys::after_ms(shell_grant::ANSWER_MS - 2000);
        loop {
            if self.stop_requested() || sys::clock() >= until {
                return Ok(Decision::Deny);
            }
            let event = ui.wait(sys::after_ms(100))?;
            if let Some(decision) = prompt.handle(&event) {
                return Ok(decision);
            }
            // The power dialog goes over the question, which waits for it.
            if self.power_asked() {
                self.power_dialog(notify);
            }
        }
    }
    fn run_window(&mut self, notify: Handle) -> Result<Option<App>, BackendError> {
        self.refresh();
        self.publish();
        let (ours, theirs) = sys::channel_create().map_err(|_| BackendError::Disconnected)?;
        sys::channel_write(self.windowd, LAUNCHER_CONNECT_CENTERED, &[theirs])
            .map_err(|_| BackendError::Disconnected)?;
        let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
        let intl = Intl::new(&tags);
        let title = intl.format(&m::title());
        let (width, height) = self.fit((WIDTH, HEIGHT));
        let backend = WindowBackend::open_shared(ours, width, height, &title, notify)
            .map_err(|_| BackendError::Disconnected)?;
        let options = UiOptions {
            width,
            height,
            scale: Scale::ONE,
            text: self.text(),
            intl,
        };
        let mut ui = Ui::open(backend, options)?;
        let power = self.b.handle("power-menu");
        let actions = menu_actions(self.available.iter().filter(|app| !app.test).cloned(), power.is_some());
        let intl = Intl::new(&tags);
        let programs: Vec<_> = actions.iter().map(|action| match action {
            MenuAction::App(app) => Program { command: app.command.clone(), name: app.name.clone() },
            MenuAction::Restart => Program { command: "restart".into(), name: intl.format(&m::restart()) },
            MenuAction::ShutDown => Program { command: "shut down".into(), name: intl.format(&m::shut_down()) },
        }).collect();
        let mut launcher = Launcher::build(&mut ui, &programs);
        if self.b.value("touch") == Some("1") {
            launcher.finger_sized(&mut ui);
        }
        loop {
            if self.stop_requested() {
                return Ok(None);
            }
            match ui.wait(sys::after_ms(100))? {
                Event::Timeout => {}
                Event::Ready(_) => {}
                event => match launcher.handle(&mut ui, event) {
                    Outcome::Stay => {}
                    Outcome::Dismiss => return Ok(None),
                    Outcome::Launch(index) => {
                        let request: &[u8] = match &actions[index] {
                            MenuAction::App(app) => return Ok(Some(app.clone())),
                            MenuAction::Restart => b"rest",
                            MenuAction::ShutDown => b"poff",
                        };
                        if let Some(channel) = power {
                            let _ = sys::channel_write(channel, request, &[]);
                        }
                        return Ok(None);
                    }
                },
            }
            if self.hot_key_pressed() || self.power_asked() {
                return Ok(None);
            }
        }
    }

    /// Reads everything waiting on the window server channel without blocking: activation and
    /// close replies first, then what `heard` takes, then the next queued start.
    fn pump_windowd(&mut self) {
        let mut bytes = [0u8; 256];
        loop {
            let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
            match sys::channel_read(self.windowd, &mut bytes, &mut handles, 0) {
                Ok((n, count)) => {
                    for handle in &handles[..count] {
                        let _ = sys::close(*handle);
                    }
                    self.windowd_message(&bytes[..n]);
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(error) => {
                    self.fail_starts(error);
                    break;
                }
            }
        }
        self.advance_starts();
    }

    /// One message from the window server. `ACTV` is accepted only when an activation is in
    /// flight (stale replies from an earlier run are ignored); `SYNC` is accepted only when it
    /// echoes this run's nonce; `LAUNCHER_SYNC_CAP` marks a server that answers sync; the older
    /// server's fence `CLOS` opens the gate; another `CLOS` answers a shell close request.
    fn windowd_message(&mut self, message: &[u8]) {
        if let Some(found) = handshake::activation_reply(message) {
            if let Some((pending, found)) = self.activations.reply(found) {
                self.resolve_activation(pending, found);
            }
            return;
        }
        if message == LAUNCHER_SYNC_CAP {
            self.sync_capable = true;
            return;
        }
        if message.starts_with(handshake::SYNC_REPLY) {
            if self.activations.sync_reply(message) {
                self.advance_starts();
            }
            return;
        }
        if let Some(found) = handshake::close_reply(message) {
            // Only a CLOS after a complete old capability block (no sync marker) is the fallback
            // fence. A stale CLOS before any capability block must not open the gate; if the
            // running server is an old one that sends no capability block, starts fail closed.
            if self.activations.fence_reply() {
                self.advance_starts();
            } else {
                self.close_reply = Some(found);
            }
            return;
        }
        self.heard(message);
        // A legacy capability block (no sync marker): accept its CLOS fallback only on this
        // launcher's first service run, when the channel has no replies from an earlier run.
        // A restarted launcher facing a legacy server fails closed rather than risk a stale CLOS.
        if self.window_pointer && !self.sync_capable && self.service.start() == 1 {
            self.activations.older_server();
            self.advance_starts();
        }
    }

    /// Takes in what the window server says unasked: the hot key, or a program tapped on Home.
    fn heard(&mut self, message: &[u8]) -> bool {
        if message == LAUNCHER_HOT_KEY {
            self.pending_hot_key = true;
        } else if message == LAUNCHER_POWER_KEY {
            self.pending_power = true;
        } else if let Some(count) = message.strip_prefix(LAUNCHER_SURFACES)
            && let Ok(count) = <[u8; 4]>::try_from(count)
        {
            self.window_surfaces = Some(u32::from_le_bytes(count));
        } else if message == LAUNCHER_ADJUSTS {
            self.window_adjusts = true;
        } else if message == LAUNCHER_POINTER {
            self.window_pointer = true;
        } else if let Some(command) = message.strip_prefix(LAUNCHER_OPEN)
            && let Ok(command) = core::str::from_utf8(command)
        {
            // A few taps can wait behind a slow start. More than that is someone leaning on the screen.
            if self.pending_open.len() < 4 {
                self.pending_open.push(String::from(command));
            }
        } else {
            return false;
        }
        true
    }

    /// Whether the power button or the power key asked for the power dialog: powerd's `power-menu` and the window
    /// server, read through. `ok`, powerd's answer to a choice, needs nothing.
    fn power_asked(&mut self) -> bool {
        let mut bytes = [0u8; 256];
        if let Some(menu) = self.b.handle("power-menu") {
            while let Ok((n, _)) = sys::channel_read(menu, &mut bytes, &mut [], 0) {
                self.pending_power |= &bytes[..n] == POWER_ASK;
            }
        }
        self.pump_windowd();
        self.pending_power
    }

    /// The power dialog (oscar_launcher::PowerDialog), in a system window over everything, until the user chooses. Shut
    /// Down and Restart go to powerd as the menu's do; Cancel tells it nothing ends. powerd hears `show` once it's up,
    /// and powers off by itself if it doesn't. Another press while it's open keeps it open, and powerd hears so again.
    fn power_dialog(&mut self, notify: Handle) {
        self.pending_power = false;
        let Some(power) = self.b.handle("power-menu") else {
            println!("launcher: the power key asked for the power dialog, but this session has no power route");
            return;
        };
        let opened = (|| {
            let (ours, theirs) = sys::channel_create().map_err(|_| BackendError::Disconnected)?;
            sys::channel_write(self.windowd, LAUNCHER_CONNECT_SYSTEM, &[theirs]).map_err(|_| BackendError::Disconnected)?;
            let tags: Vec<&str> = self.tags.iter().map(String::as_str).collect();
            let intl = Intl::new(&tags);
            let title = intl.format(&m::power_title());
            let touch = self.b.value("touch") == Some("1");
            let (width, height) = self.fit((POWER_WIDTH, if touch { POWER_TOUCH_HEIGHT } else { POWER_HEIGHT }));
            let backend = WindowBackend::open_shared(ours, width, height, &title, notify).map_err(|_| BackendError::Disconnected)?;
            Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text: self.text(), intl })
        })();
        let mut ui = match opened {
            Ok(ui) => ui,
            Err(error) => {
                println!("launcher: the power dialog didn't open: {error:?}");
                return;
            }
        };
        let dialog = PowerDialog::build(&mut ui);
        if self.b.value("touch") == Some("1") {
            dialog.finger_sized(&mut ui);
        }
        // Drawn before powerd hears it's up.
        if let Err(error) = ui.frame() {
            println!("launcher: the power dialog didn't draw: {error:?}");
            return;
        }
        let _ = sys::channel_write(power, POWER_SHOWN, &[]);
        println!("launcher: power dialog shown");
        loop {
            if self.stop_requested() {
                return;
            }
            let event = match ui.wait(sys::after_ms(100)) {
                Ok(event) => event,
                Err(error) => {
                    println!("launcher: the power dialog closed: {error:?}");
                    return;
                }
            };
            if let Some(choice) = dialog.handle(&mut ui, &event) {
                println!("launcher: power dialog: {choice:?}");
                let _ = sys::channel_write(power, choice.request(), &[]);
                return;
            }
            if self.power_asked() {
                self.pending_power = false;
                println!("launcher: power dialog kept open for another press");
                let _ = sys::channel_write(power, POWER_SHOWN, &[]);
            }
        }
    }

    fn hot_key_pressed(&mut self) -> bool {
        self.pump_windowd();
        core::mem::take(&mut self.pending_hot_key)
    }

    /// Tells the window server what Home can show: this list, which is also what the window searches.
    fn publish(&mut self) {
        let mut message = LAUNCHER_APPS.to_vec();
        for app in self.available.iter().filter(|app| !app.test) {
            message.extend_from_slice(format!("{}\t{}\n", app.command, app.name).as_bytes());
        }
        if message != self.published && sys::channel_write(self.windowd, &message, &[]).is_ok() {
            self.published = message;
        }
    }

    /// Starts, or brings forward, what was tapped on Home.
    fn open_tapped(&mut self) {
        for command in core::mem::take(&mut self.pending_open) {
            let entry = self.available.iter().find(|entry| entry.command == command).cloned();
            if let Some(entry) = entry
                && let Err(error) = self.start(&entry)
            {
                println!("launcher: {} didn't start: {error:?}", entry.command);
            }
        }
    }
}

/// A running app's `picker` channel (oscar_file_chooser), and its first process, whose end ends it.
struct PickerClient {
    channel: Handle,
    leader: Handle,
    program: String,
}

/// The request the chooser is showing: whose, and the chooser's process and answer channel.
struct Picking {
    channel: Handle,
    id: u64,
    op: u32,
    chooser: Handle,
    answer: Handle,
    program: String,
}

/// A started process and the account it is charged to: its job (see the launcher's `jobs`).
struct Job {
    leader: Handle,
    account: Handle,
    program: String,
}

/// A view of `service` alone, for a program to connect through again when the service has restarted.
fn view(broker: &mut Client, service: &str, protocol: u32, until: Deadline) -> Option<OwnedHandle> {
    let rule = directory::Rule { name: String::from(service), protocol, rights: ENDPOINT_RIGHTS };
    broker.delegate(&[rule], until).ok().and_then(Client::into_endpoint)
}

/// A pack the image gives the launcher (desktop_graph.launcher_packs), mapped for the launcher's life: its files by name,
/// and a memory of its own for each one asked for, kept until the launcher has started a program or next waits
/// (`forget`). A program the kernel started has its own copy of its image, and a program given one has its own
/// handle, so a copy kept any longer would pin every program's image a second time, on a machine of 112 MB too.
struct ProgramPack {
    pack: Option<Handle>,
    at: u64,
    size: u64,
    index: Vec<(String, usize, usize)>,
    made: Vec<(String, Handle)>,
}
impl ProgramPack {
    fn open(b: &Bootstrap, role: &str) -> Option<Self> {
        let pack = b.handle(role)?;
        let size = sys::mem_size(pack).ok()?;
        let at = sys::vm_map(pack, 0, size, 0, dross_abi::vm::READ).ok()?;
        // SAFETY: mapped just now for `size` bytes, read-only, and kept mapped for the launcher's life.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
        let Some(files) = oscar_desktop::pack::unpack(bytes) else {
            println!("launcher: {role} is not a pack");
            let _ = sys::vm_unmap(at, size);
            return None;
        };
        let index = files.iter().map(|(name, data)| (String::from(*name), data.as_ptr() as usize - at as usize, data.len())).collect();
        Some(Self { pack: Some(pack), at, size, index, made: Vec::new() })
    }
    fn empty() -> Self {
        Self { pack: None, at: 0, size: 0, index: Vec::new(), made: Vec::new() }
    }
    fn has(&self, name: &str) -> bool {
        self.index.iter().any(|(n, ..)| n == name)
    }
    /// A memory holding file `at`: the pack's own pages where the file starts on one of an immutable pack (a boot
    /// module built with its files page-aligned, desktop_graph.pack's `align`), which the kernel and unixd then share
    /// a program's read-only segments with, or else a copy.
    fn copy(&self, at: usize) -> Option<Handle> {
        let (_, offset, length) = &self.index[at];
        let size = (*length as u64).next_multiple_of(4096).max(4096);
        if let Some(pack) = self.pack
            && *offset as u64 % 4096 == 0
            && *offset as u64 + size <= self.size
            && sys::mem_immutable(pack)
            && let Ok(slice) = sys::mem_slice(pack, *offset as u64, size)
        {
            return Some(slice);
        }
        let memory = sys::mem_create(size, 0).ok()?;
        let Ok(to) = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE) else {
            let _ = sys::close(memory);
            return None;
        };
        // SAFETY: the pack stays mapped at `self.at` and holds `length` bytes at `offset`; the new mapping holds `size`.
        unsafe { core::ptr::copy_nonoverlapping((self.at as usize + offset) as *const u8, to as *mut u8, *length) };
        let _ = sys::vm_unmap(to, size);
        Some(memory)
    }
    /// Gives up the memories made since the last time: what was started from them holds its own.
    fn forget(&mut self) {
        for (_, memory) in self.made.drain(..) {
            let _ = sys::close(memory);
        }
    }
    /// The memory for program `name`, made the first time it is asked for since `forget`.
    fn module(&mut self, name: &str) -> Option<Handle> {
        if let Some((_, memory)) = self.made.iter().find(|(n, _)| n == name) {
            return Some(*memory);
        }
        let at = self.index.iter().position(|(n, ..)| n == name)?;
        let memory = self.copy(at)?;
        self.made.push((String::from(name), memory));
        Some(memory)
    }
}

// Its main thread reached at most 16.9 KiB of stack on the VAIO (the memory census, 2026-12-12): 128 KiB on
// 32-bit, where the 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 128 << 10);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let pack = ProgramPack::open(&b, "programs-pack").unwrap_or_else(ProgramPack::empty);
    println!("launcher: {} programs in programs-pack", pack.index.len());
    let windowd = b.handle("windowd").expect("window server channel");
    let notify = sys::notify_create().expect("notification");
    sys::channel_bind(windowd, notify, 1 << WINDOW_SERVER_BIT).expect("bind window server");
    // Open/close and permission requests otherwise wait for the idle housekeeping timeout
    // (results/vaio-launch-latency). Wake on arrival, exactly like windowd, without polling faster.
    if let Some(channel) = b.handle("shell-grants") {
        sys::channel_bind(channel, notify, 1 << SHELL_BIT).expect("bind shell requests");
    }
    if let Some(menu) = b.handle("power-menu") {
        sys::channel_bind(menu, notify, 1 << POWER_BIT).expect("bind power menu");
    }
    if let Some(control) = b.handle("control") {
        sys::channel_bind(control, notify, 1 << CONTROL_BIT).expect("bind session control");
    }
    // Its own fonts: the image's fonts pack, or each font as `file/NAME`. Apps get theirs from the resource service.
    let mut font_bytes: Vec<&'static [u8]> = packed_fonts(&b).into_iter().map(|(_, font)| font).collect();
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
    let service = dross_rt::service::Service::from(&b);
    let start = service.start();
    let supervised = service.supervised();
    let mut nonce = [0u8; 16];
    nonce[..8].copy_from_slice(&sys::clock().to_le_bytes());
    nonce[8..].copy_from_slice(&start.to_le_bytes());
    let mut desktop = Desktop {
        pending_hot_key: false,
        pending_power: false,
        pending_open: Vec::new(),
        published: Vec::new(),
        window_surfaces: None,
        sync_capable: false,
        window_adjusts: false,
        window_pointer: false,
        stopping: false,
        b: &b,
        grants,
        // SAFETY: the bootstrap's handle, which only this uses. Run as a service, a later run reuses the same view,
        // whose request IDs must go on rising past the earlier run's (Client::resumed).
        services: b.handle("services").map(|h| {
            let endpoint = unsafe { OwnedHandle::from_raw(h) };
            if supervised { Client::resumed(endpoint) } else { Client::new(endpoint) }
        }),
        resources: None,
        windowd,
        font_bytes,
        tags,
        available: Vec::new(),
        running: Vec::new(),
        named: Vec::new(),
        jobs: Vec::new(),
        open_argument: None,
        activations: handshake::Activations::new(nonce),
        close_reply: None,
        browser_gpu_restart: None,
        pack,
        managed: Vec::new(),
        graphics_owned: Vec::new(),
        checked_exits: CheckedExits::default(),
        listed: String::new(),
        service,
        restarting: false,
        retired: Vec::new(),
        shipped_source: None,
        image_programs: None,
        image_programs_looked: None,
        notify,
        pickers: Vec::new(),
        new_picker: None,
        picking: None,
        toolkit: b.handle("toolkit"),
        toolkits: b.handle("toolkit").and_then(|toolkit| Some((dross_rt::toolkit::identity(toolkit)?, toolkit))).into_iter().collect(),
    };
    desktop.take_over();
    desktop.refresh();
    desktop.publish();
    println!("launcher: {} programs", desktop.available.len());
    // Stable program IDs also name commands containing spaces in init's word-based bootstrap.
    // A later run of the service is a shipped launcher taking over: the user's session goes on without `%start`.
    let first_run = desktop.service.start() == 1;
    for requested in b.value("start").into_iter().filter(|_| first_run).flat_map(|value| value.split(',')) {
        let entry = desktop.available.iter().find(|entry| entry.command == requested || entry.program == requested).cloned();
        if let Some(entry) = entry && let Err(error) = desktop.start(&entry) {
            println!("launcher: {} didn't start: {error:?}", entry.command);
        }
    }
    let mut next_look = sys::after_ms(LOOK_MS);
    desktop.advance_starts();
    let exit = loop {
        if desktop.stop_requested() {
            break 0;
        }
        desktop.pack.forget();
        match sys::notify_wait(notify, sys::after_ms(1000)) {
            Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(_) => break 1,
        }
        desktop.reap();
        desktop.shell_grants(notify);
        desktop.serve_pickers();
        // The disk may have come up since, or a program been shipped to it: Home shows it within a few seconds,
        // with no search opened first.
        if sys::clock() >= next_look {
            next_look = sys::after_ms(LOOK_MS);
            desktop.refresh();
            desktop.publish();
        }
        let pressed = desktop.hot_key_pressed();
        desktop.open_tapped();
        if desktop.power_asked() {
            desktop.power_dialog(notify);
            continue;
        }
        if !pressed {
            desktop.advance_starts();
            continue;
        }
        match desktop.run_window(notify) {
            Ok(Some(entry)) => {
                if let Err(error) = desktop.start(&entry) {
                    println!("launcher: {} didn't start: {error:?}", entry.command);
                }
            }
            // The menu closed for the power dialog.
            Ok(None) if desktop.pending_power => desktop.power_dialog(notify),
            Ok(None) => {}
            Err(error) => {
                // The window server has gone: the session is over.
                println!("launcher: {error:?}");
                break 0;
            }
        }
    };
    desktop.cancel_starts();
    if desktop.restarting && desktop.hand_over() {
        return exit;
    }
    if !desktop.stop_children() {
        return 1;
    }
    if let Some(control) = b.handle("control") {
        // No success reply can precede verified wait/close of every tracked child.
        let _ = sys::channel_write(control, &0i64.to_le_bytes(), &[]);
        println!("launcher: owned session children reaped PASS");
    }
    exit
}
