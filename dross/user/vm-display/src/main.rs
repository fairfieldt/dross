//! vm-display: QEMU's `bochs-display` (PCI 1234:1111) as a display driver serving the scanout protocol
//! (SCANOUT, user/scanout), for a VM with no firmware framebuffer: five-vm. The window server acquires the
//! linear framebuffer in BAR 0 and draws into it, so PRESENT only counts frames. It runs as a `service`: a new run
//! sets the mode again, and the surface it hands out is the same memory.
#![no_std]
#![no_main]
extern crate alloc;
use bootinfo::{PixelFormat, splash::{Layout, Rotation}};
use oscar_scanout::{self as scanout, Info, Session, Step};
use dross_abi::rights;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, pci::Pci, println, sys};

dross_rt::main!(main);

const VENDOR: u16 = 0x1234;
const DEVICE: u16 = 0x1111;
/// The Bochs VBE registers, 16 bits each, at this offset of BAR 2 (QEMU hw/display/bochs-display.c).
const DISPI: u64 = 0x500;
const XRES: u64 = 1;
const YRES: u64 = 2;
const BPP: u64 = 3;
const ENABLE: u64 = 4;
const VIRT_WIDTH: u64 = 6;
const VIRT_HEIGHT: u64 = 7;
const ENABLED: u16 = 0x01;
const LINEAR: u16 = 0x40;

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("vm-display bootstrap");
    let mut service = dross_rt::service::Service::from(&b);
    let width = b.value_u64("width").unwrap_or(1280) as u32;
    let height = b.value_u64("height").unwrap_or(800) as u32;
    let pci = Pci::with_timeout(b.handle("pci").expect("pcid connection"), 2000);
    let device = match pci.find(VENDOR, DEVICE, 0).and_then(|bdf| pci.open(bdf)) {
        Ok(device) => device,
        Err(error) => {
            println!("vm-display: no bochs-display: {error:?}");
            return 1;
        }
    };
    let framebuffer = device.map_bar(0).expect("framebuffer BAR");
    let registers = device.map_bar(2).expect("register BAR");
    let command = device.config_read(4, 2).expect("command");
    device.config_write(4, 2, command | 2).expect("memory decoding");
    let bytes = (width as u64 * height as u64 * 4).next_multiple_of(4096);
    let total = sys::mem_size(framebuffer.mem).expect("framebuffer size");
    assert!(bytes <= total, "{width}x{height} does not fit the {total} byte framebuffer");
    let write = |register: u64, value: u16| registers.write16((DISPI + register * 2) as usize, value);
    write(ENABLE, 0);
    for (register, value) in [(XRES, width as u16), (YRES, height as u16), (BPP, 32), (VIRT_WIDTH, width as u16), (VIRT_HEIGHT, height as u16)] {
        write(register, value);
    }
    let mut splash = scanout::boot::BootLog::source(&b).and_then(|source| {
        let layout = Layout::new(width as usize, height as usize, width as usize, bytes, PixelFormat::Bgr, Rotation::Normal)?;
        let base = framebuffer.as_ptr().cast::<u32>();
        // The BAR is mapped and this process owns the disabled output.
        layout.draw(|i, color| unsafe { base.add(i).write_volatile(color) });
        dross_rt::io::device_fence();
        Some((layout, scanout::boot::BootLog::new(source)))
    });
    write(ENABLE, ENABLED | LINEAR);
    println!("vm-display: {width}x{height} on {:04x}, run {}", device.bdf(), service.start());
    let channel = b.handle("scanout").expect("scanout channel");
    let notify = sys::notify_create().unwrap();
    sys::channel_bind(channel, notify, 1).unwrap();
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, notify, 2).unwrap();
    }
    // A run init stopped hands the window server's lease to the next, which carries on with it.
    let mut session = match service.handoff() {
        Some(handoff) if handoff.bytes.len() == 5 => {
            let frame = u32::from_le_bytes(handoff.bytes[1..5].try_into().unwrap());
            println!("vm-display: resumed the scanout lease, held {}, frame {frame}", handoff.bytes[0]);
            Session::resumed(handoff.bytes[0] != 0, frame)
        }
        _ => Session::default(),
    };
    let info = |frame| Info { width, height, pitch: width, frame, bytes };
    let mut request = [0u8; 8];
    loop {
        let deadline = splash.as_ref().map_or(dross_rt::FOREVER, |(_, log)| log.deadline());
        let bits = sys::notify_wait(notify, deadline).unwrap_or(0);
        if bits & 2 != 0 && service.stop_requested() {
            let mut state = [session.held() as u8, 0, 0, 0, 0];
            state[1..].copy_from_slice(&session.frame().to_le_bytes());
            println!("vm-display: stopping, handing over the lease: {:?}", service.stopped(&state, &[]));
            return 0;
        }
        loop {
            let n = match sys::channel_read(channel, &mut request, &mut [], 0) {
                Ok((n, _)) => n,
                Err(Error::PeerClosed) => return 0,
                Err(_) => break,
            };
            let Some(decoded) = scanout::decode(&request[..n]) else {
                let _ = sys::channel_write(channel, &scanout::status_reply(scanout::EINVAL), &[]);
                continue;
            };
            let _ = match session.step(decoded) {
                Step::Refuse(status) if matches!(decoded, scanout::Request::Present) =>
                    sys::channel_write(channel, &scanout::present_reply(status, session.frame()), &[]),
                Step::Refuse(status) => sys::channel_write(channel, &scanout::status_reply(status), &[]),
                Step::Acquire => {
                    match sys::dup(framebuffer.mem, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER) {
                        Ok(surface) => {
                            // ACQUIRE transfers direct access to the visible
                            // BAR, so stop writing before sending the reply.
                            splash = None;
                            session.acquired();
                            sys::channel_write(channel, &scanout::acquire_reply(&info(session.frame())), &[surface])
                        }
                        Err(_) => sys::channel_write(channel, &scanout::status_reply(scanout::EIO), &[]),
                    }
                }
                // The window server draws into the scanned-out memory itself: nothing to copy or flip.
                Step::Present => match session.presented(true) {
                    Ok(frame) => sys::channel_write(channel, &scanout::present_reply(0, frame), &[]),
                    Err(status) => sys::channel_write(channel, &scanout::present_reply(status, session.frame()), &[]),
                },
                Step::Release => sys::channel_write(channel, &scanout::status_reply(session.released(true)), &[]),
                Step::Released => sys::channel_write(channel, &scanout::status_reply(0), &[]),
            };
        }
        if let Some((layout, log)) = &mut splash
            && let Some(log) = log.update(sys::clock())
        {
            let base = framebuffer.as_ptr().cast::<u32>();
            // No client holds a scanout lease while the splash is active.
            layout.draw_log(log, |i, color| unsafe { base.add(i).write_volatile(color) });
            dross_rt::io::device_fence();
        }
    }
}
