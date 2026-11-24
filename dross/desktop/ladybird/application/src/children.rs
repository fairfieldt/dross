//! Explicitly delegated, independently restartable Ladybird helper processes.
use dross_rt::{
    Error,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{Channel, Memory, Message, OwnedHandle, Process},
    protocol::{directory, gpu, schema},
    sys,
};
use std::{cell::RefCell, collections::BTreeMap};
#[path = "../../graphics/lifecycle.rs"]
mod graphics_lifecycle;

const COMPOSITOR: u32 = 1;
const REQUEST_SERVER: u32 = 2;
const IMAGE_DECODER: u32 = 3;
const WEB_CONTENT: u32 = 4;
const MEDIA_SERVER: u32 = 5;
const AUDIO_SERVER: u32 = 6;
const VIDEO_DECODER: u32 = 7;
const WEB_RTC: u32 = 8;
// The browser event-loop thread owns every directory RPC and child operation.
thread_local! { static CHILDREN: RefCell<Option<Children>> = const { RefCell::new(None) }; }

struct Children {
    images: BTreeMap<u32, Memory>,
    processes: BTreeMap<u64, Process>,
    graphics: Option<Graphics>,
    compositors: BTreeMap<u64, CompositorLifetime>,
    test_ganesh: bool,
    services: Option<directory::Client>,
    audio: Option<directory::Client>,
    microphone: Option<OwnedHandle>,
    microphone_process: Option<u64>,
    webdriver: Option<OwnedHandle>,
    bundle: Option<Memory>,
    ca_roots: Option<Memory>,
    ca_size: Option<u64>,
    resources: String,
    epoch: Option<u64>,
    next: u64,
}

struct CompositorLifetime {
    channel: Channel,
    hardware: bool,
    stop_sent: bool,
    retired: Option<i32>,
    confirmed: bool,
}

impl CompositorLifetime {
    fn retire(&mut self, process: &Process) -> Result<(), Error> {
        if self.confirmed { return Ok(()); }
        let mut warned = false;
        loop {
            let deadline = Deadline::from_now(Duration::from_secs(if warned { 30 } else { 10 }));
            let attempt = (|| {
                if !self.stop_sent && self.retired.is_none() {
                    match self.channel.try_send(Message::try_from_bytes(graphics_lifecycle::STOP)?) {
                        Ok(()) => self.stop_sent = true,
                        Err(error) if error.error == Error::PeerClosed => {},
                        Err(error) => return Err(error.error),
                    }
                }
                if self.retired.is_none() {
                    let message = self.channel.receive(deadline)?;
                    self.retired = Some(graphics_lifecycle::retired_status(message.bytes(), message.handle_count())
                        .ok_or(Error::InvalidArgs)?);
                }
                let status = process.wait_until(deadline)?;
                if status != i64::from(self.retired.unwrap()) { return Err(Error::InvalidArgs); }
                Ok(())
            })();
            match attempt {
                Ok(()) => {
                    self.confirmed = true;
                    println!("ladybird: compositor retired status={}", self.retired.unwrap());
                    return Ok(());
                }
                Err(error) if !self.hardware => {
                    // A software worker can be reaped after a fault, or stopped
                    // after its graceful deadline. This is explicitly not a
                    // successful rendering/retirement receipt.
                    let status = match process.wait_until(Deadline::IMMEDIATE) {
                        Ok(status) => status,
                        Err(Error::TimedOut | Error::ShouldWait) => {
                            sys::process_terminate(process.as_handle().as_raw(), 1)?;
                            process.wait_until(Deadline::from_now(Duration::from_secs(3)))?
                        }
                        Err(wait_error) => return Err(wait_error),
                    };
                    println!("ladybird: software compositor ended without retirement status={status} error={error:?}");
                    self.confirmed = true;
                    return Ok(());
                }
                Err(error) => {
                    if !warned {
                        eprintln!("ladybird: compositor GPU_CUSTODY_RETAINED; retirement unproven: {error:?}");
                        warned = true;
                    }
                    if !matches!(error, Error::ShouldWait | Error::TimedOut) {
                        // A fault, EOF without a receipt, or malformed proof is
                        // never converted into normal GPU retirement.
                        loop { std::thread::park(); }
                    }
                }
            }
        }
    }
}

struct Graphics {
    renderer: OwnedHandle,
    driver: OwnedHandle,
    factory: Option<OwnedHandle>,
}

impl Graphics {
    fn take(boot: &mut Bootstrap) -> Result<Option<Self>, Error> {
        let count = |name| boot.handles.iter().filter(|(key, _)| key == name).count();
        match (count("gpu"), count(gpu::VULKAN_DRIVER), count(gpu::FACTORY)) {
            (0, 0, 0) => Ok(None),
            (1, 1, 0 | 1) => Ok(Some(Self {
                renderer: take(boot, "gpu").unwrap(),
                driver: take(boot, gpu::VULKAN_DRIVER).unwrap(),
                factory: take(boot, gpu::FACTORY),
            })),
            _ => Err(Error::InvalidArgs),
        }
    }

    fn delegate(&self, bootstrap: &mut Message) -> Result<(), Error> {
        let source = self.factory.as_ref().unwrap_or(&self.renderer);
        let raw = gpu::connect(source.as_handle().as_raw())?;
        // CONNECT returns a new owned channel, never an alias of a live worker.
        grant(bootstrap, "gpu", unsafe { OwnedHandle::from_raw(raw) })?;
        grant(bootstrap, gpu::VULKAN_DRIVER, self.driver.try_duplicate(gpu::DRIVER_RIGHTS)?)?;
        if let Some(factory) = &self.factory {
            grant(bootstrap, gpu::FACTORY, factory.try_duplicate(dross_rt::abi::rights::ALL)?)?;
        }
        Ok(())
    }
}

fn take(boot: &mut Bootstrap, name: &str) -> Option<OwnedHandle> {
    let index = boot.handles.iter().position(|(key, _)| key == name)?;
    // Removing the bootstrap entry transfers its sole owner here.
    Some(unsafe { OwnedHandle::from_raw(boot.handles.swap_remove(index).1) })
}

pub fn install(boot: &mut Bootstrap) -> Result<(), Error> {
    CHILDREN.with(|state| {
        let mut state = state.borrow_mut();
        if state.is_some() {
            return Err(Error::Busy);
        }
        let mut images = BTreeMap::new();
        for (kind, name) in [
            (COMPOSITOR, "ladybird-compositor-image"),
            (REQUEST_SERVER, "ladybird-request-server-image"),
            (IMAGE_DECODER, "ladybird-image-decoder-image"),
            (WEB_CONTENT, "ladybird-web-content-image"),
            (MEDIA_SERVER, "ladybird-media-server-image"),
            (AUDIO_SERVER, "ladybird-audio-server-image"),
            (VIDEO_DECODER, "ladybird-video-decoder-image"),
            (WEB_RTC, "ladybird-web-rtc-image"),
        ] {
            if let Some(handle) = take(boot, name) {
                images.insert(kind, handle.try_into_memory().map_err(|error| error.error)?);
            }
        }
        *state = Some(Children {
            images,
            processes: BTreeMap::new(),
            graphics: Graphics::take(boot)?,
            compositors: BTreeMap::new(),
            test_ganesh: boot.value("ladybird-test-ganesh") == Some("1"),
            services: take(boot, "services").map(directory::Client::new),
            audio: take(boot, "audio-view").map(directory::Client::new),
            microphone: take(boot, "microphone"),
            microphone_process: None,
            webdriver: take(boot, "ladybird-webdriver"),
            bundle: take(boot, "ladybird-resources")
                .map(|handle| handle.try_into_memory().map_err(|error| error.error))
                .transpose()?,
            ca_roots: take(boot, "ladybird-ca-roots")
                .map(|handle| handle.try_into_memory().map_err(|error| error.error))
                .transpose()?,
            ca_size: boot.value_u64("ladybird-ca-roots-size"),
            resources: boot
                .value("ladybird-resource-root")
                .unwrap_or("resources")
                .to_owned(),
            epoch: boot
                .value_u64("boot-epoch")
                .or_else(|| boot.value_u64("epoch")),
            // Core's native Process adapter represents these opaque lifetime
            // IDs in pid_t. Keep them separate from the browser's own identity.
            next: 0x40000000,
        });
        Ok(())
    })
}

fn grant(message: &mut Message, name: &str, handle: OwnedHandle) -> Result<(), Error> {
    message.try_extend_bytes(format!("@{name}\n").as_bytes())?;
    message
        .try_push_handle(handle)
        .map_err(|failure| failure.error)
}

fn errno(error: Error) -> i64 {
    match error {
        Error::NotFound => -2,
        Error::AccessDenied => -13,
        Error::NoMemory => -12,
        Error::TimedOut => -110,
        Error::ShouldWait => -11,
        Error::InvalidArgs => -22,
        Error::NoResources => -24,
        Error::NotSupported => -95,
        Error::BadHandle => -9,
        _ => -5,
    }
}

impl Children {
    fn start(&mut self, kind: u32, arguments: &[&str]) -> Result<(u64, Channel), Error> {
        if kind == COMPOSITOR {
            // Upstream can restart a compositor directly after observing its
            // process exit. An exit alone does not retire the prior GPU work.
            for (id, lifetime) in &mut self.compositors {
                if lifetime.hardware {
                    lifetime.retire(self.processes.get(id).ok_or(Error::BadHandle)?)?;
                }
            }
        }
        let name = match kind {
            COMPOSITOR => "Ladybird Compositor",
            REQUEST_SERVER => "Ladybird RequestServer",
            IMAGE_DECODER => "Ladybird ImageDecoder",
            WEB_CONTENT => "Ladybird WebContent",
            MEDIA_SERVER => "Ladybird MediaServer",
            AUDIO_SERVER => "Ladybird AudioServer",
            VIDEO_DECODER => "Ladybird VideoDecoderServer",
            WEB_RTC => "Ladybird WebRTCClient",
            _ => return Err(Error::InvalidArgs),
        };
        let image = self.images.get(&kind).ok_or(Error::NotFound)?;
        let id = self.next;
        if id > i32::MAX as u64 {
            return Err(Error::NoResources);
        }
        let next = id + 1;
        let (local, remote) = Channel::pair()?;
        let mut bootstrap =
            Message::try_from_bytes(format!("program {name}\nresource-root /\n").as_bytes())?;
        grant(&mut bootstrap, "ladybird-control", remote.into_untyped())?;
        let compositor_lifetime = if kind == COMPOSITOR {
            let (channel, remote) = Channel::pair()?;
            grant(&mut bootstrap, "ladybird-graphics-control", remote.into_untyped())?;
            Some(CompositorLifetime { channel, hardware: self.graphics.is_some(), stop_sent: false, retired: None, confirmed: false })
        } else { None };
        if kind == COMPOSITOR && let Some(graphics) = &self.graphics {
            graphics.delegate(&mut bootstrap)?;
        }
        if kind == COMPOSITOR && self.test_ganesh {
            bootstrap.try_extend_bytes(b"ladybird-test-ganesh 1\n")?;
        }
        for argument in arguments {
            bootstrap.try_extend_bytes(format!("arg {argument}\n").as_bytes())?;
        }
        if let Some(epoch) = self.epoch {
            bootstrap.try_extend_bytes(format!("boot-epoch {epoch}\n").as_bytes())?;
        }
        if let Some(bundle) = &self.bundle {
            grant(
                &mut bootstrap,
                "ladybird-resources",
                bundle
                    .try_duplicate(
                        dross_rt::abi::rights::READ
                            | dross_rt::abi::rights::MAP
                            | dross_rt::abi::rights::TRANSFER
                            | dross_rt::abi::rights::DUPLICATE,
                    )?
                    .into_untyped(),
            )?;
        }
        if kind == REQUEST_SERVER
            && let Some(roots) = &self.ca_roots
        {
            grant(
                &mut bootstrap,
                "ladybird-ca-roots",
                roots
                    .try_duplicate(
                        dross_rt::abi::rights::READ
                            | dross_rt::abi::rights::MAP
                            | dross_rt::abi::rights::TRANSFER
                            | dross_rt::abi::rights::DUPLICATE,
                    )?
                    .into_untyped(),
            )?;
            if let Some(size) = self.ca_size {
                bootstrap
                    .try_extend_bytes(format!("ladybird-ca-roots-size {size}\n").as_bytes())?;
            }
        }
        if self.bundle.is_none() && kind != IMAGE_DECODER && dross_host::has_files() {
            let deadline = Deadline::from_now(Duration::from_secs(5));
            let mut files = dross_host::files(deadline).map_err(|_| Error::AccessDenied)?;
            let resources = files
                .open_directory_endpoint(&self.resources, false, deadline)
                .map_err(|_| Error::AccessDenied)?;
            grant(&mut bootstrap, "files", resources)?;
        }
        if kind == REQUEST_SERVER && self.bundle.is_some() && dross_host::has_files() {
            let disabled = arguments.contains(&"--http-disk-cache-mode=disabled")
                || arguments.windows(2).any(|pair| pair == ["--http-disk-cache-mode", "disabled"]);
            let requested = arguments.iter().find_map(|argument| argument.strip_prefix("--cache-path="))
                .or_else(|| arguments.windows(2).find(|pair| pair[0] == "--cache-path").map(|pair| pair[1]));
            if !disabled && let Some(requested) = requested {
                // LibWebView names paths within its private profile. Delegate
                // just this cache subtree, retaining its original disk location.
                let relative = requested.trim_start_matches('/');
                if !(relative == "cache" || relative.starts_with("cache/"))
                    || relative.split('/').any(|part| part.is_empty() || matches!(part, "." | ".."))
                {
                    return Err(Error::AccessDenied);
                }
                std::fs::create_dir_all(format!("/{relative}/tmp")).map_err(|_| Error::Io)?;
                let deadline = Deadline::from_now(Duration::from_secs(5));
                let mut files = dross_host::files(deadline).map_err(|_| Error::AccessDenied)?;
                let cache = files.open_directory_endpoint(relative, true, deadline).map_err(|_| Error::AccessDenied)?;
                grant(&mut bootstrap, "files", cache)?;
                bootstrap.try_extend_bytes(b"ladybird-cache-root /\n")?;
            }
        }
        if matches!(kind, REQUEST_SERVER | WEB_RTC)
            && let Some(services) = self.services.as_mut()
        {
            // Each connection has its own RPC sequence and is transferred once.
            // Missing services leave the request worker able to load local URLs.
            for (name, path, protocol) in [
                ("network-tcp", "net/connect", schema::PROTOCOL_NETWORK),
                ("network", "net/datagram", schema::PROTOCOL_NETWORK),
                ("resolver", "net/resolve", schema::PROTOCOL_RESOLVER),
            ] {
                if let Ok(connection) = services.connect(
                    path,
                    protocol,
                    directory::ENDPOINT_RIGHTS,
                    Deadline::from_now(Duration::from_secs(5)),
                ) {
                    grant(&mut bootstrap, name, connection.endpoint)?;
                }
            }
        }
        if kind == AUDIO_SERVER
            && let Some(audio) = self.audio.as_mut()
        {
            // A fresh directory conversation per worker survives restarts
            // without sharing RPC sequence numbers with a dead process.
            let rules = [directory::Rule {
                name: "audio".into(),
                protocol: schema::PROTOCOL_AUDIO,
                rights: directory::ENDPOINT_RIGHTS,
            }];
            let endpoint = audio
                .delegate(&rules, Deadline::from_now(Duration::from_secs(5)))
                .map_err(|_| Error::AccessDenied)?
                .into_endpoint()
                .ok_or(Error::BadHandle)?;
            grant(&mut bootstrap, "audio-view", endpoint)?;
        }
        let transfers_microphone = kind == AUDIO_SERVER && self.microphone.is_some();
        if kind == AUDIO_SERVER && let Some(microphone) = self.microphone.take() {
            // Transfer only an already authorized input endpoint. A terminated
            // capture worker must obtain a new grant before recording again.
            grant(&mut bootstrap, "microphone", microphone)?;
        }
        let process = launch::spawn(image.as_handle(), name, bootstrap, Default::default())
            .map_err(|failure| failure.error)?;
        self.next = next;
        self.processes.insert(id, process);
        if let Some(lifetime) = compositor_lifetime {
            self.compositors.insert(id, lifetime);
        }
        if transfers_microphone {
            self.microphone_process = Some(id);
        }
        Ok((id, local))
    }

    fn stop(&mut self, id: u64) -> Result<(), Error> {
        let process = self.processes.get(&id).ok_or(Error::NotFound)?;
        if let Some(lifetime) = self.compositors.get_mut(&id) {
            lifetime.retire(process)?;
            self.processes.remove(&id);
            self.compositors.remove(&id);
            return Ok(());
        }
        match process.wait_until(Deadline::IMMEDIATE) {
            Ok(_) => {}
            Err(Error::TimedOut | Error::ShouldWait) => {
                if let Err(error) = sys::process_terminate(process.as_handle().as_raw(), 0)
                    && process.wait_until(Deadline::IMMEDIATE).is_err()
                {
                    return Err(error);
                }
                process.wait_until(Deadline::from_now(Duration::from_secs(3)))?;
            }
            Err(error) => return Err(error),
        }
        self.processes.remove(&id);
        Ok(())
    }
}

/// Authority stays available while held here or by the live capture worker.
/// Restarting that worker cannot silently reacquire a microphone endpoint.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_has_microphone_authority() -> i32 {
    CHILDREN.with(|state| {
        let state = state.borrow();
        let Some(children) = state.as_ref() else { return 0 };
        i32::from(children.microphone.is_some() || children.microphone_process
            .and_then(|id| children.processes.get(&id))
            .is_some_and(|process| matches!(process.wait_until(Deadline::IMMEDIATE),
                Err(Error::TimedOut | Error::ShouldWait))))
    })
}

/// An explicitly delegated WebDriver channel; ordinary browser launches have none.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_webdriver_transport() -> i64 {
    CHILDREN.with(|state| {
        let state = state.borrow();
        let Some(endpoint) = state.as_ref().and_then(|children| children.webdriver.as_ref()) else {
            return -2;
        };
        endpoint.try_duplicate(directory::ENDPOINT_RIGHTS)
            .map_or_else(errno, |endpoint| i64::from(endpoint.into_raw().0))
    })
}

/// A fresh owned capability for the C++ resource implementation on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn ladybird_resource_bundle() -> i64 {
    CHILDREN.with(|state| {
        let state = state.borrow();
        let Some(bundle) = state.as_ref().and_then(|children| children.bundle.as_ref()) else {
            return -2;
        };
        bundle
            .try_duplicate(
                dross_rt::abi::rights::READ
                    | dross_rt::abi::rights::MAP
                    | dross_rt::abi::rights::TRANSFER
                    | dross_rt::abi::rights::DUPLICATE,
            )
            .map_or_else(errno, |memory| i64::from(memory.into_raw().0))
    })
}

/// Success transfers the returned control capability to the caller. The child
/// token remains owned here until stop; a startup failure transfers nothing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_child_start(kind: u32, child_id: *mut u64) -> i64 {
    unsafe { ladybird_child_start_with_args(kind, std::ptr::null(), 0, child_id) }
}

/// The argv strings are borrowed for this call and copied into the child's
/// bootstrap. They cannot add values or capabilities to that bootstrap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_child_start_with_args(
    kind: u32,
    argv: *const *const std::ffi::c_char,
    argc: usize,
    child_id: *mut u64,
) -> i64 {
    if child_id.is_null() {
        return -22;
    }
    unsafe {
        child_id.write(0);
    }
    if argc > 256 || (argc > 0 && argv.is_null()) {
        return -22;
    }
    let mut arguments = Vec::with_capacity(argc);
    for index in 0..argc {
        let pointer = unsafe { argv.add(index).read() };
        if pointer.is_null() {
            return -22;
        }
        let Ok(argument) = (unsafe { std::ffi::CStr::from_ptr(pointer) }).to_str() else {
            return -22;
        };
        if argument.len() > 8192 || argument.contains(['\n', '\r']) {
            return -22;
        }
        arguments.push(argument);
    }
    CHILDREN.with(|state| {
        let mut state = state.borrow_mut();
        let Some(children) = state.as_mut() else {
            return -2;
        };
        match children.start(kind, &arguments) {
            Ok((id, endpoint)) => {
                unsafe {
                    child_id.write(id);
                }
                i64::from(endpoint.into_raw().0)
            }
            Err(error) => errno(error),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_child_poll(id: u64, status: *mut i64) -> i32 {
    if status.is_null() {
        return -22;
    }
    CHILDREN.with(|state| {
        let state = state.borrow();
        let Some(process) = state
            .as_ref()
            .and_then(|children| children.processes.get(&id))
        else {
            return -2;
        };
        match process.wait_until(Deadline::IMMEDIATE) {
            Ok(code) => {
                unsafe {
                    status.write(code);
                }
                1
            }
            Err(Error::TimedOut | Error::ShouldWait) => 0,
            Err(error) => errno(error) as i32,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_child_stop(id: u64) -> i32 {
    CHILDREN.with(|state| {
        let mut state = state.borrow_mut();
        let Some(children) = state.as_mut() else {
            return -2;
        };
        children
            .stop(id)
            .map_or_else(|error| errno(error) as i32, |()| 0)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_child_wait(id: u64, deadline_ns: u64, status: *mut i64) -> i32 {
    if status.is_null() {
        return -22;
    }
    CHILDREN.with(|state| {
        let state = state.borrow();
        let Some(process) = state
            .as_ref()
            .and_then(|children| children.processes.get(&id))
        else {
            return -2;
        };
        match process.wait_until(Deadline::at_monotonic_ns(deadline_ns)) {
            Ok(code) => {
                unsafe {
                    status.write(code);
                }
                0
            }
            Err(error) => errno(error) as i32,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ladybird_child_terminate(id: u64, status: i32) -> i32 {
    CHILDREN.with(|state| {
        let mut state = state.borrow_mut();
        let Some(children) = state.as_mut() else { return -2; };
        let Some(process) = children.processes.get(&id) else { return -2; };
        if let Some(lifetime) = children.compositors.get_mut(&id) {
            return lifetime.retire(process).map_or_else(|error| errno(error) as i32, |()| 0);
        }
        match sys::process_terminate(process.as_handle().as_raw(), i64::from(status)) {
            Ok(()) => 0,
            Err(_) if process.wait_until(Deadline::IMMEDIATE).is_ok() => 0,
            Err(error) => errno(error) as i32,
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_child_info(
    id: u64,
    cpu_ns: *mut u64,
    mapped_bytes: *mut u64,
) -> i32 {
    if cpu_ns.is_null() || mapped_bytes.is_null() {
        return -22;
    }
    CHILDREN.with(|state| {
        let state = state.borrow();
        let Some(process) = state
            .as_ref()
            .and_then(|children| children.processes.get(&id))
        else {
            return -2;
        };
        match sys::process_info(process.as_handle().as_raw()) {
            Ok(info) => {
                unsafe {
                    cpu_ns.write(info.cpu_ns);
                    mapped_bytes.write(info.mapped_bytes);
                }
                0
            }
            Err(error) => errno(error) as i32,
        }
    })
}

pub fn shutdown() -> Result<(), Error> {
    CHILDREN.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(children) = state.as_mut() {
            for id in children.processes.keys().copied().collect::<Vec<_>>() {
                children.stop(id)?;
            }
        }
        state.take();
        Ok(())
    })
}
