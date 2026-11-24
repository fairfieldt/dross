//! End-to-end browser acceptance through real Oscar windows and seat input.
#[path = "../network.rs"]
mod network;
mod local_file;
mod picker;
mod launcher;
mod interactions;
mod find;
mod clipboard;
mod typing;
mod graphics;
use dross_rt::{
    abi::rights,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    launch,
    owned::{Channel, Memory, Message, OwnedHandle, Process},
    sys,
};
use oscar_desktop::protocol::{Input, KeyState, Message as WindowMessage, Packet};

const READ_ONLY: u32 = rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER;
const WIDTH: u64 = 1024;
const HEIGHT: u64 = 768;
const STRIDE: u64 = 1032;
const OFFSET: u64 = 4096;
const SPAN: u64 = (OFFSET + STRIDE * HEIGHT * 4).next_multiple_of(4096);
const HTML: &str = include_str!("page.html");

fn take(boot: &mut Bootstrap, name: &str) -> OwnedHandle {
    let index = boot.handles.iter().position(|(key, _)| key == name).expect(name);
    unsafe { OwnedHandle::from_raw(boot.handles.swap_remove(index).1) }
}

fn image(bytes: &[u8]) -> Memory {
    let span = (bytes.len() as u64).next_multiple_of(4096);
    let raw = sys::mem_create(span, 0).unwrap();
    let at = sys::vm_map(raw, 0, span, 0, 3).unwrap();
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
    sys::vm_unmap(at, span).unwrap();
    unsafe { Memory::from_raw(raw) }
}

fn grant(message: &mut Message, name: &str, handle: OwnedHandle) {
    message.try_extend_bytes(format!("@{name}\n").as_bytes()).unwrap();
    message.try_push_handle(handle).unwrap();
}

fn input(seat: &Channel, input: Input) {
    let packet = Packet::new(0, 0, WindowMessage::Input(input)).encode().unwrap();
    sys::channel_write(seat.as_handle().as_raw(), &packet, &[]).unwrap();
}

fn click(seat: &Channel, x: i32, y: i32) {
    for down in [false, true, false] {
        input(seat, Input::Pointer { x, y, down });
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn key(seat: &Channel, usage: u8, modifiers: u8) {
    for state in [KeyState::Press, KeyState::Release] {
        input(seat, Input::SeatKey { usage, state, modifiers });
    }
}

#[derive(Clone, Copy, Debug)]
struct Region { count: usize, left: i32, top: i32, right: i32, bottom: i32 }
impl Region {
    fn center(self) -> (i32, i32) { ((self.left+self.right)/2, (self.top+self.bottom)/2) }
}

fn region(at: u64, color: u32) -> Region {
    let mut result = Region { count: 0, left: WIDTH as i32, top: HEIGHT as i32, right: 0, bottom: 0 };
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let pixel = unsafe { ((at + OFFSET) as *const u32).add((y*STRIDE+x) as usize).read_volatile() };
            if pixel & 0x00ff_ffff == color {
                result.count += 1;
                result.left = result.left.min(x as i32);
                result.top = result.top.min(y as i32);
                result.right = result.right.max(x as i32);
                result.bottom = result.bottom.max(y as i32);
            }
        }
    }
    result
}

fn wait_color(at: u64, process: &Process, color: u32, minimum: usize) -> Region {
    let deadline = sys::after_ms(30_000);
    loop {
        let pixels = region(at, color);
        if pixels.count >= minimum { return pixels; }
        assert!(process.wait_until(Deadline::IMMEDIATE).is_err(), "browser exited before color {color:06x}");
        assert!(sys::clock() < deadline, "color {color:06x} missing: {pixels:?}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn wait_blank(at: u64, process: &Process) {
    let deadline = sys::after_ms(30_000);
    loop {
        // A partially painted previous page can contain both white pixels and
        // its old controls. Wait for the old page to disappear before the next
        // history or tab shortcut, so it cannot satisfy the following check.
        let white = region(at, 0xffffff);
        let button = region(at, 0xcc4422);
        if white.count >= 350_000 && button.count == 0 { return; }
        assert!(process.wait_until(Deadline::IMMEDIATE).is_err(), "browser exited before blank page");
        assert!(sys::clock() < deadline, "blank page missing: {white:?}, old button: {button:?}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn main() {
    dross_c_runtime::link();
    let mut boot = dross_host::take_bootstrap().expect("native VM bootstrap");
    let browser_image = take(&mut boot, "ladybird-browser-image").try_into_memory().unwrap();
    let mut grants = Vec::new();
    for name in ["ladybird-compositor-image", "ladybird-request-server-image", "ladybird-image-decoder-image",
        "ladybird-web-content-image", "ladybird-resources"] {
        grants.push((name, take(&mut boot, name).try_into_memory().unwrap()));
    }
    for name in ["ladybird-media-server-image", "ladybird-audio-server-image", "ladybird-video-decoder-image", "ladybird-web-rtc-image"] {
        if boot.handles.iter().any(|(key, _)| key == name) {
            grants.push((name, take(&mut boot, name).try_into_memory().unwrap()));
        }
    }
    println!("ladybird-browser-vm: {} helper images supplied", grants.len() - 1);
    let epoch = boot.value("boot-epoch").expect("real boot epoch").to_owned();
    let font = include_bytes!("../../../fonts/NotoSans-Regular.ttf");
    let font_image = image(font);
    let mut network = network::Fixture::new(take(&mut boot, "services"), take(&mut boot, "fixture-ethernet"), HTML);
    let roots_size = network.roots.len();
    let roots = image(&network.roots);
    grants.push(("ladybird-ca-roots", roots));
    let session_image = image(include_bytes!(env!("OSCAR_LADYBIRD_SESSION")));
    let windowd_image = image(include_bytes!(env!("OSCAR_LADYBIRD_WINDOWD")));
    let display = unsafe { Memory::from_raw(sys::mem_create(SPAN, 0).unwrap()) };
    let at = sys::vm_map(display.as_handle().as_raw(), 0, SPAN, 0, 1).unwrap();
    let (seat, input_channel) = Channel::pair().unwrap();
    let (control, lifetime) = Channel::pair().unwrap();
    let (window, client) = Channel::pair().unwrap();
    let (window_again, client_again) = Channel::pair().unwrap();
    let (window_local, client_local) = Channel::pair().unwrap();
    let (window_picker, client_picker) = Channel::pair().unwrap();
    let (launcher_window, launcher_server) = Channel::pair().unwrap();
    let (window_interactions, client_interactions) = Channel::pair().unwrap();
    let (window_find, client_find) = Channel::pair().unwrap();
    let (window_typing, client_typing) = Channel::pair().unwrap();
    let (window_graphics, client_graphics) = Channel::pair().unwrap();
    let (window_graphics_again, client_graphics_again) = Channel::pair().unwrap();
    let mut session_boot = Message::try_from_bytes(format!(
        "program ladybird-vm-session\napp none\nwidth {WIDTH}\nheight {HEIGHT}\nstride {STRIDE}\noffset {OFFSET}\nformat bgr\nboot-epoch {epoch}\nlayout us,us-intl,ar,test-composer\n").as_bytes()).unwrap();
    grant(&mut session_boot, "display", display.try_duplicate(rights::ALL).unwrap().into_untyped());
    grant(&mut session_boot, "input", input_channel.into_untyped());
    grant(&mut session_boot, "shutdown", lifetime.into_untyped());
    grant(&mut session_boot, "client/ladybird", client.into_untyped());
    grant(&mut session_boot, "client/ladybird-again", client_again.into_untyped());
    grant(&mut session_boot, "client/ladybird-local", client_local.into_untyped());
    grant(&mut session_boot, "client/ladybird-picker", client_picker.into_untyped());
    grant(&mut session_boot, "launcher", launcher_server.into_untyped());
    grant(&mut session_boot, "client/ladybird-interactions", client_interactions.into_untyped());
    grant(&mut session_boot, "client/ladybird-find", client_find.into_untyped());
    grant(&mut session_boot, "client/ladybird-typing", client_typing.into_untyped());
    grant(&mut session_boot, "client/ladybird-graphics", client_graphics.into_untyped());
    grant(&mut session_boot, "client/ladybird-graphics-again", client_graphics_again.into_untyped());
    grant(&mut session_boot, "module/oscar-windowd", windowd_image.into_untyped());
    let session = launch::spawn(session_image.as_handle(), "ladybird-vm-session", session_boot, Default::default()).unwrap();
    if !cfg!(feature = "graphics-only") {
    for (iteration, window) in [window, window_again].into_iter().enumerate() {
        let tls = iteration == 1;
        let url = network.url(tls);
        let mut app_boot = Message::try_from_bytes(format!(
            "program oscar-ladybird\narg {url}\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {}\nladybird-ca-roots-size {roots_size}\n",
            font.len()).as_bytes()).unwrap();
        grant(&mut app_boot, "window", window.into_untyped());
        grant(&mut app_boot, "services", network.browser_services());
        grant(&mut app_boot, "resolver", network.browser_resolver());
        grant(&mut app_boot, "ladybird-ui-font", font_image.try_duplicate(READ_ONLY).unwrap().into_untyped());
        for (name, memory) in &grants {
            grant(&mut app_boot, name, memory.try_duplicate(READ_ONLY).unwrap().into_untyped());
        }
        let deadline = Deadline::from_now(Duration::from_secs(5));
        let mut files = dross_host::files(deadline).expect("private profile filesystem");
        grant(&mut app_boot, "files", files.open_directory_endpoint("", true, deadline).unwrap());
        let browser = launch::spawn(browser_image.as_handle(), "Ladybird", app_boot, Default::default()).unwrap();
        // Windowd paints this shared display asynchronously. Wait for the full
        // 800x600 window's viewport before using its edges as input coordinates.
        let complete_by = sys::after_ms(30_000);
        let page = loop {
            let painted = wait_color(at, &browser, 0x123456, 200_000);
            if painted.right - painted.left + 1 == 800 && painted.bottom - painted.top + 1 == 600 - 88 {
                break painted;
            }
            assert!(sys::clock() < complete_by, "initial viewport incomplete: {painted:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        network.verify_requests(tls);
        println!("ladybird-browser-vm: original HTML/CSS over {} {iteration} {page:?}", if tls { "verified HTTPS" } else { "HTTP" });
        let button = wait_color(at, &browser, 0xcc4422, 6_000);
        let (x,y) = button.center();
        click(&seat, x, y);
        wait_color(at, &browser, 0x22aa55, 200_000);
        let field = wait_color(at, &browser, 0xddbbee, 6_000);
        let (x,y) = field.center();
        click(&seat, x, y);
        key(&seat, 4, 0);
        wait_color(at, &browser, 0x2255aa, 200_000);
        println!("ladybird-browser-vm: real pointer and keyboard reached DOM JavaScript");
        if tls { clipboard::run(&seat, at, &browser); }
        let link = wait_color(at, &browser, 0xeecc22, 6_000);
        let (x,y) = link.center();
        click(&seat, x, y);
        wait_blank(at, &browser);
        key(&seat, 80, 4); // Alt-Left through the native seat and browser chrome.
        wait_color(at, &browser, 0xcc4422, 6_000);
        key(&seat, 79, 4);
        wait_blank(at, &browser);
        key(&seat, 80, 4);
        wait_color(at, &browser, 0xcc4422, 6_000);
        println!("ladybird-browser-vm: native navigation, back and forward passed");
        key(&seat, 23, 1); // HID left Ctrl + T opens another tab.
        wait_blank(at, &browser);
        key(&seat, 43, 3); // Ctrl-Shift-Tab selects the original page.
        wait_color(at, &browser, 0xcc4422, 6_000);
        key(&seat, 26, 1); // Ctrl-W closes that tab, leaving the blank one.
        wait_blank(at, &browser);
        key(&seat, 23, 3); // Ctrl-Shift-T restores the closed tab.
        wait_color(at, &browser, 0xcc4422, 6_000);
        println!("ladybird-browser-vm: native tab creation, switching, close and restore passed");
        // Drag the actual window frame, using the rendered page to locate it.
        let right = page.right + 3;
        let bottom = page.bottom + 3;
        for (x,y,down) in [(right,bottom,false),(right,bottom,true),(right-160,bottom-100,true),(right-160,bottom-100,false)] {
            input(&seat, Input::Pointer { x, y, down });
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let deadline = sys::after_ms(10_000);
        let resized = loop {
            let red = region(at, 0xcc4422);
            let background = [0x123456,0x22aa55,0x2255aa].into_iter().map(|color|region(at,color)).max_by_key(|r|r.count).unwrap();
            if red.count >= 6_000 && background.count > 100_000 && background.right <= page.right-100 && background.bottom <= page.bottom-50 { break background; }
            assert!(sys::clock() < deadline, "browser did not redraw resized viewport: {background:?}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        println!("ladybird-browser-vm: native window resize rerendered the page");
        if iteration == 0 {
            // The desktop browser chrome occupies 88 pixels above its page.
            // Click the actual window server title-bar close control.
            let frame_right = resized.right + 1 + oscar_desktop::server::BORDER as i32;
            let frame_top = resized.top - 88 - oscar_desktop::server::TITLE_H as i32;
            click(&seat, frame_right - 13, frame_top + 12);
        } else {
            key(&seat, 61, 4); // The browser's Alt-F4 shortcut uses the same close preflight.
        }
        assert_eq!(browser.wait_until(Deadline::from_now(Duration::from_secs(10))).unwrap(), 0);
        println!("ladybird-browser-vm: browser and helpers shut down cleanly {iteration}");
    }
    local_file::run(window_local, &browser_image, &grants, &font_image, font.len(),
        &epoch, roots_size, &mut network, &seat, at);
    launcher::run(launcher_window, &browser_image, &grants, &epoch, &mut network, &seat, at);
    picker::run(window_picker, &browser_image, &grants, &font_image, font.len(),
        &epoch, roots_size, &mut network, &seat, at);
    interactions::run(window_interactions, &browser_image, &grants, &font_image, font.len(),
        &epoch, roots_size, &mut network, &seat, at);
    find::run(window_find, &browser_image, &grants, &font_image, font.len(),
        &epoch, roots_size, &mut network, &seat, at);
    typing::run(window_typing, &browser_image, &grants, &font_image, font.len(),
        &epoch, roots_size, &mut network, &seat, at);
    }
    graphics::run([window_graphics, window_graphics_again], &browser_image, &grants, &font_image, font.len(),
        &epoch, roots_size, &mut network, &seat, at);
    network.finish();
    sys::channel_write(control.as_handle().as_raw(), b"stop", &[]).unwrap();
    let mut reply = [0;8];
    assert_eq!(sys::channel_read(control.as_handle().as_raw(), &mut reply, &mut [], sys::after_ms(5000)).unwrap(), (8,0));
    assert_eq!(i64::from_le_bytes(reply), 0);
    assert_eq!(session.wait_until(Deadline::from_now(Duration::from_secs(5))).unwrap(), 0);
    sys::vm_unmap(at, SPAN).unwrap();
    for (_, handle) in boot.handles { let _ = sys::close(handle); }
    println!("ladybird-browser-vm: rendering, input, navigation, resize, shutdown and restart PASS");
}
