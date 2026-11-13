//! Native RV64 desktop supervisor. The compositor receives a framebuffer and
//! channels; clients receive window channels, with no PCI or interrupt authority. Booted from a module bundle with
//! `oscar-terminal`, `unixd`, `unix-netd`, `unix-terminal-bridge` and `rootfs.tar`, its terminal is a shell on the Unix server;
//! with `oscar-launcher`, the other `oscar-*` modules and `*.ttf` fonts, it can start them. With `rv-net`, the board's
//! Ethernet has a DHCP lease; `serviced` and `dns-server`, a text file naming a DNS server, reach native programs too.
#![no_std]
#![no_main]
extern crate alloc;
mod seat_key;
mod test_disk;
mod assets;

use alloc::{format, string::String, vec};
use dross_abi::{personality, rights, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::{self, Builder},
    println, sys,
};
use oscar_desktop::{
    keyboard::ascii_key,
    protocol::{Input, KeyState, Message, Packet},
};
use oscar_desktop_native::window::Window;
dross_rt::main!(main);
const WINDOWD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_WINDOWD"));
const TRASH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_TRASH"));
const SANS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_FONT_SANS"));
const MONO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_FONT_MONO"));
fn main(boot: Handle) -> i32 {
    rv_gpu::run(boot, desktop)
}
/// A font for a client, which gets the only handle, and that one read-only.
fn font(bytes: &[u8]) -> Handle {
    let memory = image(bytes);
    let read = sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER).expect("font handle");
    sys::close(memory).unwrap();
    read
}
fn image(bytes: &[u8]) -> Handle {
    let len = (bytes.len() as u64 + 4095) & !4095;
    let memory = sys::mem_create(len, 0).expect("module allocation");
    let at = sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE).expect("module mapping");
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
    }
    sys::vm_unmap(at, len).unwrap();
    memory
}
/// Native gpud, owning the rings. Its present channel replaces the
/// in-process presenter, and it allocates the staging RAM the compositor gets.
struct Driver {
    process: Handle,
    /// A connection to gpud, from which each program on OpenGL gets one of its own.
    gpu: Handle,
    present: Handle,
    cursor: Handle,
    staging: Handle,
    scanout_token: u64,
}
/// Start native gpud with the explicit display and DMA handover.
fn start_driver(gpu: &mut rv_gpu::Framebuffer, boot: &dross_rt::bootstrap::Bootstrap, _system: Handle) -> Option<Driver> {
    let image = boot.handle("module/gpud")?;
    let grant = match gpu.grant_driver(boot) {
        Ok(grant) => grant,
        Err(error) => {
            println!("rv-desktop: GPU driver handover failed {error:?}; using CPU scanout");
            return None;
        }
    };
    let mut token = [0u8; 8];
    sys::random(&mut token).expect("scanout token");
    let scanout_token = u64::from_le_bytes(token);
    let (present, present_server) = sys::channel_create().unwrap();
    let (control, control_server) = sys::channel_create().unwrap();
    let (cursor, cursor_server) = sys::channel_create().unwrap();
    let (gpud, gpud_server) = sys::channel_create().unwrap();
    let dma = boot.handle("resource/dma-physical").expect("physical DMA authority");
    let handover = Builder::default()
        .value("program", "gpud")
        .value("arg", "cedar")
        .handle("mmio", grant.mmio)
        .value("mmio-bytes", &format!("{:#x}", grant.mmio_bytes))
        .handle("vram-resource", sys::dup(grant.vram_resource, rights::READ | rights::WRITE | rights::TRANSFER).unwrap())
        .value("vram-cpu", &format!("{:#x}", grant.vram_cpu))
        .value("vram-gpu", &format!("{:#x}", grant.vram_gpu))
        .value("vram-bytes", &format!("{:#x}", grant.vram_bytes))
        .value("vram-visible", &format!("{:#x}", rv_gpu::VRAM_APERTURE))
        .handle("interrupt", grant.interrupt)
        .handle("dma", sys::dup(dma, rights::READ | rights::WRITE | rights::TRANSFER).unwrap())
        .handle("control", control_server)
        .handle("present", present_server)
        .handle("cursor", cursor_server)
        .handle("client", gpud_server)
        .value("staging-bytes", &format!("{:#x}", grant.staging_bytes))
        .value("scanout-offset", &format!("{:#x}", grant.scanout_offset))
        .value("scanout-bytes", &format!("{:#x}", grant.staging_bytes))
        .value("scanout-token", &format!("{scanout_token:#x}"))
        .value("width", &format!("{}", gpu.width))
        .value("height", &format!("{}", gpu.height))
        .value("sclk-khz", &format!("{}", grant.sclk_khz))
        .send()
        .expect("gpud bootstrap");
    let process = sys::spawn(image, "gpud", Some(handover), u64::MAX).expect("spawn native gpud");
    let mut status = [0u8; 8];
    let mut handles = [Handle(0); 1];
    match sys::channel_read(control, &mut status, &mut handles, sys::after_ms(30000)) {
        Ok((8, 1)) if i64::from_le_bytes(status) == 0 => {}
        other => panic!("gpud did not come up: {other:?}"),
    }
    println!("rv-desktop: gpud serves Cedar PASS");
    Some(Driver { process, gpu: gpud, present, cursor, staging: handles[0], scanout_token })
}
struct Display {
    _gpu: Option<rv_gpu::Framebuffer>,
    presenter: Option<rv_gpu::Presenter>,
    driver: Option<Driver>,
    second: Option<u64>,
    pci: Option<rv_gpu::PciBroker>,
    physical: bool,
    audio: Option<rv_audio::service::Service>,
    audio_unproven: bool,
    memory: Handle,
    at: u64,
    len: u64,
    width: u32,
    height: u32,
    pitch: u32,
}
impl Display {
    fn new(mut gpu: Option<rv_gpu::Framebuffer>, authority: Option<Handle>, boot: &dross_rt::bootstrap::Bootstrap, system: Handle) -> Self {
        let platform = boot;
        let physical = gpu.is_some();
        let pci = gpu.as_ref().map(|gpu| gpu.pci_broker());
        let driver = gpu.as_mut().and_then(|gpu| start_driver(gpu, boot, system));
        // Coherent staging avoids per-pixel PCI writes. End-to-end evidence:
        // results/rv64/cedar-20261105/present-repeat-staged-1.log
        // results/rv64/cedar-20261105/present-repeat-cpu-1.log
        if let (Some(gpu), Some(authority), None) = (&mut gpu, authority, &driver) {
            if let Err(error) = gpu.prepare_staging(authority) {
                println!(
                    "rv-desktop: coherent GPU staging unavailable {error:?}; using CPU scanout"
                );
            } else {
                if let Err(error) = gpu.prepare_interrupts(boot) {
                    println!("rv-desktop: GPU interrupts unavailable {error:?}; polling fences");
                }
                gpu.start_cursor();
            }
        }
        let (mut audio, mut audio_unproven) = (None, false);
        if let (Some(gpu), Some(_)) = (&mut gpu, authority) {
            use rv_audio::service::{Service, StartError};
            match Service::start(platform, gpu) {
                Ok(service) => audio = Some(service),
                Err(StartError::Unavailable(error)) => {
                    println!("rv-desktop: HDMI audio unavailable {error:?}")
                }
                Err(StartError::Unproven(error)) => {
                    println!("rv-desktop: HDA stop {error:?}; display retained");
                    audio_unproven = true;
                }
            }
        }
        let (memory, len, width, height, pitch) = if let Some(g) = &gpu {
            (
                sys::dup(
                    g.memory(),
                    rights::READ
                        | rights::WRITE
                        | rights::MAP
                        | rights::TRANSFER
                        | rights::DUPLICATE,
                )
                .unwrap(),
                g.bytes(),
                g.width,
                g.height,
                g.pitch,
            )
        } else {
            // A check of the launcher's programs needs room for the largest: its window and frame.
            let (width, height) = if boot.handle("module/seat-test").is_some() || boot.handle("module/files-check").is_some() { (1280, 800) } else { (800, 600) };
            let len = (width * height * 4) as u64;
            let len = (len + 4095) & !4095;
            (sys::mem_create(len, 0).unwrap(), len, width, height, width)
        };
        let at = sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE).unwrap();
        // The GL compositor flips between this surface and the next.
        let second = match (&driver, &gpu) {
            (Some(_), Some(g)) => Some(sys::vm_map(g.second_surface(), 0, len, 0, vm::READ).unwrap()),
            _ => None,
        };
        let mut presenter = None;
        let memory = if let Some(driver) = &driver {
            sys::close(memory).unwrap();
            sys::dup(driver.staging, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE).unwrap()
        } else if let Some(staging) = gpu.as_ref().and_then(|gpu| gpu.staging_memory()) {
            let staging = sys::dup(
                staging,
                rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE,
            )
            .unwrap();
            presenter = Some(gpu.take().unwrap().serve_present());
            // The scanout mapping holds its own reference after closing this
            // duplicate. The compositor receives ordinary staging RAM only.
            sys::close(memory).unwrap();
            staging
        } else {
            memory
        };
        Self {
            _gpu: gpu,
            presenter,
            driver,
            second,
            pci,
            physical,
            audio,
            audio_unproven,
            memory,
            at,
            len,
            width,
            height,
            pitch,
        }
    }
    fn contains(&self, color: u32) -> bool {
        dross_rt::io::device_fence();
        let on = |base: u64| (0..self.height).step_by(16).any(|y| {
            (0..self.width).step_by(16).any(|x| unsafe {
                ((base + (y as u64 * self.pitch as u64 + x as u64) * 4) as *const u32)
                    .read_volatile()
                    & 0xffffff
                    == color
            })
        });
        let found = on(self.at) || self.second.is_some_and(on);
        dross_rt::io::device_fence();
        found
    }
    /// What scanout holds, as hex: a pixel in each `step`, one log line per row so that nothing else in the log breaks
    /// a row. Copied before any of it is printed, as a row takes the UART about 70 ms and the compositor goes on flipping.
    fn print_pixels(&self, label: &str, x: u32, y: u32, width: u32, height: u32, step: u32) {
        let width = width.min(self.width.saturating_sub(x));
        let height = height.min(self.height.saturating_sub(y));
        let (columns, rows) = (width / step, height / step);
        let mut pixels = vec![0u32; columns as usize * rows as usize];
        let (mut flips, mut was_second) = (0, None);
        dross_rt::io::device_fence();
        for row in 0..rows {
            // The surface on screen: the GL compositor flips between two, and draws on the one that isn't. Asked for each
            // row, as a flip during the copy would have the rest read from a frame being drawn.
            let second = self._gpu.as_ref().zip(self.second).is_some_and(|(gpu, _)| gpu.showing_second_surface());
            flips += u32::from(was_second.is_some_and(|was| was != second));
            was_second = Some(second);
            let base = if second { self.second.unwrap() } else { self.at };
            for column in 0..columns {
                let at = (y + row * step) as u64 * self.pitch as u64 + (x + column * step) as u64;
                pixels[(row * columns + column) as usize] = unsafe { ((base + at * 4) as *const u32).read_volatile() };
            }
        }
        dross_rt::io::device_fence();
        println!("{label} {columns} {rows} flips {flips}");
        for row in pixels.chunks(columns.max(1) as usize) {
            let mut line = String::with_capacity(row.len() * 3);
            for pixel in row {
                for digit in [pixel >> 20 & 15, pixel >> 12 & 15, pixel >> 4 & 15] {
                    line.push(char::from_digit(digit, 16).unwrap());
                }
            }
            println!("row {line}");
        }
    }
    fn print_shot(&self) {
        let step = if self.physical { 6 } else { 3 };
        self.print_pixels("shot", 0, 0, self.width, self.height, step);
    }
    fn wait_color(&self, color: u32) {
        let end = sys::after_ms(FRAME_BOUND_MS);
        while !self.contains(color) {
            assert!(
                sys::clock() < end,
                "compositor did not publish the shared surface"
            );
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(10_000_000));
        }
    }
}
impl Display {
    fn stop_driver(&mut self) -> bool {
        let Some(driver) = self.driver.take() else { return true; };
        let mut bytes = [0; 8];
        oscar_desktop_native::present::encode(&oscar_desktop_native::present::Request::Stop, &mut bytes).unwrap();
        let sent = sys::channel_write(driver.present, &bytes, &[]);
        let stopped = sent.and_then(|()| sys::process_wait(driver.process, sys::after_ms(5000)));
        if stopped == Ok(0) { println!("rv-desktop: gpud stopped its rings PASS"); }
        else { println!("rv-desktop: gpud stop failed: {stopped:?}"); }
        // The CONNECT authority is owned here too; release it after the bounded stop,
        // before dropping the process handle and the remaining delegated resources.
        for handle in [driver.gpu, driver.process, driver.present, driver.cursor, driver.staging] { let _ = sys::close(handle); }
        stopped == Ok(0)
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        self.stop_driver();
        if let Some(presenter) = self.presenter.take() { presenter.stop(); }
        sys::vm_unmap(self.at, self.len).unwrap();
        sys::close(self.memory).unwrap();
    }
}
/// A present can wait out the frame in progress and then its own. On Mesa's software
/// rasterizer under QEMU each takes seconds: results/rv64-gpu-20261106/glq-q*.log.
const FRAME_BOUND_MS: u64 = 30_000;
const LEFT_GUI: u8 = 0x08;
const LEFT_CTRL: u8 = 0x01;

/// Presses and releases the key that types `byte`, with `extra` HID modifiers held.
fn press_ascii(channel: Handle, byte: u8, extra: u8) {
    try_press_ascii(channel, byte, extra).expect("bootstrap seat input");
}
fn try_press_ascii(channel: Handle, byte: u8, extra: u8) -> Result<(), Error> {
    if let Some((usage, shift)) = ascii_key(byte) {
        let modifiers = extra | if shift { 0x02 } else { 0 };
        for state in [KeyState::Press, KeyState::Release] {
            try_send_input(channel, Input::SeatKey { usage, state, modifiers })?;
        }
    }
    Ok(())
}
fn type_text(input: Handle, text: &str) {
    try_type_text(input, text).expect("bootstrap seat text");
}
fn try_type_text(input: Handle, text: &str) -> Result<(), Error> {
    for byte in text.bytes() {
        try_press_ascii(input, byte, 0)?;
    }
    Ok(())
}
fn send_input(channel: Handle, input: Input) {
    try_send_input(channel, input).expect("bootstrap seat input");
}
fn try_send_input(channel: Handle, input: Input) -> Result<(), Error> {
    let bytes = Packet::new(0, 0, Message::Input(input))
        .encode()
        .map_err(|_| Error::InvalidArgs)?;
    sys::channel_write(channel, &bytes, &[])
}
/// A closed compositor is a failed session, but its remaining services still
/// need the same bounded stop/reclamation path as an ordinary desktop exit.
fn finish_child(process: Handle, label: &str) -> Result<(i64, bool), Error> {
    let ended = sys::process_wait(process, sys::after_ms(5000));
    println!("rv-desktop: {label} ended {ended:?}");
    match ended {
        Ok(code) => Ok((code, false)),
        Err(Error::TimedOut | Error::ShouldWait) => {
            let stop = sys::process_terminate(process, 1);
            println!("rv-desktop: {label} stop request {stop:?}");
            let ended = sys::process_wait(process, sys::after_ms(5000));
            println!("rv-desktop: {label} stopped {ended:?}");
            ended.map(|code| (code, true))
        }
        Err(error) => Err(error),
    }
}
fn frame(window: &mut Window, color: u32) {
    let (w, h) = window.dimensions();
    window.present(&vec![color; (w * h) as usize]).unwrap();
    let end = sys::after_ms(FRAME_BOUND_MS);
    while !window.can_present() {
        window.poll(end).expect("shared frame acknowledgement");
    }
}
fn desktop(gpu: Option<rv_gpu::Framebuffer>, resources: rv_gpu::BootResources) -> i32 {
    println!("rv-desktop: build {}", option_env!("DROSS_BUILD_SHA").unwrap_or("unknown"));
    dma_checks(resources);
    let disk_root = resources.platform.handle("module/nvme-root").is_some();
    let rust_tools = resources.platform.handle("module/six-tools").is_some();
    assert!(!rust_tools || !disk_root, "RAM tools require the RAM runtime root");
    let mounted_files = disk_root || rust_tools;
    assert!(!disk_root || resources.platform.handle("module/rootfs.tar").is_none(), "NVMe root must not have a RAM archive fallback");
    // This boot starts one supervisor. Record its actual identity before it
    // creates services; names are never authority for the shutdown gate.
    let supervisor_pid = mounted_files.then(|| {
        let tasks = live_tasks(resources.system).expect("initial native tasks");
        log_tasks("initial", &tasks);
        assert_eq!(tasks.len(), 1, "NVMe-root supervisor must start alone");
        tasks[0].pid
    });
    // The broker and filesystem are native: neither needs Unixd or graphics.
    let mut services = start_services(resources.platform);
    let mut files = if mounted_files {
        let admin = services.as_mut().and_then(|services| services.files.take());
        let files = start_files(resources.platform, gpu.as_ref().map(|gpu| gpu.pci_broker()), admin);
        if files.is_none() {
            if let Some(services) = services { services.stop(); }
            println!("rv-desktop: required NVMe filesystem unavailable FAIL");
            return 1;
        }
        files
    } else { None };
    let assets = resources.platform.handle("module/quake-assets").map(|_| {
        assets::Assets::start(resources.platform, services.as_mut().and_then(|s| s.assets.take()).expect("asset broker authority"))
    });
    // Register/mount root before gpud, GL's loader or a terminal can ask for it.
    let unix = match start_unix(resources.platform, resources.system, files.as_ref().filter(|_| mounted_files), if disk_root { "/" } else { "/disk" }) {
        Ok(Some(unix)) => Some(unix),
        Ok(None) if !mounted_files => None,
        outcome => {
            println!("rv-desktop: required Unix root startup failed {outcome:?}");
            if let Some(assets) = assets { assert!(assets.stop(), "asset startup cleanup"); }
            if let Some(services) = services { services.stop(); }
            if let Some(files) = files { files.stop(); }
            return 1;
        }
    };
    if rust_tools && let Err(error) = prepare_rust_sources(resources.system) {
        println!("rv-desktop: pinned Rust source setup failed {error:?}");
        if let Some(unix) = unix { unix.stop(); }
        if let Some(assets) = assets { assert!(assets.stop(), "asset source setup cleanup"); }
        if let Some(services) = services { services.stop(); }
        if let Some(files) = files { files.stop(); }
        return 1;
    }
    let mut display = Display::new(gpu, resources.dma, resources.platform, resources.system);
    let headless = !display.physical;
    let (input, seat) = sys::channel_create().unwrap();
    let (control, lifetime) = sys::channel_create().unwrap();
    let (probe, probe_server) = sys::channel_create().unwrap();
    let (app, app_server) = sys::channel_create().unwrap();
    let (gl_window, gl_window_server) = sys::channel_create().unwrap();
    // Mesa's software rasterizer allocates far more than the GPU driver does.
    let software_gl = !display.physical && resources.platform.handle("module/oscar-windowd-gl").is_some();
    let account = sys::account_create(resources.system, if software_gl { 1 << 30 } else { 256 << 20 }).expect("desktop budget");
    // The headless check's other terminals.
    let mut more_windows = alloc::vec::Vec::new();
    let mut more_windows_far = alloc::vec::Vec::new();
    if headless {
        for name in ["client/second", "client/third"] {
            let (ours, theirs) = sys::channel_create().unwrap();
            more_windows.push(ours);
            more_windows_far.push((name, theirs));
        }
    }
    // The launcher's private channel, when the bundle has one: Super-Space opens it.
    let launcher = resources.platform.handle("module/oscar-launcher").map(|image| {
        let (ours, theirs) = sys::channel_create().unwrap();
        (ours, theirs, image)
    });
    let setup = |dup: bool| {
        let same = rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER | rights::DUPLICATE;
        let own = |handle: Handle| if dup { sys::dup(handle, same).unwrap() } else { handle };
        let mut setup = Builder::default()
            .handle(
                "display",
                sys::dup(display.memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER).unwrap(),
            )
            .handle("input", own(seat))
            .handle("control", own(lifetime))
            .handle("client/probe", own(probe_server))
            .handle("client/trash", own(app_server))
            .handle("client/gl", own(gl_window_server))
            .value("width", &format!("{}", display.width))
            .value("height", &format!("{}", display.height))
            .value("stride", &format!("{}", display.pitch))
            .value("format", "bgr");
        for (name, far) in &more_windows_far {
            setup = setup.handle(name, own(*far));
        }
        if let Some((ours, _, _)) = &launcher {
            setup = setup.handle("launcher", own(*ours));
        }
        if let Some(presenter) = &display.presenter {
            setup = setup.handle("present", presenter.client());
            if let Some(cursor) = presenter.cursor_client() {
                setup = setup.handle("cursor", cursor);
            }
        }
        if let Some(driver) = &display.driver {
            setup = setup.handle("present", sys::dup(driver.present, rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER).unwrap());
            setup = setup.handle("cursor", sys::dup(driver.cursor, rights::READ | rights::WRITE | rights::WAIT | rights::TRANSFER).unwrap());
        }
        setup
    };
    let server = start_gl_compositor(&display, resources.platform, resources.system, account, || setup(true)).inspect(|_| {
        // The compositor holds its own duplicates; a client must see it go.
        for handle in [seat, lifetime, probe_server, app_server, gl_window_server] {
            sys::close(handle).unwrap();
        }
        for (_, far) in &more_windows_far {
            sys::close(*far).unwrap();
        }
        if let Some((ours, _, _)) = &launcher {
            sys::close(*ours).unwrap();
        }
    }).unwrap_or_else(|| {
        let module = image(WINDOWD);
        let server = bootstrap::spawn_in(account, module, "oscar-windowd", setup(false), u64::MAX).expect("spawn compositor");
        sys::close(module).unwrap();
        server
    });
    {
        let mut window = Window::open(probe, 320, 200, "Window").expect("shared window creation");
        for color in [0x1472a6, 0xf28419] {
            frame(&mut window, color);
            display.wait_color(color);
        }
    }
    println!("rv-desktop: shared-window snapshots and framebuffer presentation PASS");
    let (ready, ready_child) = sys::channel_create().unwrap();
    let width = if headless { 640 } else { 1000 };
    let height = if headless { 440 } else { 700 };
    let setup = Builder::default()
        .handle("window", app)
        .handle("ready", ready_child)
        .handle("file/NotoSans-Regular.ttf", font(SANS))
        .handle("file/NotoSansMono-Regular.ttf", font(MONO))
        .value("width", &format!("{width}"))
        .value("height", &format!("{height}"));
    let mut bridge = None;
    let mut network = None;
    let client = if resources.platform.handle("module/oscar-terminal").is_some() {
        network = start_network(resources.platform, resources.system, services.as_mut());
        if headless {
            // Later checks need the link: it has no DHCP to wait for.
            if let Some(net) = network.as_mut() {
                let mut bytes = [0; 16];
                sys::channel_read(net.report, &mut bytes, &mut [], sys::after_ms(if software_gl { 120_000 } else { 10_000 })).expect("network ready");
                sys::close(net.report).unwrap();
                net.report = Handle(0);
            }
        }
        let (client, shell) = start_terminal(resources.platform, account, setup, width, height);
        bridge = Some(shell);
        client
    } else {
        let module = image(TRASH);
        let client = bootstrap::spawn_in(account, module, "trash", setup, u64::MAX)
            .expect("spawn native terminal");
        sys::close(module).unwrap();
        client
    };
    let mut response = [0; 16];
    assert_eq!(
        // Softpipe's first frame can take much longer than the GPU's, on a machine that's itself emulated.
        sys::channel_read(ready, &mut response, &mut [], sys::after_ms(if software_gl { 120_000 } else { 10_000 })).unwrap(),
        (5, 0)
    );
    assert_eq!(&response[..5], b"ready");
    sys::close(ready).unwrap();
    println!("rv-desktop: native terminal first frame acknowledged PASS");
    if !mounted_files {
        let admin = services.as_mut().and_then(|services| services.files.take());
        files = start_files(resources.platform, display.pci.clone(), admin);
    }
    let launcher = launcher.map(|(_, windowd, image)| start_launcher(resources.platform, image, windowd, display.driver.as_ref().map(|d| d.gpu), network.as_mut()));
    let launched = launcher.is_some();
    let mut seat_lines = resources.platform.handle("module/seat-test").map(|_| SeatLines(String::new()));
    // Runs on the board too, where it ends the boot in place of the serial loop.
    let checking = resources.platform.handle("module/files-check").is_some();
    if let (true, None) = (checking, &files) {
        // The launcher says why it has no `files` for a program: before this line if it didn't hang.
        launch(input, "notepad");
        println!("rv-desktop: files-check no files: notepad asked 20 s ago");
    }
    if let (true, Some(files)) = (checking, &files) {
        pause(10);
        files_check(input, files);
    }
    let mut session_failed = false;
    let mut terminal_expected_exit = 0;
    if headless && bridge.is_some() && seat_lines.is_none() && !checking {
        // The QEMU check: keys through the seat, to a shell on the PTY, whose output reaches the console.
        // ash discards what's typed before its first prompt.
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10000));
        type_text(input, "uname -m > /dev/console\r");
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5000));
        if launched {
            // More terminals, each stepped from the last: desktop/core/src/server.rs. Each way of ending closes only
            // that one: the Quit button in the panel of desktop/trash/src/lib.rs, the window's close box, and failing.
            let mut more = [(0, Handle(0), Handle(0)); 2];
            for (i, window) in more_windows.into_iter().enumerate() {
                let setup = Builder::default()
                    .handle("window", window)
                    .handle("file/NotoSans-Regular.ttf", font(SANS))
                    .handle("file/NotoSansMono-Regular.ttf", font(MONO))
                    .value("width", &format!("{width}"))
                    .value("height", &format!("{height}"));
                let (terminal, shell) = start_terminal(resources.platform, account, setup, width, height);
                more[i] = (26 * (i as i32 + 1), terminal, shell);
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5000));
            }
            let [(second_at, second, second_shell), (third_at, third, third_shell)] = more;
            click(input, 78 + third_at + 3 + 330 + 32, 42 + third_at + 24 + height as i32 - 38 + 13);
            assert_eq!(sys::process_wait(third, sys::after_ms(10000)), Ok(0), "Quit closes its terminal");
            assert_eq!(sys::process_wait(third_shell, sys::after_ms(10000)), Ok(0), "Quit hangs up its shell");
            println!("rv-desktop: Quit closed a terminal, desktop up");
            click(input, 78 + second_at + width as i32 + 6 - 21 + 8, 42 + second_at + 12);
            assert_eq!(sys::process_wait(second, sys::after_ms(10000)), Ok(0), "terminal closes");
            assert_eq!(sys::process_wait(second_shell, sys::after_ms(10000)), Ok(0), "close hangs up its shell");
            println!("rv-desktop: terminal closed, desktop up");
            for process in [second, second_shell, third, third_shell] {
                sys::close(process).unwrap();
            }
            sys::process_terminate(client, 1).unwrap();
            assert_eq!(sys::process_wait(client, sys::after_ms(10000)), Ok(1), "terminal fails");
            terminal_expected_exit = 1;
            println!("rv-desktop: terminal failed, desktop up");
            for program in ["chat", "terminal", "doom"] {
                press_ascii(input, b' ', LEFT_GUI);
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5000));
                type_text(input, program);
                type_text(input, "\r");
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10000));
                if program == "terminal" {
                    type_text(input, "uname -n > /dev/console\r");
                    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(5000));
                }
            }
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(40000));
    }
    // Native USB and the granted UART both feed the existing seat channel.
    // Ctrl-D exits the supervisor; other ASCII input presses the key that types it. A terminal that closes ends only itself.
    if (!headless || seat_lines.is_some()) && !checking {
        let mut uart = Uart::new(resources);
        // DROSS_RV_USB_DISK at build time: disks attach too, to measure input during that under the desktop.
        let start = if option_env!("DROSS_RV_USB_DISK").is_some() { rv_gpu::UsbHost::start_storage_on } else { rv_gpu::UsbHost::start_on };
        let mut usb = resources.dma.filter(|_| !headless).map(|_| {
            start(
                resources.platform,
                display.pci.clone().expect("display PCI broker"),
                Some(input),
                display.width,
                display.height,
            )
        });
        println!("rv-desktop: native terminal ready; serial input enabled, Ctrl-D stops");
        let sound = display.audio.as_ref().and_then(|audio| audio.connect().ok());
        let mut sounding = false;
        run_gl_check(&display, resources.platform, gl_window);
        // DROSS_RV_USB_SOAK=CYCLES at build time: USB devices come and go under the running desktop, which then stops.
        let cycles = option_env!("DROSS_RV_USB_SOAK").and_then(|cycles| cycles.parse().ok());
        let mut soak_finished = false;
        let mut soak = usb.as_mut().zip(cycles).map(|(usb, cycles)| rv_gpu::hotplug::Soak::new(usb, cycles));
        loop {
            if let Some(sound) = sound {
                let mut bytes = [0; audiod::MESSAGE_BYTES];
                if let Ok((audiod::MESSAGE_BYTES, 0)) = sys::channel_read(sound, &mut bytes, &mut [], 0) {
                    sounding = false;
                    println!(
                        "rv-desktop: audio clip status {}, frames {}",
                        i32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                        u32::from_le_bytes(bytes[16..20].try_into().unwrap())
                    );
                }
            }
            if let Some(network) = &mut network {
                network.poll_ready();
            }
            if let Some(usb) = &mut usb {
                usb.poll();
                if let Some(passed) = soak.as_mut().and_then(|soak| soak.tick(usb)) {
                    println!("rv-desktop: USB soak {} usage {:?}", if passed { "PASS" } else { "FAIL" }, usb.usage());
                    soak = None;
                    soak_finished = true;
                }
                usb.wait(sys::clock());
            }
            let bits = match sys::notify_wait(uart.notify, sys::after_ms(10)) {
                Ok(bits) => bits,
                Err(Error::TimedOut | Error::ShouldWait) => 0,
                Err(e) => panic!("UART wait: {e:?}"),
            };
            let mut stop = soak_finished;
            for _ in 0..64 {
                let Some(byte) = uart.read() else { break };
                if byte == 4 {
                    stop = true;
                    break;
                }
                if let Some(lines) = &mut seat_lines {
                    if let Err(error) = lines.byte(byte, input, &display) {
                        println!("rv-desktop: seat input closed {error:?}; stopping failed session");
                        session_failed = true;
                        stop = true;
                        break;
                    }
                    continue;
                }
                // Ctrl-G plays one quiet check clip through the audio service.
                if let (7, Some(sound), false) = (byte, sound, sounding) {
                    let clip = audiod::pcm::tone(24000).expect("audio check clip");
                    sounding = rv_audio::service::send_clip(sound, 1, &clip).is_ok();
                }
                if let Err(error) = try_press_ascii(input, byte, 0) {
                    println!("rv-desktop: serial input closed {error:?}; stopping failed session");
                    session_failed = true;
                    stop = true;
                    break;
                }
            }
            if bits != 0 {
                sys::irq_ack(uart.irq).unwrap();
            }
            if stop {
                break;
            }
        }
        if let Some(usb) = usb {
            println!("rv-desktop: USB input observations {:?}", usb.seen());
            usb.stop();
        }
        if let Some(sound) = sound {
            sys::close(sound).unwrap();
        }
    }
    // Managed renderers need the compositor while they acknowledge close.
    // Keep every display owner alive until the launcher proves its children drained.
    if let Some(launcher) = launcher {
        if !launcher.stop() {
            core::mem::forget(display);
            if mounted_files { recovery_hold(resources.system, "launcher stop unproved"); }
            return 1;
        }
    }
    if let Err(error) = sys::close(control) {
        println!("rv-desktop: compositor control close {error:?}");
        session_failed = true;
    }
    for (process, label, expected_exit) in [(server, "compositor", 0), (client, "terminal", terminal_expected_exit)] {
        match finish_child(process, label) {
            Ok((code, forced)) => session_failed |= code != expected_exit || forced,
            Err(error) => {
                println!("rv-desktop: {label} stop unproved {error:?}");
                core::mem::forget(display);
                recovery_hold(resources.system, "compositor/terminal stop unproved");
            }
        }
        sys::close(process).unwrap();
    }
    sys::close(input).unwrap();
    if let Some(bridge) = bridge {
        match finish_child(bridge, "PTY bridge") {
            Ok((code, forced)) => session_failed |= code != 0 || forced,
            Err(error) => {
                println!("rv-desktop: PTY bridge stop unproved {error:?}");
                core::mem::forget(display);
                recovery_hold(resources.system, "PTY bridge stop unproved");
            }
        }
        sys::close(bridge).unwrap();
    }
    // HDA ends before gpud/AFMT rollback; all Linux consumers end before root.
    if let Some(audio) = display.audio.take() {
        if audio.stop().is_err() { display.audio_unproven = true; }
    }
    if display.audio_unproven || !display.stop_driver() {
        core::mem::forget(display);
        if mounted_files { recovery_hold(resources.system, "audio/GPU stop unproved"); }
        return 1;
    }
    let network_clean = network.is_none_or(|network| network.stop());
    if assets.is_some_and(|assets| !assets.stop()) {
        core::mem::forget(display);
        recovery_hold(resources.system, "asset service stop unproved");
    }
    if let Some(supervisor) = supervisor_pid {
        let mut allowed = vec![supervisor];
        for process in [unix.as_ref().map(|unix| unix.process), services.as_ref().map(|services| services.process),
                        files.as_ref().map(|files| files.fsd), files.as_ref().map(|files| files.nvmed)].into_iter().flatten() {
            allowed.push(sys::process_info(process).expect("owned service identity").pid);
        }
        if !clients_stopped(resources.system, &allowed) || !network_clean {
            core::mem::forget(display);
            recovery_hold(resources.system, "client/network stop unproved");
        }
    } else if !network_clean {
        core::mem::forget(display);
        return 1;
    }
    if let Some(unix) = unix { unix.stop(); }
    if let Some(services) = services { services.stop(); }
    let files_clean = files.is_none_or(|files| files.stop());
    let end = sys::after_ms(5_000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < end {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(10_000_000));
    }
    let charge = sys::account_info(account).unwrap()[0];
    println!("rv-desktop: desktop account charge {charge}");
    sys::close(account).unwrap();
    if !files_clean || charge != 0 {
        core::mem::forget(display);
        if mounted_files { recovery_hold(resources.system, "storage/account stop unproved"); }
        return 1;
    }
    println!("rv-desktop: compositor, terminal and surface reclamation PASS");
    if session_failed { 1 } else { 0 }
}
/// SYSTEM_EXIT also requests the Unix server's unmount. An unproved client or
/// device stop must instead leave this owner and its services alive for the
/// controller's bounded powered-reset recovery; never report a successful halt.
fn recovery_hold(system: Handle, reason: &str) -> ! {
    println!("rv-desktop: recovery hold: {reason} FAIL; controlled reset required");
    if let Ok(tasks) = live_tasks(system) { log_tasks("recovery hold", &tasks); }
    loop { dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1)); }
}
/// TASK_NEXT lists only processes with live threads. Absence is not a claim
/// that every exited process was waited/reaped; owned children are waited above.
fn live_tasks(system: Handle) -> Result<alloc::vec::Vec<dross_abi::task::Snapshot>, Error> {
    let mut tasks = alloc::vec::Vec::new();
    let mut after = 0;
    loop {
        let mut task = dross_abi::task::Snapshot::default();
        let next = sys::raw(dross_abi::sys::TASK_NEXT, [system.0 as u64, after, &mut task as *mut _ as u64, 0, 0, 0])?;
        if next == 0 { return Ok(tasks); }
        if next <= after || tasks.len() >= 512 { return Err(Error::OutOfRange); }
        tasks.push(task);
        after = next;
    }
}
fn log_tasks(stage: &str, tasks: &[dross_abi::task::Snapshot]) {
    println!("rv-desktop: live task snapshot {stage}: {}", tasks.len());
    for task in tasks {
        println!("rv-desktop: task {stage}: {task:?}");
    }
}
fn clients_stopped(system: Handle, allowed: &[u64]) -> bool {
    let end = sys::after_ms(FRAME_BOUND_MS);
    let mut before = true;
    loop {
        let tasks = match live_tasks(system) {
            Ok(tasks) => tasks,
            Err(error) => { println!("rv-desktop: task snapshot failed {error:?}"); return false; }
        };
        if before { log_tasks("before root unmount wait", &tasks); before = false; }
        if tasks.iter().all(|task| allowed.contains(&task.pid)) {
            log_tasks("after root unmount wait", &tasks);
            println!("rv-desktop: no live clients before root unmount PASS");
            return true;
        }
        if sys::clock() >= end { log_tasks("root unmount wait timeout", &tasks); return false; }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(100));
    }
}
/// The compositor on the GPU, when the bundle carries it and gpud is up. Anything
/// short of its first flip leaves the CPU compositor to take over the same channels.
fn start_gl_compositor(display: &Display, boot: &dross_rt::bootstrap::Bootstrap, system: Handle, account: Handle, setup: impl FnOnce() -> Builder) -> Option<Handle> {
    // No GPU driver means QEMU: Mesa's software rasterizer, checked pixel by pixel.
    if display.physical && display.driver.is_none() {
        return None;
    }
    let image = boot.handle("module/oscar-windowd-gl")?;
    let gpu = match &display.driver {
        Some(driver) => match dross_rt::protocol::gpu::connect(driver.gpu) {
            Ok(gpu) => Some(gpu),
            Err(error) => {
                println!("rv-desktop: no gpud connection for the GL compositor: {error:?}; using the CPU compositor");
                return None;
            }
        },
        None => None,
    };
    let (ready, ready_child) = sys::channel_create().unwrap();
    // Only now: its duplicates of the clients' channels would keep them open if this returned first.
    let setup = setup().handle("ready", ready_child);
    let (setup, environment): (_, &[&str]) = match (&display.driver, gpu) {
        (Some(driver), Some(gpu)) => (
            setup.value("scanout-token", &format!("{:#x}", driver.scanout_token)).handle("gpu", gpu),
            &[
                "LD_PRELOAD=/usr/lib/libgpud_drm.so",
                "LD_LIBRARY_PATH=/usr/lib",
                "EGL_PLATFORM=surfaceless",
                "MESA_SHADER_CACHE_DISABLE=true",
                "DROSS_BOOTSTRAP=1",
            ],
        ),
        _ => (
            setup.value("pixel-check", &format!("{}", u64::MAX)),
            &["LD_LIBRARY_PATH=/usr/lib", "EGL_PLATFORM=surfaceless", "GALLIUM_DRIVER=softpipe", "MESA_SHADER_CACHE_DISABLE=true", "DROSS_BOOTSTRAP=1"],
        ),
    };
    let handover = setup.send().expect("GL compositor bootstrap");
    let process = sys::spawn_linux_in(account, image, &["oscar-windowd-gl"], environment, Some(handover)).expect("spawn GL compositor");
    let mut message = [0u8; 8];
    let started = sys::channel_read(ready, &mut message, &mut [], sys::after_ms(30_000));
    sys::close(ready).unwrap();
    if !matches!(started, Ok((5, 0))) {
        println!("rv-desktop: GL compositor did not start: {started:?}; using the CPU compositor");
        let _ = sys::process_terminate(process, 1);
        let _ = sys::process_wait(process, sys::after_ms(5000));
        let _ = sys::close(process);
        return None;
    }
    println!("rv-desktop: compositing through OpenGL");
    Some(process)
}
/// The OpenGL acceptance program, when the bundle carries one: a Linux program
/// on unmodified Mesa r600 through gpud. Its own output reports the pixels.
fn run_gl_check(display: &Display, boot: &dross_rt::bootstrap::Bootstrap, window: Handle) {
    let (Some(driver), Some(image)) = (&display.driver, boot.handle("module/oscar-glcheck")) else { return };
    let environment = [
        "LD_PRELOAD=/usr/lib/libgpud_drm.so",
        "LD_LIBRARY_PATH=/usr/lib",
        "EGL_PLATFORM=surfaceless",
        "DROSS_BOOTSTRAP=1",
    ];
    let gpu = dross_rt::protocol::gpu::connect(driver.gpu).expect("gpud connection");
    let handover = Builder::default().handle("window", window).handle("gpu", gpu).send().expect("window handover");
    let process = sys::spawn_linux(image, &["oscar-glcheck"], &environment, Some(handover)).expect("spawn oscar-glcheck");
    // Shaded, shaded and cleared cells of the checked pattern, on the display
    // itself rather than only in the program's own readback.
    let colors = [0xf01040u32, 0x10f040, 0x0a141e];
    let end = sys::after_ms(120_000);
    let mut shown = false;
    loop {
        shown = shown || colors.iter().all(|&color| display.contains(color));
        match sys::process_wait(process, sys::after_ms(250)) {
            Err(Error::TimedOut | Error::ShouldWait) if sys::clock() < end => continue,
            Ok(0) if shown => println!("rv-desktop: OpenGL in an Oscar window PASS"),
            Ok(0) => println!("rv-desktop: oscar-glcheck passed but its pixels never reached scanout"),
            other => println!("rv-desktop: oscar-glcheck failed: {other:?}"),
        }
        break;
    }
    sys::close(process).unwrap();
}
/// A terminal and its PTY bridge, whose shell runs on the Unix server.
/// What rv64/make-desktop-fs.py puts on the drive. fsd mounts nothing else, so another disk stays as it is.
const HOME_UUID: &str = "d0550000-0000-4000-8000-686f6d650001";
/// The one real drive whose owner has said it may be written: the Intel 600p in the Unmatched's M.2 slot. QEMU's model is the other.
const WRITABLE_DRIVES: [u32; 2] = [0xf1a5_8086, 0x0010_1b36];
const NVME: u32 = 0x01_08_02;

/// PCI configuration as this program can reach it: through the display's owner of the bus, or QEMU's ECAM.
enum Bus {
    Display(rv_gpu::MsiConfig),
    Ecam(pcid::function::Ecam),
}
impl pcid::function::ConfigSpace for Bus {
    fn read32(&mut self, bdf: u16, offset: u16) -> u32 {
        match self {
            Bus::Display(broker) => broker.read32(bdf, offset & !3),
            Bus::Ecam(ecam) => ecam.read32(bdf, offset),
        }
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) {
        match self {
            Bus::Display(broker) => {
                let _ = broker.write32(bdf, offset, value);
            }
            Bus::Ecam(ecam) => ecam.write32(bdf, offset, value),
        }
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) {
        match self {
            Bus::Display(broker) => {
                let _ = broker.write16(bdf, offset, value);
            }
            Bus::Ecam(ecam) => ecam.write16(bdf, offset, value),
        }
    }
    fn allocate_msi(&mut self, notification: Handle, bits: u64) -> Result<(u64,u16), Error> {
        match self { Self::Display(host) => host.allocate_msi(notification,bits), _ => Err(Error::NotFound) }
    }
    fn release_msi(&mut self) -> Result<(), Error> {
        if let Self::Display(host) = self { host.release_msi() } else { Ok(()) }
    }

    fn unassigned(&self) -> bool {
        matches!(self, Bus::Ecam(_))
    }
}

/// The disk behind `files`: nvmed and fsd, each its own process, with this program answering nvmed's PCI requests.
struct Files {
    /// Closing this makes fsd unmount and exit.
    control: Handle,
    fsd: Handle,
    nvmed: Handle,
    pci: dross_rt::thread::JoinHandle,
    /// A directory of the disk, for the check.
    check: Handle,
}

/// Starts them if the bundle has them and there's a drive. Without one the desktop goes on: programs just get no files.
fn start_files(b: &bootstrap::Bootstrap, display: Option<rv_gpu::PciBroker>, admin: Option<Handle>) -> Option<Files> {
    use pcid::function::{Broker, ConfigSpace, claim_ecam, enumerate, register_bar, stop_function, windows};
    let (driver, server) = (b.handle("module/nvmed")?, b.handle("module/fsd")?);
    let authority = b.handle("resource/dma-physical")?;
    let mut bus = match display {
        Some(broker) => Bus::Display(rv_gpu::MsiConfig::new(broker, b)),
        None => Bus::Ecam(claim_ecam(b)?),
    };
    let Some(bdf) = enumerate(&mut bus, NVME, "rv-desktop") else {
        println!("rv-desktop: no NVMe drive, so no files");
        return None;
    };
    let id = bus.read32(bdf, 0);
    if !WRITABLE_DRIVES.contains(&id) {
        println!("rv-desktop: not writing to NVMe drive {id:08x}, so no files");
        return None;
    }
    let (bar, resource) = match register_bar(&mut bus, bdf, &windows(b)) {
        Ok(found) => found,
        Err(why) => {
            println!("rv-desktop: NVMe {why}, so no files");
            return None;
        }
    };
    let mut info = dross_rt::pci::Info { bdf, vendor: id as u16, device: (id >> 16) as u16, class: NVME, bars: Default::default() };
    info.bars[0] = bar;
    let (pci_ours, pci_theirs) = sys::channel_create().ok()?;
    let (block_driver, block_server) = sys::channel_create().ok()?;
    let (control, service) = sys::channel_create().ok()?;
    let (check, directory) = sys::channel_create().ok()?;
    let (ready_ours, ready) = sys::channel_create().ok()?;
    let delegated = rights::READ | rights::WRITE | rights::DUPLICATE | rights::TRANSFER;
    let nvmed = bootstrap::spawn(
        driver,
        "nvmed",
        Builder::default()
            .handle("pci", pci_theirs)
            .handle("block", block_driver)
            .handle("resource/dma-physical", sys::dup(authority, delegated).ok()?)
            .value("writable", "1"),
        u64::MAX,
    )
    .ok()?;
    let mut seed = Builder::default()
        .handle("block", block_server)
        .handle("service", service)
        .handle("files", directory)
        .handle("ready", ready)
        .value("writable", "1")
        .value("uuid", HOME_UUID)
        .value("files-root", "/home")
        .value("epoch", b.value("boot-epoch").unwrap_or("0"));
    if b.handle("module/six-tools").is_some() { seed = seed.value("source-root", "/home"); }
    if let Some(admin) = admin { seed = seed.handle("services", admin); }
    let fsd = bootstrap::spawn(server, "fsd", seed, u64::MAX).ok()?;
    let pci = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
        let mut broker = Broker::new(bus, bdf, NVME, info, resource);
        let wake = sys::notify_create().expect("PCI notification");
        sys::channel_bind(pci_ours, wake, 1).expect("PCI channel");
        while broker.serve(pci_ours) {
            let _ = sys::notify_wait(wake, sys::after_ms(100));
        }
        // Whatever happened to nvmed, nothing masters the bus once this is done.
        println!("rv-desktop: NVMe PCI stop {:?}", broker.stop());
        let _ = sys::close(pci_ours);
        let _ = sys::close(wake);
    })
    .ok()?;
    let mut buffer = [0u8; 16];
    // A failed mount closes this, and programs find no `files`.
    let ready_result = sys::channel_read(ready_ours, &mut buffer, &mut [], sys::after_ms(30_000));
    let mounted = matches!(ready_result, Ok((5, 0))) && &buffer[..5] == b"ready";
    let _ = sys::close(ready_ours);
    let files = Files { control, fsd, nvmed, pci, check };
    if mounted {
        println!("rv-desktop: files on NVMe {:02x}:{:02x}.{}", bdf >> 8, bdf >> 3 & 31, bdf & 7);
        Some(files)
    } else {
        println!("rv-desktop: fsd didn't mount the drive: {ready_result:?}");
        files.stop();
        None
    }
}

impl Files {
    /// Unmounts and stops the controller, each within its time.
    fn stop(self) -> bool {
        let _ = sys::close(self.control);
        let _ = sys::close(self.check);
        let fsd = sys::process_wait(self.fsd, sys::after_ms(15_000));
        let nvmed = sys::process_wait(self.nvmed, sys::after_ms(15_000));
        println!("rv-desktop: files stopped, fsd {fsd:?}, nvmed {nvmed:?}");
        sys::close(self.fsd).unwrap();
        sys::close(self.nvmed).unwrap();
        if nvmed.is_ok() { let _ = self.pci.join(); }
        fsd == Ok(0) && nvmed == Ok(0)
    }
}

/// Types into the focused window of what's just been started.
fn typed(input: Handle, text: &str) {
    for c in text.bytes() {
        press_ascii(input, c, 0);
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(30));
    }
}
fn pause(seconds: u64) {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(seconds));
}
/// Starts a program from the launcher.
fn launch(input: Handle, program: &str) {
    press_ascii(input, b' ', LEFT_GUI);
    pause(5);
    typed(input, program);
    press_ascii(input, b'\r', 0);
    pause(15);
}

/// With a `files-check` module: Notepad and Scrawl, keys through the seat, each saving a file and, when it's there from the last boot,
/// opening that and saving a copy. What's on the disk is read back here, through the same `files`, and printed.
fn files_check(input: Handle, files: &Files) {
    use dross_rt::{
        deadline::{Deadline, Duration},
        owned::OwnedHandle,
        protocol::filesystem::{Directory, open_flags},
    };
    let soon = || Deadline::from_now(Duration::from_secs(30));
    let Ok(check) = sys::dup(files.check, rights::READ | rights::WRITE | rights::TRANSFER) else { return };
    // SAFETY: a new handle with one owner.
    let Ok(mut home) = Directory::new(unsafe { OwnedHandle::from_raw(check) }) else {
        println!("rv-desktop: files-check: no directory");
        return;
    };
    let mut read = |name: &str| -> Option<alloc::vec::Vec<u8>> { home.open(name, open_flags::READ, soon()).ok()?.read_to_end(1 << 20, soon()).ok() };
    for (program, name, text) in [("notepad", "note.txt", "Saved by Notepad on this desktop\n"), ("scrawl", "scrawl.md", "Saved by Scrawl on this desktop")] {
        let copy = format!("copy-{name}");
        let before = read(name);
        launch(input, program);
        if before.is_some() {
            press_ascii(input, b'o', LEFT_CTRL);
            pause(3);
            typed(input, name);
            press_ascii(input, b'\r', 0);
            pause(5);
            press_ascii(input, b'S', LEFT_CTRL);
            pause(3);
            press_ascii(input, b'a', LEFT_CTRL);
            typed(input, &copy);
            press_ascii(input, b'\r', 0);
            pause(5);
        } else {
            typed(input, text);
            pause(2);
            press_ascii(input, b's', LEFT_CTRL);
            pause(3);
            press_ascii(input, b'a', LEFT_CTRL);
            typed(input, name);
            press_ascii(input, b'\r', 0);
            pause(5);
        }
        let saved = read(name);
        let copied = read(&copy);
        let shown = |bytes: &Option<alloc::vec::Vec<u8>>| match bytes {
            Some(bytes) => format!("{} bytes {:?}", bytes.len(), core::str::from_utf8(&bytes[..bytes.len().min(40)]).unwrap_or("?")),
            None => "missing".into(),
        };
        println!("rv-desktop: files-check {program}: before {}, {name} {}, {copy} {}", shown(&before), shown(&saved), shown(&copied));
        let good = saved.as_deref().is_some_and(|bytes| bytes.starts_with(b"Saved by")) && (before.is_none() || (before == saved && copied == before));
        println!("rv-desktop: files-check {program} {}", if good { "PASS" } else { "FAIL" });
    }
}

fn start_terminal(b: &bootstrap::Bootstrap, account: Handle, setup: Builder, width: u32, height: u32) -> (Handle, Handle) {
    let (front, stream) = sys::channel_create().unwrap();
    // The terminal's grid: desktop/trash/src/lib.rs's screen, in NotoSansMono's 8 by 18 pixel cells (87x24 at 800x500).
    let message = Builder::default()
        .handle("terminal", stream)
        .value("columns", &format!("{}", (width - 98) / 8))
        .value("rows", &format!("{}", (height - 64) / 18))
        .send()
        .unwrap();
    let bridge = sys::spawn_linux(
        b.handle("module/unix-terminal-bridge").expect("PTY bridge"),
        &["unix-terminal-bridge"],
        &["PATH=/usr/local/bin:/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin", "HOME=/root", "TERM=xterm"],
        Some(message),
    )
    .expect("spawn PTY bridge");
    let client = bootstrap::spawn_in(
        account,
        b.handle("module/oscar-terminal").expect("terminal"),
        "oscar-terminal",
        setup.handle("terminal", front),
        u64::MAX,
    )
    .expect("spawn terminal");
    (client, bridge)
}
fn click(input: Handle, x: i32, y: i32) {
    for down in [false, true, false] {
        send_input(input, Input::Pointer { x, y, down });
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(500));
    }
}
/// The launcher, with the bundle's programs and fonts.
struct LauncherProcess { process: Handle, control: Handle }
impl LauncherProcess {
    fn stop(self) -> bool {
        let until = sys::after_ms(10_000);
        let sent = sys::channel_write(self.control, b"stop", &[]);
        let mut status = [0; 8];
        // The window server can end the launcher first. Its verified cleanup
        // reply remains readable even after its endpoint closes.
        let ack = sys::channel_read(self.control, &mut status, &mut [], until);
        let ended = if ack == Ok((8, 0)) && i64::from_le_bytes(status) == 0 {
            sys::process_wait(self.process, until)
        } else { Err(Error::TimedOut) };
        println!("rv-desktop: launcher owned-child stop send {sent:?}, ack {ack:?}, exit {ended:?}");
        if ended != Ok(0) { return false; }
        sys::close(self.control).unwrap();
        sys::close(self.process).unwrap();
        true
    }
}
/// `gpu`: a connection to gpud, when it runs, from which the launcher gets its own.
fn start_launcher(b: &bootstrap::Bootstrap, image: Handle, windowd: Handle, gpu: Option<Handle>, network: Option<&mut Network>) -> LauncherProcess {
    // Chat's server is indite's, as in desktop-indite.conf. If it's down, chat says so instead of waiting for it.
    let (control, child_control) = sys::channel_create().unwrap();
    let mut seed = Builder::default()
        .handle("windowd", windowd)
        .handle("control", child_control)
        .value("iwad", "/freedoom1.wad")
        .value("server", "192.168.0.66:8000")
        .value("server-wait", "0")
        .value("epoch", b.value("boot-epoch").unwrap_or("0"));
    if b.handle("module/six-tools").is_some() { seed = seed.value("source-path", "/disk/home"); }
    if let Some(network) = network {
        if let Some(services) = network.services.take() {
            seed = seed.handle("services", services);
        }
        if let Some(resolver) = network.resolver.take() {
            seed = seed.handle("grant/oscar-webb3/resolver", resolver);
        }
    }
    let delegated = rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER;
    // What a program on OpenGL needs: gpud on the board, and Mesa's software rasterizer where there's no GPU.
    if let Some(gpu) = gpu {
        seed = seed.handle("gpu", dross_rt::protocol::gpu::connect(gpu).expect("gpud connection"));
    }
    let gpu = gpu.is_some();
    let graphics: &[(&str, &str)] = if gpu {
        &[("LD_LIBRARY_PATH", "/usr/lib"), ("LD_PRELOAD", "/usr/lib/libgpud_drm.so"), ("EGL_PLATFORM", "surfaceless")]
    } else {
        &[("LD_LIBRARY_PATH", "/usr/lib"), ("LIBGL_ALWAYS_SOFTWARE", "1"), ("GALLIUM_DRIVER", "softpipe"), ("EGL_PLATFORM", "surfaceless")]
    };
    for (key, value) in graphics {
        seed = seed.value(key, value);
    }
    seed=seed.value("gpu-backend","gles").value("gpu-hardware",if gpu{"1"}else{"0"});
    // What each app is granted, and the launcher values apps need, from the app catalog
    // (desktop/oscar/catalog.toml): `grant MODULE NAME` and `value KEY VALUE` lines.
    if let Some(grants) = b.handle("module/launcher-grants") {
        for line in module_text(grants).lines() {
            match line.split_whitespace().collect::<vec::Vec<_>>().as_slice() {
                ["grant", module, name] => match b.handle(&format!("module/{module}")) {
                    Some(handle) => seed = seed.handle(name, sys::dup(handle, delegated).unwrap()),
                    None => println!("rv-desktop: no module {module} for {name}"),
                },
                ["value", key, value] => seed = seed.value(key, value),
                _ => {}
            }
        }
    }
    // An optional bundled device key chooses the initial server.
    if let Some(key) = b.handle("module/webb3-key") {
        seed = seed
            .handle("grant/oscar-webb3/key", sys::dup(key, delegated).unwrap())
            .value("webb3", "webb3.tdf.sh:8789")
            .value("webb3-at", "192.168.0.199:8789");
    }
    if let Some(catalog)=b.handle("module/apps.conf") {seed=seed.handle("apps",sys::dup(catalog,delegated).unwrap());}
    for (name, handle) in &b.handles {
        if let Some(font) = name.strip_prefix("module/").filter(|n| n.ends_with(".ttf")) {
            seed = seed.handle(&format!("file/{font}"), sys::dup(*handle, delegated).unwrap());
        } else if (name.starts_with("module/oscar-") && name != "module/oscar-launcher") || name == "module/six-run" {
            seed = seed.handle(name, sys::dup(*handle, delegated).unwrap());
        }
    }
    if let Some(files) = test_disk::start(b) {
        seed = seed.handle("grant/oscar-six/files", files);
    }
    let process = bootstrap::spawn(image, "oscar-launcher", seed, u64::MAX).expect("spawn launcher");
    LauncherProcess { process, control }
}
/// Starts the Unix server, as `unix/init` does, once: gpud, the GL compositor and the shell all need it.
#[derive(Debug)]
struct Unix {
    process: Handle,
    personality: Handle,
    system: Handle,
    mount_at: Option<&'static str>,
}
impl Unix {
    fn stop(self) {
        if let Some(path) = self.mount_at {
            let (reply, sent) = sys::channel_create().expect("unmount reply");
            let proof = sys::dup(self.system, rights::WRITE | rights::TRANSFER).unwrap();
            let request = personality::Request { number: personality::UNMOUNT, pid: 0, tid: 0, args: [0; 6] };
            sys::channel_write(self.personality, &request.encode(), &[sent, proof]).expect("unmount request");
            let mut status = [0u8; 8];
            let got = sys::channel_read(reply, &mut status, &mut [], sys::after_ms(30_000));
            sys::close(reply).unwrap();
            assert_eq!(got, Ok((8, 0)), "Unix root unmount reply");
            assert_eq!(i64::from_le_bytes(status), 0, "Unix root unmount status");
            println!("rv-desktop: Unix {} unmounted", if path == "/" { "NVMe root" } else { "NVMe files at /disk" });
        }
        sys::process_terminate(self.process, 0).unwrap();
        assert_eq!(sys::process_wait(self.process, sys::after_ms(5_000)), Ok(0));
        sys::close(self.process).unwrap();
        sys::close(self.personality).unwrap();
        println!("rv-desktop: Unix server stopped");
    }
}
fn start_unix(b: &bootstrap::Bootstrap, system: Handle, files: Option<&Files>, mount_at: &'static str) -> Result<Option<Unix>, Error> {
    let Some(image) = b.handle("module/unixd") else { return Ok(None); };
    let (personality, service) = sys::channel_create().unwrap();
    let served = rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE;
    let mut seed = Builder::default()
        .handle("service", service)
        .handle("resource/system", sys::dup(system, served).unwrap())
        .value("boot-epoch", b.value("boot-epoch").unwrap_or("0"));
    if let Some(rootfs) = b.handle("module/rootfs.tar") {
        seed = seed.handle("rootfs", sys::dup(rootfs, rights::READ | rights::MAP | rights::TRANSFER).unwrap());
    }
    let process = bootstrap::spawn(image, "unixd", seed, u64::MAX).expect("start Unix server");
    sys::raw(dross_abi::sys::PERSONALITY_REGISTER, [system.0 as u64, personality.0 as u64, 0, 0, 0, 0])
        .expect("register Unix server");
    let mut unix = Unix { process, personality, system, mount_at: None };
    if let Some(files) = files {
        if let Err(error) = sys::unix_mount(system, files.control, mount_at) {
            unix.stop();
            return Err(error);
        }
        unix.mount_at = Some(mount_at);
        // Fail before GPU/GL, instead of silently reaching an archive root.
        for path in if mount_at == "/" { &["/bin/busybox", "/lib/ld-musl-riscv64.so.1", "/usr/bin/python3", "/usr/bin/dyntest"][..] } else { &[][..] } {
            match sys::unix_image(system, path) {
                Ok(image) => sys::close(image).unwrap(),
                Err(error) => {
                    println!("rv-desktop: required NVMe program {path}: {error:?}");
                    unix.stop();
                    return Err(error);
                }
            }
        }
        if mount_at == "/" { println!("rv-desktop: Unix root on NVMe ready, no RAM archive"); }
        else { println!("rv-desktop: existing NVMe files mounted at /disk beside RAM runtime"); }
    }
    Ok(Some(unix))
}

fn prepare_rust_sources(system: Handle) -> Result<(), Error> {
    let image = sys::unix_image(system, "/usr/bin/python3")?;
    let started = sys::spawn_linux(image, &["python3", "/usr/libexec/dross-rust-src.py"], &["PATH=/usr/bin:/bin"], None);
    sys::close(image)?;
    let process = started?;
    let status = sys::process_wait(process, sys::after_ms(180_000));
    if status.is_err() {
        let _ = sys::process_terminate(process, 137);
        if sys::process_wait(process, sys::after_ms(5_000)).is_err() {
            recovery_hold(system, "Rust source setup child stop unproved");
        }
    }
    sys::close(process)?;
    println!("rv-desktop: pinned Rust source setup exit {status:?}");
    match status { Ok(0) => Ok(()), Err(error) => Err(error), _ => Err(Error::InvalidArgs) }
}

struct Services {
    process: Handle,
    netd: Option<Handle>,
    files: Option<Handle>,
    assets: Option<Handle>,
    desktop: Option<Handle>,
}
impl Services {
    fn stop(self) {
        for handle in [self.netd, self.files, self.assets, self.desktop].into_iter().flatten() { sys::close(handle).unwrap(); }
        sys::process_terminate(self.process, 0).unwrap();
        assert_eq!(sys::process_wait(self.process, sys::after_ms(5_000)), Ok(0));
        sys::close(self.process).unwrap();
    }
}
fn start_services(b: &bootstrap::Bootstrap) -> Option<Services> {
    use dross_rt::protocol::{bootstrap::Builder as Seed, directory, schema};
    let broker = b.handle("module/serviced")?;
    let (admin, admin_broker) = dross_rt::owned::Channel::pair().unwrap();
    let (view, view_broker) = dross_rt::owned::Channel::pair().unwrap();
    let (assets_admin, assets_broker) = dross_rt::owned::Channel::pair().unwrap();
    let (files_admin, files_broker) = dross_rt::owned::Channel::pair().unwrap();
    let rule = |name: &str, protocol| directory::Rule { name: name.into(), protocol, rights: directory::ENDPOINT_RIGHTS };
    let mut rules = vec![rule("net/connect", schema::PROTOCOL_NETWORK), rule("net/datagram", schema::PROTOCOL_NETWORK), rule("assets", schema::PROTOCOL_FILES), rule("files", schema::PROTOCOL_FILES), rule("programs", schema::PROTOCOL_FILES)];
    if b.handle("module/six-tools").is_some() { rules.push(rule("source", schema::PROTOCOL_FILES)); }
    let mut seed = Seed::new();
    seed.try_handle("admin/netd", schema::PROTOCOL_DIRECTORY, admin_broker.into_untyped()).ok().unwrap();
    seed.try_handle("admin/assets", schema::PROTOCOL_DIRECTORY, assets_broker.into_untyped()).ok().unwrap();
    seed.try_handle("admin/files", schema::PROTOCOL_DIRECTORY, files_broker.into_untyped()).ok().unwrap();
    seed.try_handle("view/desktop", schema::PROTOCOL_DIRECTORY, view_broker.into_untyped()).ok().unwrap();
    seed.try_value("rules/desktop", &directory::encode_rules(&rules).unwrap()).unwrap();
    let image = unsafe { dross_rt::owned::OwnedHandle::from_raw(sys::dup(broker, rights::READ).unwrap()) }.try_into_memory().ok().unwrap();
    let process = dross_rt::launch::spawn(image.as_handle(), "serviced", seed.build().ok().unwrap(), Default::default()).ok().unwrap().into_raw();
    Some(Services { process, netd: Some(admin.into_raw()), files: Some(files_admin.into_raw()), assets: Some(assets_admin.into_raw()), desktop: Some(view.into_raw()) })
}
/// Netstack3 for the Unix server and for native programs, with `unix-netd` in the bundle: on the board's Ethernet through
/// rv-net, leased by DHCP; without GEM, as on QEMU, on a link that goes nowhere, so that loopback works.
fn start_network(b: &bootstrap::Bootstrap, system: Handle, broker: Option<&mut Services>) -> Option<Network> {
    let netd_image = b.handle("module/unix-netd")?;
    let (daemon, netd) = sys::channel_create().unwrap();
    sys::unix_net_register(system, daemon).expect("register network service");
    let (link, ethernet) = sys::channel_create().unwrap();
    let (report, ready) = sys::channel_create().unwrap();
    let mut setup = Builder::default().handle("ethernet", ethernet).handle("service", netd).handle("ready", ready);
    let driver = b.handle("module/rv-net").filter(|_| b.handle("resource/gem").is_some()).map(|image| {
        let mut driver = Builder::default().handle("ethernet", link);
        for name in ["resource/gem", "resource/gem-mgmt", "resource/gem-dma", "resource/gem-irq"] {
            let grant = sys::dup(b.handle(name).expect("GEM grant"), rights::READ | rights::WRITE | rights::TRANSFER).unwrap();
            driver = driver.handle(name, grant);
        }
        for key in ["gem", "gem-mgmt", "gem-pclk-hz", "gem-dma-coherent", "gem-irq"] {
            driver = driver.value(key, b.value(key).expect("GEM value"));
        }
        if let Some(mac) = b.value("mac") {
            driver = driver.value("mac", mac);
        }
        bootstrap::spawn(image, "rv-net", driver, u64::MAX).expect("start GEM driver")
    });
    if driver.is_some() {
        setup = setup.value("dhcp", "1");
    } else {
        // OETH information from the link's driver. This end stays open: closing a link stops netd.
        let info = [b'O', b'E', b'T', b'H', 1, 0, 1, 0, 2, 0, 0, 0, 0, 2, 220, 5, 1, 0, 0, 0, 232, 3, 0, 0];
        sys::channel_write(link, &info, &[]).unwrap();
    }
    // Native programs' connections, through a broker, as `unix/init` has them. A lease hands out no DNS server that's used yet.
    let mut services = None;
    let mut resolver = None;
    if let Some(broker) = broker {
        services = broker.desktop.take();
        if let Some(admin) = broker.netd.take() { setup = setup.handle("services", admin); }
        if let Some(dns) = b.handle("module/dns-server").map(module_text) {
            let (factory, client) = sys::channel_create().unwrap();
            setup = setup.handle("native/resolver", factory).value("dns-server", dns.trim_end_matches('\0').trim());
            resolver = Some(client);
        }
    }
    let netd = bootstrap::spawn(netd_image, "netd", setup, u64::MAX)
        .expect("start network service");
    println!("rv-desktop: network started");
    Some(Network { netd, driver, report, services, resolver })
}
/// A boot module's bytes as text, up to the end of its last page.
fn module_text(module: Handle) -> alloc::string::String {
    let len = sys::mem_size(module).unwrap();
    let at = sys::vm_map(module, 0, len, 0, vm::READ).unwrap();
    let text = alloc::string::String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) }).into_owned();
    sys::vm_unmap(at, len).unwrap();
    text
}
struct Network {
    netd: Handle,
    driver: Option<Handle>,
    report: Handle,
    /// A view of the service broker, for the launcher, and a resolver, for the first program that asks.
    services: Option<Handle>,
    resolver: Option<Handle>,
}
impl Network {
    /// Says so when netd is up: with DHCP, after its first lease, or after 15 s without one.
    fn poll_ready(&mut self) {
        let mut bytes = [0; 16];
        if self.report != Handle(0) && sys::channel_read(self.report, &mut bytes, &mut [], 0).is_ok() {
            sys::close(self.report).unwrap();
            self.report = Handle(0);
            println!("rv-desktop: network ready");
        }
    }
    /// netd gone closes the link, on which the driver halts GEM and reclaims its DMA.
    fn stop(self) -> bool {
        sys::process_terminate(self.netd, 0).unwrap();
        let netd = sys::process_wait(self.netd, sys::after_ms(5000));
        sys::close(self.netd).unwrap();
        for handle in [self.services, self.resolver, (self.report != Handle(0)).then_some(self.report)].into_iter().flatten() { let _ = sys::close(handle); }
        let driver = self.driver.map(|driver| {
            let exit = sys::process_wait(driver, sys::after_ms(5000));
            println!("rv-desktop: GEM driver ended {exit:?}");
            sys::close(driver).unwrap();
            exit
        });
        netd == Ok(0) && driver.is_none_or(|exit| exit == Ok(0))
    }
}
/// With a `seat-test` module, the serial console is a seat for a check with no keyboard or mouse, a line for each thing a seat
/// sends. `d USAGE` presses a key by USB usage, in hex, and `u USAGE` lets go; `h` is the launcher's hot key; `t TEXT` types;
/// `n` is Enter; `p X Y DOWN` moves the pointer; `r` presses the other button; `w DELTA` turns the wheel; `s` logs scanout;
/// `c X Y WIDTH HEIGHT` logs a part of it, every pixel; `k C` presses Ctrl and the key for C.
struct SeatLines(String);
impl SeatLines {
    /// As usbd's seat: the key for the desktop, and the whole keyboard for programs that read it, such as games.
    fn key(input: Handle, usage: u8, down: bool) -> Result<(), Error> {
        let state = if down { KeyState::Press } else { KeyState::Release };
        try_send_input(input, Input::SeatKey { usage, state, modifiers: 0 })?;
        try_send_input(input, Input::KeyboardState { modifiers: 0, keys: [if down { usage } else { 0 }, 0, 0, 0, 0, 0] })
    }
    fn byte(&mut self, byte: u8, input: Handle, display: &Display) -> Result<(), Error> {
        if byte != b'\n' && byte != b'\r' {
            self.0.push(byte as char);
            return Ok(());
        }
        let line = core::mem::take(&mut self.0);
        println!("seat {line}");
        let (command, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let mut numbers = rest.split(' ').filter_map(|n| n.parse::<i32>().ok());
        match command {
            "d" | "u" => match seat_key::usage(rest) {
                Some(usage) => Self::key(input, usage, command == "d")?,
                None => println!("seat: invalid key usage"),
            },
            "h" => {
                for state in [KeyState::Press, KeyState::Release] {
                    try_send_input(input, Input::SeatKey { usage: 0x2c, state, modifiers: 0x08 })?;
                }
            }
            "t" => try_type_text(input, rest)?,
            "k" => {
                if let Some(byte) = rest.bytes().next() {
                    try_press_ascii(input, byte, LEFT_CTRL)?;
                }
            }
            "n" => {
                Self::key(input, 0x28, true)?;
                Self::key(input, 0x28, false)?;
            }
            "p" => {
                if let (Some(x), Some(y), Some(down)) = (numbers.next(), numbers.next(), numbers.next()) {
                    try_send_input(input, Input::Pointer { x, y, down: down != 0 })?;
                }
            }
            "r" => try_send_input(input, Input::SecondaryPress { x: 0, y: 0 })?,
            "w" => {
                if let Some(delta) = numbers.next() {
                    try_send_input(input, Input::Wheel { x: 0, y: 0, delta })?;
                }
            }
            "s" => display.print_shot(),
            "c" => {
                if let (Some(x), Some(y), Some(width), Some(height)) = (numbers.next(), numbers.next(), numbers.next(), numbers.next()) {
                    display.print_pixels("crop", x as u32, y as u32, width as u32, height as u32, 1);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
struct Uart {
    memory: Handle,
    at: u64,
    sifive: bool,
    irq: Handle,
    notify: Handle,
}
impl Uart {
    fn new(r: rv_gpu::BootResources) -> Self {
        let memory = sys::mem_physical(r.resource, r.base & !4095, 4096).unwrap();
        let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).unwrap() + r.base % 4096;
        let notify = sys::notify_create().unwrap();
        let irq = sys::irq_bind(r.irq_resource, r.source, notify, 1, 0).unwrap();
        unsafe {
            if r.sifive {
                ((at + 12) as *mut u32).write_volatile(1);
                ((at + 16) as *mut u32).write_volatile(2);
            } else {
                ((at + 1) as *mut u8).write_volatile(1);
            }
        }
        dross_rt::io::device_fence();
        Self {
            memory,
            at,
            sifive: r.sifive,
            irq,
            notify,
        }
    }
    fn read(&mut self) -> Option<u8> {
        dross_rt::io::device_fence();
        let value = unsafe {
            if self.sifive {
                let value = ((self.at + 4) as *const u32).read_volatile();
                if value >> 31 != 0 {
                    None
                } else {
                    Some(value as u8)
                }
            } else if ((self.at + 5) as *const u8).read_volatile() & 1 != 0 {
                Some((self.at as *const u8).read_volatile())
            } else {
                None
            }
        };
        dross_rt::io::device_fence();
        value
    }
}
impl Drop for Uart {
    fn drop(&mut self) {
        unsafe {
            if self.sifive {
                ((self.at + 16) as *mut u32).write_volatile(0);
            } else {
                ((self.at + 1) as *mut u8).write_volatile(0);
            }
        }
        dross_rt::io::device_fence();
        sys::close(self.irq).unwrap();
        sys::close(self.notify).unwrap();
        sys::vm_unmap(self.at & !4095, 4096).unwrap();
        sys::close(self.memory).unwrap();
    }
}

fn dma_checks(resources: rv_gpu::BootResources) {
    let readonly_system = sys::dup(
        resources.system,
        rights::READ | rights::DUPLICATE | rights::TRANSFER,
    )
    .unwrap();
    let narrow_system = sys::resource_sub(readonly_system, 0, 1).unwrap();
    assert_eq!(
        sys::account_create(narrow_system, 4096),
        Err(Error::AccessDenied)
    );
    sys::close(narrow_system).unwrap();
    sys::close(readonly_system).unwrap();
    println!("rv-desktop: derived resource rights preservation PASS");
    assert_eq!(
        sys::dma_buffer_create(resources.system, 4096),
        Err(Error::WrongType)
    );
    let Some(resource) = resources.dma else {
        return;
    };
    let readonly = sys::dup(
        resource,
        rights::READ | rights::DUPLICATE | rights::TRANSFER,
    )
    .unwrap();
    assert_eq!(
        sys::dma_buffer_create(readonly, 4096),
        Err(Error::AccessDenied)
    );
    let narrow = sys::resource_sub(readonly, 0, 1).unwrap();
    assert_eq!(
        sys::dma_buffer_create(narrow, 4096),
        Err(Error::AccessDenied)
    );
    sys::close(narrow).unwrap();
    sys::close(readonly).unwrap();
    for size in [0, 1, dross_abi::dma::physical::MAX_ALLOCATION + 4096] {
        assert_eq!(
            sys::dma_buffer_create(resource, size),
            Err(Error::InvalidArgs)
        );
    }
    let ordinary = sys::mem_create(4096, 0).unwrap();
    assert_eq!(
        sys::dma_buffer_reclaim(resource, ordinary),
        Err(Error::NotFound)
    );
    sys::close(ordinary).unwrap();
    for _ in 0..4 {
        let before = sys::account_info(Handle(0)).unwrap()[0];
        let (memory, physical) = sys::dma_buffer_create(resource, 16384).unwrap();
        assert_eq!(
            sys::account_info(Handle(0)).unwrap()[0],
            before + 16384,
            "DMA allocation account charge"
        );
        assert_eq!(physical % 4096, 0);
        assert!(physical >= 0x80000000 && physical + 16384 <= 1 << 32);
        assert_eq!(sys::mem_size(memory).unwrap(), 16384);
        assert_eq!(
            sys::vm_map(memory, 0, 16384, 0, vm::READ | vm::EXECUTE),
            Err(Error::AccessDenied)
        );
        let at = sys::vm_map(memory, 0, 16384, 0, vm::READ | vm::WRITE).unwrap();
        let words = unsafe { core::slice::from_raw_parts_mut(at as *mut u32, 4096) };
        assert!(words.iter().all(|&v| v == 0));
        for (i, v) in words.iter_mut().enumerate() {
            *v = 0x10da0000 | i as u32;
        }
        assert_eq!(words[4095], 0x10da0fff);
        sys::vm_unmap(at, 16384).unwrap();
        sys::dma_buffer_reclaim(resource, memory).unwrap();
        assert_eq!(
            sys::dma_buffer_reclaim(resource, memory),
            Err(Error::NotFound)
        );
        sys::close(memory).unwrap();
        assert_eq!(
            sys::account_info(Handle(0)).unwrap()[0],
            before,
            "DMA allocation reclaim"
        );
        let status: i64;
        unsafe {
            core::arch::asm!("ecall",in("a7") dross_abi::sys::DMA_BUFFER|dross_abi::NATIVE,
            inlateout("a0") resource.0 as u64=>status,inlateout("a1") 0u64=>_,
            in("a2") 8192u64,in("a3") 0u64,in("a4") 0u64,in("a5") 0u64,options(nostack));
        }
        assert_ne!(status, 0, "invalid DMA output pointer");
        assert_eq!(
            sys::account_info(Handle(0)).unwrap()[0],
            before,
            "DMA failed-publication reclaim"
        );
    }
    println!("rv-desktop: trusted DMA allocation, rollback and reclamation PASS");
}
