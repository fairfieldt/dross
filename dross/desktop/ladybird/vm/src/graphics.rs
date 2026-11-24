//! Original browser WebGL, readback and compositor acceptance through seat input.
use super::*;
use dross_rt::protocol::filesystem::{open_flags, FileError};

const PAGE: &str = include_str!("graphics.html");

fn checked(at: u64, browser: &Process, color: u32, minimum: usize, name: &str) -> Region {
    let until = sys::after_ms(30_000);
    loop {
        let found = region(at, color);
        if found.count >= minimum {
            return found;
        }
        assert!(
            region(at, 0xd92732).count < 100_000,
            "graphics page failed: {name}; see ladybird-graphics-report"
        );
        assert!(
            browser.wait_until(Deadline::IMMEDIATE).is_err(),
            "browser exited during {name}"
        );
        assert!(
            sys::clock() < until,
            "graphics timed out: {name}, {found:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn canvas(at: u64, browser: &Process, color: u32, width: i32, height: i32) {
    let until = sys::after_ms(10_000);
    loop {
        let found = region(at, color);
        if found.count == (width * height) as usize
            && found.right - found.left + 1 == width
            && found.bottom - found.top + 1 == height
        {
            return;
        }
        assert!(
            region(at, 0xd92732).count < 100_000,
            "graphics page failed during canvas composition"
        );
        assert!(
            browser.wait_until(Deadline::IMMEDIATE).is_err(),
            "browser exited before canvas composition"
        );
        assert!(
            sys::clock() < until,
            "composited canvas {color:06x} expected {width}x{height}: {found:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn advance(seat: &Channel, at: u64, browser: &Process) {
    let button = checked(at, browser, 0x7e536b, 5_000, "continue button");
    let (x, y) = button.center();
    click(seat, x, y);
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    windows: [Channel; 2],
    browser_image: &Memory,
    grants: &[(&str, Memory)],
    font: &Memory,
    font_length: usize,
    epoch: &str,
    roots_size: usize,
    network: &mut network::Fixture,
    seat: &Channel,
    at: u64,
) {
    let deadline = || Deadline::from_now(Duration::from_secs(5));
    let mut files = dross_host::files(deadline()).unwrap();
    for (cycle, window) in windows.into_iter().enumerate() {
        let profile = format!("graphics-profile-{cycle}");
        match files.create_directory(&profile, deadline()) {
            Ok(()) | Err(FileError::Exists) => {}
            other => panic!("graphics profile: {other:?}"),
        }
        let html = PAGE
            .replace("__GRAPHICS_REPORT_URL__", &network.graphics_report_url())
            .replace("__GRAPHICS_CYCLE__", &cycle.to_string());
        let mut source = files
            .open(
                "graphics.html",
                open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE,
                deadline(),
            )
            .unwrap();
        source.write_all(0, html.as_bytes(), deadline()).unwrap();
        source.sync(deadline()).unwrap();
        let selected = files
            .open("graphics.html", open_flags::READ, deadline())
            .unwrap();
        let mut boot = Message::try_from_bytes(format!(
            "program oscar-ladybird\narg file:///graphics.html\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {font_length}\nladybird-ca-roots-size {roots_size}\nladybird-open-url file:///graphics.html\nladybird-test-ganesh 1\n"
        ).as_bytes()).unwrap();
        grant(&mut boot, "window", window.into_untyped());
        grant(
            &mut boot,
            "ladybird-open-file",
            selected.duplicate_endpoint().unwrap(),
        );
        drop(selected);
        grant(
            &mut boot,
            "ladybird-ui-font",
            font.try_duplicate(READ_ONLY).unwrap().into_untyped(),
        );
        grant(
            &mut boot,
            "files",
            files
                .open_directory_endpoint(&profile, true, deadline())
                .unwrap(),
        );
        grant(&mut boot, "services", network.browser_services());
        grant(&mut boot, "resolver", network.browser_resolver());
        for (name, memory) in grants {
            grant(
                &mut boot,
                name,
                memory.try_duplicate(READ_ONLY).unwrap().into_untyped(),
            );
        }
        let browser = launch::spawn(
            browser_image.as_handle(),
            "Ladybird graphics",
            boot,
            Default::default(),
        )
        .unwrap();
        let page = checked(
            at,
            &browser,
            0x234657,
            300_000,
            "WebGL1+2 shader/FBO/readPixels/errors",
        );
        canvas(at, &browser, 0x2277bb, 128, 96);
        canvas(at, &browser, 0xbb7733, 128, 96);
        canvas(at, &browser, 0x2dc7a8, 48, 48);
        canvas(at, &browser, 0xdd579b, 48, 48);
        println!(
            "ladybird-graphics-vm: WebGL1+2 shaders, textures, framebuffer readback and exact visible pixels passed, cycle {cycle}"
        );

        advance(seat, at, &browser);
        checked(at, &browser, 0x2b5866, 250_000, "drawing-buffer resize");
        canvas(at, &browser, 0x35a66d, 192, 112);
        canvas(at, &browser, 0x8655bb, 192, 112);
        let right = page.right + 3;
        let bottom = page.bottom + 3;
        for (x, y, down) in [
            (right, bottom, false),
            (right, bottom, true),
            (right - 96, bottom - 48, true),
            (right - 96, bottom - 48, false),
        ] {
            input(seat, Input::Pointer { x, y, down });
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        let resized = checked(at, &browser, 0x3a6677, 150_000, "native window resize");
        assert!(resized.right <= page.right - 50 && resized.bottom <= page.bottom - 20);
        canvas(at, &browser, 0x55aa33, 192, 112);
        canvas(at, &browser, 0xaa3366, 192, 112);
        println!(
            "ladybird-graphics-vm: canvas and native window resize preserved exact WebGL pixels, cycle {cycle}"
        );

        advance(seat, at, &browser);
        checked(
            at,
            &browser,
            0x3c7b62,
            150_000,
            "trusted context loss/restoration",
        );
        canvas(at, &browser, 0x2b8cc4, 192, 112);
        canvas(at, &browser, 0xc48c2b, 192, 112);
        canvas(at, &browser, 0xe7ad37, 48, 48);
        canvas(at, &browser, 0x547fe3, 48, 48);
        assert_eq!(
            region(at, 0x2dc7a8).count,
            0,
            "old filtered image remained visible"
        );
        assert_eq!(
            region(at, 0xdd579b).count,
            0,
            "old filter shadow remained visible"
        );
        println!(
            "ladybird-graphics-vm: CSS filter replacement, removal and reinsertion with alternating WebGL contexts preserved exact visible SVG and shadow pixels, cycle {cycle}"
        );
        let until = sys::after_ms(5_000);
        while network.graphics_reports().len() < (cycle + 1) * 4 {
            assert!(sys::clock() < until, "graphics JSON receipts missing");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        println!(
            "ladybird-graphics-vm: trusted WebGL1+2 context loss, reset state, recreated resources and visible recovery passed, cycle {cycle}"
        );
        key(seat, 61, 4);
        assert_eq!(
            browser
                .wait_until(Deadline::from_now(Duration::from_secs(10)))
                .unwrap(),
            0
        );
    }
    println!(
        "ladybird-graphics-vm: WebGL1+2, composition, resize, context restoration and process restart PASS; GPU hardware classification requires native driver evidence"
    );
}
