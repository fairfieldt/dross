//! oscar-screenshot: gives a picture of the screen to whoever connects, for tests on machines with no other way to see
//! it. Each TCP connection to `port` is sent one binary PPM of the screen as the window server composes it, then closed:
//! `nc MACHINE PORT < /dev/null > screen.ppm`. A connection that first sends the line `click X Y` has the pointer's button
//! pressed and released there, in the picture's own pixels, and gets its picture a moment later: a test's hand on a
//! machine nobody is at. `tap X Y` does the same and answers only `ok`, and `crop X Y W H` gives only that part of the
//! screen: both for a network too slow for whole pictures. `open COMMAND` has the launcher start that program, as a tap on
//! Home would (`echo open quake | nc MACHINE PORT`), and answers `ok`.
//! Bootstrap: `windowd`, the session's `screenshot` channel; `network`, a listen
//! grant from the network service (`native/listen`); value `port`. Only test graphs start it.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::network::{Endpoint, Network, TcpStream, listener_rights, stream_rights},
    sys,
};
use oscar_desktop_native::windowd::{SCREENSHOT, SCREENSHOT_CLICK, SCREENSHOT_OPEN};

fn soon(seconds: u64) -> Deadline {
    Deadline::from_now(Duration::from_secs(seconds))
}

/// The screen, or the part of it in `crop` (x, y, width, height), as a PPM. None if the window server doesn't answer.
fn picture(windowd: Handle, crop: Option<(usize, usize, usize, usize)>) -> Option<Vec<u8>> {
    let mut answer = [0u8; 16];
    let mut handles = [Handle(0); 1];
    // An answer nothing read, from a connection that went away first.
    while let Ok((_, count)) = sys::channel_read(windowd, &mut answer, &mut handles, 0) {
        if count == 1 {
            let _ = sys::close(handles[0]);
        }
    }
    sys::channel_write(windowd, SCREENSHOT, &[]).ok()?;
    let (n, count) = sys::channel_read(windowd, &mut answer, &mut handles, sys::after_ms(5000)).ok()?;
    if count != 1 {
        return None;
    }
    let memory = handles[0];
    let image = (|| {
        if n != 12 || answer[..4] != *SCREENSHOT {
            return None;
        }
        let width = u32::from_le_bytes(answer[4..8].try_into().unwrap()) as usize;
        let height = u32::from_le_bytes(answer[8..12].try_into().unwrap()) as usize;
        let bytes = width.checked_mul(height)?.checked_mul(4)?;
        let size = sys::mem_size(memory).ok()?;
        if bytes == 0 || bytes as u64 > size {
            return None;
        }
        let at = sys::vm_map(memory, 0, size, 0, dross_abi::vm::READ).ok()?;
        // SAFETY: the mapping just made is readable for `size` bytes, which covers the pixels, until it's unmapped below.
        let pixels = unsafe { core::slice::from_raw_parts(at as *const u8, bytes) };
        let (x, y, w, h) = crop.unwrap_or((0, 0, width, height));
        let (x, y) = (x.min(width), y.min(height));
        let (w, h) = (w.min(width - x), h.min(height - y));
        let mut image = format!("P6\n{w} {h}\n255\n").into_bytes();
        image.reserve(w * h * 3);
        for row in pixels.chunks_exact(width * 4).skip(y).take(h) {
            for pixel in row[x * 4..(x + w) * 4].chunks_exact(4) {
                image.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            }
        }
        let _ = sys::vm_unmap(at, size);
        Some(image)
    })();
    let _ = sys::close(memory);
    image
}

enum Asked {
    /// A press at this place, and whether a picture follows.
    Click(i32, i32, bool),
    Crop(usize, usize, usize, usize),
    /// A program's command, for the launcher.
    Open(alloc::string::String),
}
/// `click X Y`, `tap X Y` or `crop X Y W H`, if that's what the connection says first. One that says nothing is only
/// asking for a picture.
fn asked(stream: &mut TcpStream) -> Option<Asked> {
    use dross_rt::protocol::network::ReadResult;
    let Ok(ReadResult::Data(data)) = stream.read_wait(64, Deadline::from_now(Duration::from_millis(700))) else { return None };
    let line = core::str::from_utf8(data.bytes()).ok()?;
    let mut words = line.split_whitespace();
    let word = words.next()?;
    let mut number = || words.next()?.parse::<i32>().ok();
    match word {
        "click" => Some(Asked::Click(number()?, number()?, true)),
        "tap" => Some(Asked::Click(number()?, number()?, false)),
        "open" => {
            let command = words.next()?;
            (command.len() <= 32 && command.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                .then(|| alloc::string::String::from(command))
                .map(Asked::Open)
        }
        "crop" => {
            let mut part = || number().and_then(|n| usize::try_from(n).ok());
            Some(Asked::Crop(part()?, part()?, part()?, part()?))
        }
        _ => None,
    }
}

fn send(stream: &mut TcpStream, windowd: Handle) -> bool {
    let asked = asked(stream);
    if let Some(Asked::Open(command)) = &asked {
        let mut request = SCREENSHOT_OPEN.to_vec();
        request.extend_from_slice(command.as_bytes());
        let _ = sys::channel_write(windowd, &request, &[]);
        println!("screenshot: open {command}");
        let sent = stream.write_all(b"ok\n", soon(5)).is_ok();
        let _ = stream.shutdown_send(soon(5));
        return sent;
    }
    let crop = match asked {
        Some(Asked::Crop(x, y, w, h)) => Some((x, y, w, h)),
        _ => None,
    };
    if let Some(Asked::Click(x, y, picture)) = asked {
        let mut request = [0; 12];
        request[..4].copy_from_slice(SCREENSHOT_CLICK);
        request[4..8].copy_from_slice(&x.to_le_bytes());
        request[8..].copy_from_slice(&y.to_le_bytes());
        let _ = sys::channel_write(windowd, &request, &[]);
        println!("screenshot: click {x} {y}");
        if !picture {
            let sent = stream.write_all(b"ok\n", soon(5)).is_ok();
            let _ = stream.shutdown_send(soon(5));
            return sent;
        }
        // Long enough for a window to open and draw.
        dross_rt::thread::sleep(Duration::from_millis(1500));
    }
    let Some(image) = picture(windowd, crop) else { return false };
    let sent = stream.write_all(&image, soon(30)).is_ok();
    let _ = stream.shutdown_send(soon(5));
    sent
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let (Some(windowd), Some(network), Some(port)) = (b.handle("windowd"), b.handle("network"), b.value_u64("port")) else {
        println!("screenshot: needs windowd, network and port");
        return 1;
    };
    // SAFETY: the bootstrap's handle, which only this uses.
    let Ok(mut network) = Network::new(unsafe { OwnedHandle::from_raw(network) }) else { return 1 };
    // The network service may still be starting.
    let mut listener = loop {
        match network.listen_tcp(Endpoint::v4([0, 0, 0, 0], port as u16), listener_rights::ALL, stream_rights::ALL, 2, soon(10)) {
            Ok(listener) => break listener,
            Err(error) if network.is_retired() => {
                println!("screenshot: listen {error:?}");
                return 1;
            }
            Err(_) => dross_rt::thread::sleep(Duration::from_millis(500)),
        }
    };
    println!("screenshot: listening on port {port}");
    loop {
        match listener.accept_wait(stream_rights::ALL, soon(3600)) {
            Ok(mut stream) => {
                let sent = send(&mut stream, windowd);
                println!("screenshot: {}", if sent { "sent" } else { "not sent" });
            }
            Err(_) => dross_rt::thread::sleep(Duration::from_millis(200)),
        }
    }
}
