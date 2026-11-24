//! Final DOM values and event counts after real seat KEY/TEXT/release delivery.
use super::*;
use dross_rt::protocol::filesystem::{FileError, open_flags};

const PAGE: &str = include_str!("typing.html");
const CASES: &[(&str, &[(u8, u8)])] = &[
    ("bird", &[(5, 0), (12, 0), (21, 0), (7, 0)]),
    ("keydown cancellation", &[(4, 0)]),
    ("keypress cancellation", &[(4, 0)]),
    ("beforeinput cancellation", &[(4, 0)]),
    ("textInput cancellation", &[(4, 0)]),
    ("navigation, Delete and Backspace", &[
        (5, 0), (12, 0), (21, 0), (7, 0), // bird
        (80, 0), (80, 0), (76, 0), (42, 0), // left, left, delete, backspace -> bd
        (74, 0), (5, 2), (77, 0), (30, 2), // home, B, end, ! -> Bbd!
    ]),
    ("AltGr Unicode", &[(8, 0x40)]),
    ("dead-key composition", &[(52, 0), (8, 0)]),
    ("uncombined dead-key multiscalar text", &[(52, 0), (27, 0)]),
    ("Arabic multiscalar text", &[(5, 0)]),
    ("IME preedit and commit", &[(14, 0), (4, 0), (17, 0), (4, 0), (40, 0)]),
    ("IME cancellation", &[(14, 0), (4, 0), (41, 0)]),
    ("standalone IME commit followed by paired key text", &[(14, 0), (4, 0), (30, 0)]),
];

fn stroke(seat: &Channel, usage: u8, modifiers: u8) {
    input(seat, Input::SeatKey { usage, state: KeyState::Press, modifiers });
    // Match ordinary QMP USB validation. This is shorter than the server's
    // minimum repeat delay, and gives KEY/TEXT a poll before the release.
    std::thread::sleep(std::time::Duration::from_millis(80));
    input(seat, Input::SeatKey { usage, state: KeyState::Release, modifiers });
    std::thread::sleep(std::time::Duration::from_millis(30));
}

fn checked(at: u64, browser: &Process, color: u32, name: &str) {
    let until = sys::after_ms(30_000);
    loop {
        if region(at, color).count >= 300_000 { return; }
        assert!(region(at, 0xd92732).count < 300_000, "typing check failed: {name}");
        assert!(browser.wait_until(Deadline::IMMEDIATE).is_err(), "browser exited during {name}");
        assert!(sys::clock() < until, "typing check timed out: {name}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run(window: Channel, browser_image: &Memory, grants: &[(&str, Memory)], font: &Memory,
    font_length: usize, epoch: &str, roots_size: usize, network: &mut network::Fixture,
    seat: &Channel, at: u64)
{
    let deadline = || Deadline::from_now(Duration::from_secs(5));
    let mut files = dross_host::files(deadline()).unwrap();
    match files.create_directory("typing-profile", deadline()) {
        Ok(()) | Err(FileError::Exists) => {}, other => panic!("typing profile: {other:?}"),
    }
    let mut source = files.open("typing.html", open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, deadline()).unwrap();
    source.write_all(0, PAGE.as_bytes(), deadline()).unwrap();
    source.sync(deadline()).unwrap();
    let selected = files.open("typing.html", open_flags::READ, deadline()).unwrap();
    let mut boot = Message::try_from_bytes(format!(
        "program oscar-ladybird\narg file:///typing.html\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {font_length}\nladybird-ca-roots-size {roots_size}\nladybird-open-url file:///typing.html\n"
    ).as_bytes()).unwrap();
    grant(&mut boot, "window", window.into_untyped());
    grant(&mut boot, "ladybird-open-file", selected.duplicate_endpoint().unwrap());
    drop(selected);
    grant(&mut boot, "ladybird-ui-font", font.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "files", files.open_directory_endpoint("typing-profile", true, deadline()).unwrap());
    grant(&mut boot, "services", network.browser_services());
    grant(&mut boot, "resolver", network.browser_resolver());
    for (name, memory) in grants { grant(&mut boot, name, memory.try_duplicate(READ_ONLY).unwrap().into_untyped()); }
    let browser = launch::spawn(browser_image.as_handle(), "Ladybird typing", boot, Default::default()).unwrap();
    for (index, (name, strokes)) in CASES.iter().enumerate() {
        let ready = 0x234050 + index as u32 * 0x010101;
        if index != 0 {
            let (x, y) = wait_color(at, &browser, 0xc89438, 5_000).center();
            click(seat, x, y);
        }
        wait_color(at, &browser, ready, 300_000);
        if matches!(index, 6 | 9 | 10) {
            // Session layouts are us,us-intl,ar,test-composer. The trusted
            // window server owns both the layouts and composition state.
            stroke(seat, 44, 0x0a); // Super-Shift-Space.
        }
        let (x, y) = wait_color(at, &browser, 0xc4d5e6, 30_000).center();
        click(seat, x, y);
        for &(usage, modifiers) in *strokes { stroke(seat, usage, modifiers); }
        let (x, y) = wait_color(at, &browser, 0x8a6ab4, 5_000).center();
        click(seat, x, y);
        checked(at, &browser, 0x348057 + index as u32 * 0x010101, name);
        println!("ladybird-browser-vm: final exact typing value and DOM event counts passed: {name}");
    }
    stroke(seat, 44, 0x0a); // Restore US before any later fixture uses the seat.
    key(seat, 61, 4);
    assert_eq!(browser.wait_until(Deadline::from_now(Duration::from_secs(10))).unwrap(), 0);
    println!("ladybird-browser-vm: native typing, cancellation, layouts and IME PASS");
}
