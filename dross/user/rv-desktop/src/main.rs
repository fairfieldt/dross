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
use oscar_desktop::protocol::{Input, Key, Message, Mods, Packet};
use oscar_desktop_native::window::Window;
dross_rt::main!(main);
const WINDOWD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_WINDOWD"));
const TRASH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/DROSS_RV_TRASH"));
fn main(boot: Handle) -> i32 {
    rv_gpu::run(boot, desktop)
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
struct Display {
    _gpu: Option<rv_gpu::Framebuffer>,
    presenter: Option<rv_gpu::Presenter>,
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
    fn new(mut gpu: Option<rv_gpu::Framebuffer>, resources: rv_gpu::BootResources) -> Self {
        let authority = resources.dma;
        let physical = gpu.is_some();
        let pci = gpu.as_ref().map(|gpu| gpu.pci_broker());
        // Coherent staging avoids per-pixel PCI writes. End-to-end evidence:
        // results/rv64/cedar-20261105/present-repeat-staged-1.log
        // results/rv64/cedar-20261105/present-repeat-cpu-1.log
        if let (Some(gpu), Some(authority)) = (&mut gpu, authority) {
            if let Err(error) = gpu.prepare_staging(authority) {
                println!(
                    "rv-desktop: coherent GPU staging unavailable {error:?}; using CPU scanout"
                );
            }
        }
        let (mut audio, mut audio_unproven) = (None, false);
        if let (Some(gpu), Some(_)) = (&mut gpu, authority) {
            use rv_audio::service::{Service, StartError};
            match Service::start(resources.platform, gpu) {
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
            let len = 800 * 600 * 4;
            let len = (len + 4095) & !4095;
            (sys::mem_create(len, 0).unwrap(), len, 800, 600, 800)
        };
        let at = sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE).unwrap();
        let mut presenter = None;
        let memory = if let Some(staging) = gpu.as_ref().and_then(|gpu| gpu.staging_memory()) {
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
        let found = (0..self.height).step_by(16).any(|y| {
            (0..self.width).step_by(16).any(|x| unsafe {
                ((self.at + (y as u64 * self.pitch as u64 + x as u64) * 4) as *const u32)
                    .read_volatile()
                    == color
            })
        });
        dross_rt::io::device_fence();
        found
    }
    fn wait_color(&self, color: u32) {
        let end = sys::after_ms(5000);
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
        if let Some(presenter) = self.presenter.take() {
            presenter.stop();
        }
        sys::vm_unmap(self.at, self.len).unwrap();
        sys::close(self.memory).unwrap();
    }
}
fn send_input(channel: Handle, input: Input) {
    let bytes = Packet::new(0, 0, Message::Input(input)).encode().unwrap();
    sys::channel_write(channel, &bytes, &[]).expect("trusted seat input");
}
fn frame(window: &mut Window, color: u32) {
    let (w, h) = window.dimensions();
    window.present(&vec![color; (w * h) as usize]).unwrap();
    let end = sys::after_ms(5000);
    while !window.can_present() {
        window.poll(end).expect("shared frame acknowledgement");
    }
}
fn desktop(gpu: Option<rv_gpu::Framebuffer>, resources: rv_gpu::BootResources) -> i32 {
    dma_checks(resources);
    let mut display = Display::new(gpu, resources);
    let headless = !display.physical;
    let (input, seat) = sys::channel_create().unwrap();
    let (control, lifetime) = sys::channel_create().unwrap();
    let (probe, probe_server) = sys::channel_create().unwrap();
    let (app, app_server) = sys::channel_create().unwrap();
    let account = sys::account_create(resources.system, 128 << 20).expect("desktop budget");
    let module = image(WINDOWD);
    let mut setup = Builder::default()
        .handle(
            "display",
            sys::dup(
                display.memory,
                rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
            )
            .unwrap(),
        )
        .handle("input", seat)
        .handle("control", lifetime)
        .handle("client/probe", probe_server)
        .handle("client/trash", app_server)
        .value("width", &format!("{}", display.width))
        .value("height", &format!("{}", display.height))
        .value("stride", &format!("{}", display.pitch))
        .value("format", "bgr");
    if let Some(presenter) = &display.presenter {
        setup = setup.handle("present", presenter.client());
    }
    let server = bootstrap::spawn_in(account, module, "oscar-windowd", setup, u64::MAX)
        .expect("spawn compositor");
    sys::close(module).unwrap();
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
    // Ctrl-D exits the supervisor; other ASCII input uses the existing seat ABI.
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
        let sound = display.audio.as_ref().and_then(|audio| audio.connect().ok());
        let mut sounding = false;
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
                // Ctrl-G plays one quiet check clip through the audio service.
                if let (7, Some(sound), false) = (byte, sound, sounding) {
                    let clip = audiod::pcm::audit(24000).expect("audio check clip");
                    sounding = rv_audio::service::send_clip(sound, 1, &clip).is_ok();
                }
                if let Some(key) = match byte {
                    b'\r' | b'\n' => Some(Key::Enter),
                    8 | 127 => Some(Key::Backspace),
                    b'\t' => Some(Key::Tab),
                    27 => Some(Key::Escape),
                    32..=126 => Some(Key::Character(byte as char)),
                    _ => None,
                } {
                    send_input(input, Input::Key { key, mods: Mods(0) });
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
        if let Some(sound) = sound {
            sys::close(sound).unwrap();
        }
    }
    sys::close(control).unwrap();
    assert_eq!(sys::process_wait(server, sys::after_ms(5000)).unwrap(), 0);
    assert_eq!(sys::process_wait(client, sys::after_ms(5000)).unwrap(), 0);
    sys::close(server).unwrap();
    sys::close(client).unwrap();
    sys::close(input).unwrap();
    assert_eq!(
        sys::account_info(account).unwrap()[0],
        0,
        "desktop process/surface reclamation"
    );
    sys::close(account).unwrap();
    println!("rv-desktop: compositor, terminal and surface reclamation PASS");
    // Audio stops before the GPU owner restores AFMT and the shared bridges. An
    // unproven HDA stop keeps all of it, including Drop's rollback, for a failed halt.
    if let Some(audio) = display.audio.take() {
        if audio.stop().is_err() {
            display.audio_unproven = true;
        }
    }
    if display.audio_unproven {
        core::mem::forget(display);
        return 1;
    }
    0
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
