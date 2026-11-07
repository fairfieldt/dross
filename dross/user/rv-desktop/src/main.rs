//! Native RV64 desktop supervisor. The compositor receives a framebuffer and
//! channels; clients receive window channels, with no PCI or interrupt authority.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, vec};
use dross_abi::{rights, vm};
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
/// gpud as a Linux program, owning the rings. Its present channel replaces the
/// in-process presenter, and it allocates the staging RAM the compositor gets.
struct Driver {
    process: Handle,
    present: Handle,
    cursor: Handle,
    staging: Handle,
    scanout_token: u64,
}
/// Start the Unix personality, then gpud on what the display bring-up granted.
/// Mesa and gpud are Linux programs, so they need the Unix personality.
fn start_unix(boot: &dross_rt::bootstrap::Bootstrap, system: Handle) {
    let unixd = boot.handle("module/unixd").expect("the Unix personality");
    let (client, server) = sys::channel_create().expect("personality channel");
    let mut seed = Builder::default()
        .handle("service", server)
        .handle("resource/system", sys::dup(system, rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE).expect("system"))
        .value("boot-epoch", boot.value("boot-epoch").unwrap_or("0"));
    if let Some(rootfs) = boot.handle("module/rootfs.tar") {
        seed = seed.handle("rootfs", sys::dup(rootfs, rights::READ | rights::MAP | rights::TRANSFER).expect("rootfs"));
    }
    bootstrap::spawn(unixd, "unixd", seed, u64::MAX).expect("start unixd");
    sys::raw(dross_abi::sys::PERSONALITY_REGISTER, [system.0 as u64, client.0 as u64, 0, 0, 0, 0]).expect("register unixd");
}
fn start_driver(gpu: &mut rv_gpu::Framebuffer, boot: &dross_rt::bootstrap::Bootstrap, system: Handle) -> Option<Driver> {
    let image = boot.handle("module/gpud")?;
    start_unix(boot, system);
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
    let dma = boot.handle("resource/dma-physical").expect("physical DMA authority");
    let handover = Builder::default()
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
        .value("staging-bytes", &format!("{:#x}", grant.staging_bytes))
        .value("scanout-offset", &format!("{:#x}", grant.scanout_offset))
        .value("scanout-bytes", &format!("{:#x}", grant.staging_bytes))
        .value("scanout-token", &format!("{scanout_token:#x}"))
        .value("width", &format!("{}", gpu.width))
        .value("height", &format!("{}", gpu.height))
        .value("sclk-khz", &format!("{}", grant.sclk_khz))
        .send()
        .expect("gpud bootstrap");
    let process = sys::spawn_linux(image, &["gpud", "cedar"], &["DROSS_BOOTSTRAP=1"], Some(handover)).expect("spawn gpud");
    let mut status = [0u8; 8];
    let mut handles = [Handle(0); 1];
    match sys::channel_read(control, &mut status, &mut handles, sys::after_ms(30000)) {
        Ok((8, 1)) if i64::from_le_bytes(status) == 0 => {}
        other => panic!("gpud did not come up: {other:?}"),
    }
    println!("rv-desktop: gpud serves Cedar PASS");
    Some(Driver { process, present, cursor, staging: handles[0], scanout_token })
}
struct Display {
    _gpu: Option<rv_gpu::Framebuffer>,
    presenter: Option<rv_gpu::Presenter>,
    driver: Option<Driver>,
    second: Option<u64>,
    pci: Option<rv_gpu::PciBroker>,
    physical: bool,
    memory: Handle,
    at: u64,
    len: u64,
    width: u32,
    height: u32,
    pitch: u32,
}
impl Display {
    fn new(mut gpu: Option<rv_gpu::Framebuffer>, authority: Option<Handle>, boot: &dross_rt::bootstrap::Bootstrap, system: Handle) -> Self {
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
            let len = 800 * 600 * 4;
            let len = (len + 4095) & !4095;
            (sys::mem_create(len, 0).unwrap(), len, 800, 600, 800)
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
impl Drop for Display {
    fn drop(&mut self) {
        if let Some(driver) = self.driver.take() {
            let mut bytes = [0; 8];
            oscar_desktop_native::present::encode(&oscar_desktop_native::present::Request::Stop, &mut bytes).unwrap();
            sys::channel_write(driver.present, &bytes, &[]).expect("gpud stop");
            match sys::process_wait(driver.process, sys::after_ms(5000)) {
                Ok(0) => println!("rv-desktop: gpud stopped its rings PASS"),
                other => println!("rv-desktop: gpud stop failed: {other:?}"),
            }
        }
        if let Some(presenter) = self.presenter.take() {
            presenter.stop();
        }
        sys::vm_unmap(self.at, self.len).unwrap();
        sys::close(self.memory).unwrap();
    }
}
/// A present can wait out the frame in progress and then its own. On Mesa's software
/// rasterizer under QEMU each takes seconds: results/rv64-gpu-20261106/glq-q*.log.
const FRAME_BOUND_MS: u64 = 30_000;
fn send_input(channel: Handle, input: Input) {
    let bytes = Packet::new(0, 0, Message::Input(input)).encode().unwrap();
    sys::channel_write(channel, &bytes, &[]).expect("trusted seat input");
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
    dma_checks(resources);
    let display = Display::new(gpu, resources.dma, resources.platform, resources.system);
    let headless = !display.physical;
    let (input, seat) = sys::channel_create().unwrap();
    let (control, lifetime) = sys::channel_create().unwrap();
    let (probe, probe_server) = sys::channel_create().unwrap();
    let (app, app_server) = sys::channel_create().unwrap();
    let (gl_window, gl_window_server) = sys::channel_create().unwrap();
    // Mesa's software rasterizer allocates far more than the GPU driver does.
    let software_gl = !display.physical && resources.platform.handle("module/oscar-windowd-gl").is_some();
    let account = sys::account_create(resources.system, if software_gl { 1 << 30 } else { 256 << 20 }).expect("desktop budget");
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
    let server = start_gl_compositor(&display, resources.platform, resources.system, account, setup(true)).inspect(|_| {
        // The compositor holds its own duplicates; a client must see it go.
        for handle in [seat, lifetime, probe_server, app_server, gl_window_server] {
            sys::close(handle).unwrap();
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
    let module = image(TRASH);
    let client = bootstrap::spawn_in(
        account,
        module,
        "trash",
        Builder::default()
            .handle("window", app)
            .handle("ready", ready_child)
            .handle("file/NotoSans-Regular.ttf", font(SANS))
            .handle("file/NotoSansMono-Regular.ttf", font(MONO))
            .value("width", if headless { "640" } else { "1000" })
            .value("height", if headless { "440" } else { "700" }),
        u64::MAX,
    )
    .expect("spawn native terminal");
    sys::close(module).unwrap();
    let mut response = [0; 16];
    assert_eq!(
        sys::channel_read(ready, &mut response, &mut [], sys::after_ms(10000)).unwrap(),
        (5, 0)
    );
    assert_eq!(&response[..5], b"ready");
    sys::close(ready).unwrap();
    println!("rv-desktop: native terminal first frame acknowledged PASS");
    // Native USB and the granted UART both feed the existing seat channel.
    // Ctrl-D exits the supervisor; other ASCII input presses the key that types it.
    if !headless {
        let mut uart = Uart::new(resources);
        let mut usb = resources.dma.map(|_| {
            rv_gpu::UsbHost::start_on(
                resources.platform,
                display.pci.clone().expect("display PCI broker"),
                Some(input),
                display.width,
                display.height,
            )
        });
        println!("rv-desktop: native terminal ready; serial input enabled, Ctrl-D stops");
        run_gl_check(&display, resources.platform, gl_window);
        loop {
            if let Some(usb) = &mut usb {
                usb.poll();
                usb.wait(sys::clock());
            }
            let bits = match sys::notify_wait(uart.notify, sys::after_ms(10)) {
                Ok(bits) => bits,
                Err(Error::TimedOut | Error::ShouldWait) => 0,
                Err(e) => panic!("UART wait: {e:?}"),
            };
            let mut stop = false;
            for _ in 0..64 {
                let Some(byte) = uart.read() else { break };
                if byte == 4 {
                    stop = true;
                    break;
                }
                if let Some((usage, shift)) = ascii_key(byte) {
                    let modifiers = if shift { 0x02 } else { 0 };
                    for state in [KeyState::Press, KeyState::Release] {
                        send_input(input, Input::SeatKey { usage, state, modifiers });
                    }
                }
            }
            if bits != 0 {
                sys::irq_ack(uart.irq).unwrap();
            }
            if stop {
                break;
            }
            match sys::process_wait(client, 0) {
                Err(Error::TimedOut | Error::ShouldWait) => (),
                Ok(0) => break,
                other => panic!("terminal exited: {other:?}"),
            }
        }
        if let Some(usb) = usb {
            println!("rv-desktop: USB input observations {:?}", usb.seen());
            usb.stop();
        }
    }
    sys::close(control).unwrap();
    assert_eq!(sys::process_wait(server, sys::after_ms(5000)).unwrap(), 0);
    assert_eq!(sys::process_wait(client, sys::after_ms(5000)).unwrap(), 0);
    sys::close(server).unwrap();
    sys::close(client).unwrap();
    sys::close(input).unwrap();
    // A Linux compositor's last charges go when the Unix server has finished with it.
    let end = sys::after_ms(2000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < end {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(10_000_000));
    }
    assert_eq!(sys::account_info(account).unwrap()[0], 0, "desktop process/surface reclamation");
    sys::close(account).unwrap();
    println!("rv-desktop: compositor, terminal and surface reclamation PASS");
    0
}
/// The compositor on the GPU, when the bundle carries it and gpud is up. Anything
/// short of its first flip leaves the CPU compositor to take over the same channels.
fn start_gl_compositor(display: &Display, boot: &dross_rt::bootstrap::Bootstrap, system: Handle, account: Handle, setup: Builder) -> Option<Handle> {
    // No GPU driver means QEMU: Mesa's software rasterizer, checked pixel by pixel.
    if display.physical && display.driver.is_none() {
        return None;
    }
    let image = boot.handle("module/oscar-windowd-gl")?;
    let (ready, ready_child) = sys::channel_create().unwrap();
    let setup = setup.handle("ready", ready_child);
    let (setup, environment): (_, &[&str]) = match &display.driver {
        Some(driver) => (
            setup.value("scanout-token", &format!("{:#x}", driver.scanout_token)),
            &[
                "LD_PRELOAD=/usr/lib/libgpud_drm.so",
                "LD_LIBRARY_PATH=/usr/lib",
                "GPUD_SOCKET=/run/gpud/cedar.sock",
                "EGL_PLATFORM=surfaceless",
                "MESA_SHADER_CACHE_DISABLE=true",
                "DROSS_BOOTSTRAP=1",
            ],
        ),
        None => (
            setup.value("pixel-check", &format!("{}", u64::MAX)),
            &["LD_LIBRARY_PATH=/usr/lib", "EGL_PLATFORM=surfaceless", "GALLIUM_DRIVER=softpipe", "MESA_SHADER_CACHE_DISABLE=true", "DROSS_BOOTSTRAP=1"],
        ),
    };
    if display.driver.is_none() {
        start_unix(boot, system);
    }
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
    let (Some(_), Some(image)) = (&display.driver, boot.handle("module/oscar-glcheck")) else { return };
    let environment = [
        "LD_PRELOAD=/usr/lib/libgpud_drm.so",
        "LD_LIBRARY_PATH=/usr/lib",
        "GPUD_SOCKET=/run/gpud/cedar.sock",
        "EGL_PLATFORM=surfaceless",
        "DROSS_BOOTSTRAP=1",
    ];
    let handover = Builder::default().handle("window", window).send().expect("window handover");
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
    for iteration in 0..4 {
        let before = sys::system_memory_info(resources.system)
            .unwrap()
            .physical_free;
        let (memory, physical) = sys::dma_buffer_create(resource, 16384).unwrap();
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
        let status: i64;
        unsafe {
            core::arch::asm!("ecall",in("a7") dross_abi::sys::DMA_BUFFER|dross_abi::NATIVE,
            inlateout("a0") resource.0 as u64=>status,inlateout("a1") 0u64=>_,
            in("a2") 8192u64,in("a3") 0u64,in("a4") 0u64,in("a5") 0u64,options(nostack));
        }
        assert_ne!(status, 0, "invalid DMA output pointer");
        if iteration > 0 {
            assert_eq!(
                sys::system_memory_info(resources.system)
                    .unwrap()
                    .physical_free,
                before,
                "DMA allocation/failed-publication reclaim"
            );
        }
    }
    println!("rv-desktop: trusted DMA allocation, rollback and reclamation PASS");
}
