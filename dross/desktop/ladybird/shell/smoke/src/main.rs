//! Native C-ABI bridge acceptance against the production CPU window server.
use dross_rt::{
    Handle,
    bootstrap::{self, Builder},
    sys,
};
use oscar_desktop::protocol::{Input, KeyState, Message, Packet};
use oscar_ladybird_shell::*;

unsafe extern "C" {
    fn ladybird_c_frame(
        bridge: *mut std::ffi::c_void,
        generation: u64,
        width: u32,
        height: u32,
        rgba: *const u8,
        len: usize,
    ) -> i32;
}
fn image(bytes: &[u8]) -> Handle {
    let span = (bytes.len() as u64).next_multiple_of(4096);
    let memory = sys::mem_create(span, 0).unwrap();
    let at = sys::vm_map(memory, 0, span, 0, 3).unwrap();
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
    }
    sys::vm_unmap(at, span).unwrap();
    memory
}
fn bytes(text: &str) -> Bytes {
    Bytes {
        data: text.as_ptr(),
        len: text.len(),
    }
}
fn input(seat: Handle, input: Input) {
    sys::channel_write(
        seat,
        &Packet::new(0, 0, Message::Input(input)).encode().unwrap(),
        &[],
    )
    .unwrap();
}
fn until(bridge: *mut Bridge, mut predicate: impl FnMut(&EngineEvent) -> bool) -> EngineEvent {
    let deadline = sys::after_ms(5000);
    loop {
        assert!(sys::clock() < deadline, "bridge event deadline");
        let mut event = EngineEvent::default();
        let result = unsafe { oscar_ladybird_poll(bridge, 20, &mut event) };
        assert!(result >= 0, "bridge poll={result}");
        if result == 1 {
            if predicate(&event) {
                return event;
            }
        }
    }
}
/// A real native channel and shared surface, with a deliberately broken peer.
/// This verifies the deadline remains effective even while other events arrive.
fn missing_frame_ack(font: &[u8], flood: bool) {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    let (client, peer) = sys::channel_create().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let server_stop = stop.clone();
    let server = std::thread::spawn(move || {
        let mut buffer = vec![0; oscar_desktop::protocol::MAX_PACKET];
        let mut handles = [Handle(0); dross_rt::abi::MSG_HANDLES];
        let (length, count) = sys::channel_read(peer, &mut buffer, &mut handles, sys::after_ms(5000)).unwrap();
        assert_eq!(count, 0);
        let request = Packet::decode(&buffer[..length]).unwrap();
        let Message::CreateShared { width, height, .. } = request.message else { panic!("shared window create"); };
        let memory = sys::mem_create((u64::from(width) * u64::from(height) * 4).next_multiple_of(16384), 0).unwrap();
        let created = Packet::new(request.serial, 1, Message::CreatedShared { width, height }).encode().unwrap();
        sys::channel_write(peer, &created, &[memory]).unwrap();
        let focus = Packet::new(1, 1, Message::Focus(true)).encode().unwrap();
        let mut presents = 0;
        while !server_stop.load(Ordering::Acquire) {
            if flood {
                match sys::channel_write(peer, &focus, &[]) {
                    Ok(()) | Err(dross_rt::Error::ShouldWait) => {},
                    Err(dross_rt::Error::PeerClosed) => break,
                    other => panic!("focus traffic: {other:?}"),
                }
            }
            match sys::channel_read(peer, &mut buffer, &mut handles, 0) {
                Ok((length, count)) => {
                    assert_eq!(count, 0);
                    if matches!(Packet::decode(&buffer[..length]).unwrap().message,
                        Message::PresentShared { .. } | Message::PresentConfigured { .. }) { presents += 1; }
                }
                Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => {},
                Err(dross_rt::Error::PeerClosed) => break,
                other => panic!("window traffic: {other:?}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        sys::close(peer).unwrap();
        assert!(presents > 0, "the server received a real frame");
    });
    let bridge = unsafe { oscar_ladybird_open(client.0, 320, 240, Bytes { data: font.as_ptr(), len: font.len() }) };
    assert!(!bridge.is_null());
    until(bridge, |event| event.kind == 1);
    std::thread::sleep(std::time::Duration::from_millis(3250));
    let started = sys::clock();
    let mut calls = 0;
    loop {
        calls += 1;
        assert!(calls <= 2 * dross_rt::abi::CHANNEL_DEPTH, "continuous input postponed the frame deadline");
        let mut event = EngineEvent::default();
        let result = unsafe { oscar_ladybird_poll(bridge, 20, &mut event) };
        if result < 0 { assert_eq!(result, PLATFORM); break; }
        assert_ne!(event.kind, 3, "withheld FrameDone cannot acknowledge a frame");
    }
    assert!(sys::clock().saturating_sub(started) < 1_000_000_000, "overdue ACK check remains bounded");
    stop.store(true, Ordering::Release);
    unsafe { oscar_ladybird_destroy(bridge) };
    server.join().unwrap();
    println!("ladybird-shell: withheld frame ACK rejected, continuous input {flood}, polls {calls}");
}

fn main() {
    let _boot = dross_host::take_bootstrap().expect("native bootstrap");
    assert_eq!(std::mem::size_of::<EngineEvent>(), 528);
    assert_eq!(std::mem::offset_of!(EngineEvent, text), 64);
    assert_eq!(std::mem::offset_of!(EngineEvent, touches), 80);
    assert_eq!(std::mem::offset_of!(EngineEvent, segments), 272);
    assert_eq!(std::mem::size_of::<EngineTab>(), 48);
    let session_image = image(include_bytes!(env!("OSCAR_LADYBIRD_SESSION")));
    let windowd_image = image(include_bytes!(env!("OSCAR_LADYBIRD_WINDOWD")));
    let (width, height, stride, offset) = (1024u64, 768u64, 1032u64, 4096u64);
    let span = (offset + stride * height * 4).next_multiple_of(4096);
    let display = sys::mem_create(span, 0).unwrap();
    let at = sys::vm_map(display, 0, span, 0, 1).unwrap();
    let (seat, input_channel) = sys::channel_create().unwrap();
    let (control, lifetime) = sys::channel_create().unwrap();
    let (window, client) = sys::channel_create().unwrap();
    let (small_window, small_client) = sys::channel_create().unwrap();
    let session = bootstrap::spawn(
        session_image,
        "ladybird-test-session",
        Builder::default()
            .handle(
                "display",
                sys::dup(display, dross_rt::abi::rights::ALL).unwrap(),
            )
            .handle("input", input_channel)
            .handle("shutdown", lifetime)
            .handle("client/ladybird", client)
            .handle("client/ladybird-small", small_client)
            .handle("module/oscar-windowd", windowd_image)
            .value("app", "none")
            .value("width", "1024")
            .value("height", "768")
            .value("stride", "1032")
            .value("offset", "4096")
            .value("format", "bgr")
            .value("boot-epoch", "1700000000"),
        u64::MAX,
    )
    .unwrap();
    sys::close(session_image).unwrap();
    let font = include_bytes!("../../../../fonts/NotoSans-Regular.ttf");
    let bridge = unsafe {
        oscar_ladybird_open(
            window.0,
            800,
            600,
            Bytes {
                data: font.as_ptr(),
                len: font.len(),
            },
        )
    };
    assert!(!bridge.is_null());
    let tabs = [EngineTab {
        id: 1,
        title: bytes("Ladybird bridge"),
        url: bytes("about:blank"),
        flags: 0,
    }];
    assert_eq!(
        unsafe { oscar_ladybird_tabs(bridge, tabs.as_ptr(), tabs.len(), 1) },
        0
    );
    println!("ladybird-shell: waiting initial viewport");
    let viewport = until(bridge, |event| event.kind == 1 && event.generation == 2);
    assert_eq!((viewport.width, viewport.height), (800, 512));
    let mut rgba = vec![0; 800 * 512 * 4];
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[34, 170, 85, 255]);
    }
    assert_eq!(
        unsafe {
            ladybird_c_frame(
                bridge.cast(),
                viewport.generation,
                800,
                512,
                rgba.as_ptr(),
                rgba.len(),
            )
        },
        0
    );
    // An engine call can occupy this thread while windowd already owns and
    // acknowledges the submitted frame. Poll must read that queued ACK before
    // deciding the server missed its deadline.
    println!("ladybird-shell: delaying engine while frame ACK is queued");
    std::thread::sleep(std::time::Duration::from_millis(3250));
    // A generation can have several chrome/page frames. Observe the actual
    // framebuffer as well as FrameDone, so an earlier chrome ACK cannot pass.
    println!("ladybird-shell: waiting initial pixels");
    let mut count = 0;
    let mut acknowledged = false;
    let deadline = sys::after_ms(5000);
    while count < 300_000 || !acknowledged {
        assert!(sys::clock() < deadline, "page framebuffer deadline");
        let mut event = EngineEvent::default();
        let status = unsafe { oscar_ladybird_poll(bridge, 20, &mut event) };
        assert!(status >= 0);
        acknowledged |= status == 1 && event.kind == 3 && event.generation == viewport.generation;
        count = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter(|(x, y)| unsafe {
                (((at + offset) as *const u32)
                    .add((y * stride + x) as usize)
                    .read_volatile()
                    & 0x00ff_ffff)
                    == 0x0022aa55
            })
            .count();
    }
    println!("ladybird-shell: C ABI and real compositor RGBA/FrameDone passed pixels={count}");
    // Real seat input is routed through windowd, never fabricated at the bridge.
    for down in [false, true, false] {
        input(
            seat,
            Input::Pointer {
                x: 120,
                y: 220,
                down,
            },
        );
    }
    for state in [KeyState::Press, KeyState::Release] {
        input(
            seat,
            Input::SeatKey {
                usage: 4,
                state,
                modifiers: 0,
            },
        );
    }
    until(bridge, |event| {
        event.kind == 23
            && unsafe { std::slice::from_raw_parts(event.text.data, event.text.len) } == b"a"
    });
    println!("ladybird-shell: real seat focus and committed text passed");
    for (x, y, down) in [
        (882, 667, false),
        (882, 667, true),
        (682, 567, true),
        (682, 567, false),
    ] {
        input(seat, Input::Pointer { x, y, down });
    }
    let resized = until(bridge, |event| {
        event.kind == 1 && event.width == 600 && event.height == 412
    });
    assert_eq!(
        unsafe {
            ladybird_c_frame(
                bridge.cast(),
                viewport.generation,
                800,
                512,
                rgba.as_ptr(),
                rgba.len(),
            )
        },
        STALE
    );
    rgba.resize(600 * 412 * 4, 0);
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[34, 170, 85, 255]);
    }
    assert_eq!(
        unsafe {
            ladybird_c_frame(
                bridge.cast(),
                resized.generation,
                600,
                412,
                rgba.as_ptr(),
                rgba.len(),
            )
        },
        0
    );
    until(bridge, |event| {
        event.kind == 3 && event.generation == resized.generation
    });
    println!("ladybird-shell: real resize and stale frame rejection passed");
    for down in [false, true, false] {
        input(
            seat,
            Input::Pointer {
                x: 671,
                y: 52,
                down,
            },
        );
    }
    until(bridge, |event| event.kind == 2);
    unsafe {
        oscar_ladybird_destroy(bridge);
    }
    let small = unsafe {
        oscar_ladybird_open(
            small_window.0,
            1600,
            1200,
            Bytes {
                data: font.as_ptr(),
                len: font.len(),
            },
        )
    };
    assert!(!small.is_null());
    let granted = until(small, |event| event.kind == 1);
    assert!(granted.width < 1600 && granted.height < 1200 - 88);
    assert!(granted.width <= 1024 && granted.height <= 768 - 88);
    let mut small_rgba = vec![0; granted.width as usize * granted.height as usize * 4];
    for pixel in small_rgba.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[68, 102, 204, 255]);
    }
    assert_eq!(
        unsafe {
            ladybird_c_frame(
                small.cast(),
                granted.generation,
                granted.width,
                granted.height,
                small_rgba.as_ptr(),
                small_rgba.len(),
            )
        },
        0
    );
    let mut small_acknowledged = false;
    let deadline = sys::after_ms(5000);
    loop {
        assert!(sys::clock() < deadline, "granted geometry display deadline");
        let mut event = EngineEvent::default();
        let status = unsafe { oscar_ladybird_poll(small, 20, &mut event) };
        assert!(status >= 0);
        small_acknowledged |=
            status == 1 && event.kind == 3 && event.generation == granted.generation;
        let colored = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .filter(|(x, y)| unsafe {
                (((at + offset) as *const u32)
                    .add((y * stride + x) as usize)
                    .read_volatile()
                    & 0x00ff_ffff)
                    == 0x004466cc
            })
            .count();
        if small_acknowledged && colored > 100_000 {
            break;
        }
    }
    unsafe { oscar_ladybird_destroy(small) };
    println!(
        "ladybird-shell: server-granted initial viewport {}x{} and real pixels passed",
        granted.width, granted.height
    );
    sys::channel_write(control, b"stop", &[]).unwrap();
    let mut reply = [0; 8];
    assert_eq!(
        sys::channel_read(control, &mut reply, &mut [], sys::after_ms(3000)).unwrap(),
        (8, 0)
    );
    assert_eq!(i64::from_le_bytes(reply), 0);
    assert_eq!(sys::process_wait(session, sys::after_ms(3000)).unwrap(), 0);
    for handle in [seat, control, session, display] {
        sys::close(handle).unwrap();
    }
    sys::vm_unmap(at, span).unwrap();
    missing_frame_ack(font, false);
    missing_frame_ack(font, true);
    println!("ladybird-shell: native C bridge window/input/resize/close PASS");
}
