//! Find uses the engine's text ranges; zoom must change actual CSS pixel sizes.
use super::*;
use dross_rt::protocol::filesystem::{FileError, open_flags};

const PAGE: &str = r#"<!doctype html><meta charset=utf-8><title>Find and zoom</title>
<style>html,body{margin:0;background:#26394c}header{height:600px}section{height:1200px;box-sizing:border-box;padding-top:600px;font:28px sans-serif}#first{background:#674862}#second{background:#3b6857}#measure{position:fixed;left:20px;top:20px;width:100px;height:60px;background:#bc7139}</style>
<script>addEventListener('keydown',e=>{if(e.key==='Escape')document.getElementById('measure').style.background='#e8a066';if((e.ctrlKey||e.metaKey)&&['f','g','+','=','-','0'].includes(e.key.toLowerCase())){document.documentElement.style.background='#da1122';document.body.innerHTML='Browser shortcut reached page'}})</script>
<header></header><section id=first>Needle first</section><section id=second>Needle second</section><div id=measure></div>"#;

fn modal(at: u64, browser: &Process, page: Region, shown: bool) {
    let until = sys::after_ms(30_000);
    loop {
        let mut count = 0;
        for y in page.top..=page.bottom {
            for x in page.left..=page.right {
                let pixel = unsafe { ((at + OFFSET) as *const u32).add((y as u64 * STRIDE + x as u64) as usize).read_volatile() };
                if pixel & 0x00ff_ffff == oscar_desktop::theme::Theme::FACE { count += 1; }
            }
        }
        if if shown { count >= 20_000 } else { count == 0 } { return; }
        assert!(browser.wait_until(Deadline::IMMEDIATE).is_err(), "browser exited before find prompt");
        assert!(sys::clock() < until, "find prompt visibility {shown}, pixels {count}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn dimensions(at: u64, browser: &Process, width: i32, height: i32) {
    let until = sys::after_ms(30_000);
    loop {
        let rect = region(at, 0xbc7139);
        if rect.right - rect.left + 1 == width && rect.bottom - rect.top + 1 == height && rect.count == (width * height) as usize { return; }
        assert!(browser.wait_until(Deadline::IMMEDIATE).is_err(), "browser exited before zoom");
        assert!(sys::clock() < until, "zoom dimensions {width}x{height} not reached: {rect:?}");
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
    match files.create_directory("find-profile", deadline()) {
        Ok(()) | Err(FileError::Exists) => {}, other => panic!("find profile: {other:?}"),
    }
    let mut source = files.open("find.html", open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE, deadline()).unwrap();
    source.write_all(0, PAGE.as_bytes(), deadline()).unwrap();
    source.sync(deadline()).unwrap();
    let selected = files.open("find.html", open_flags::READ, deadline()).unwrap();
    let mut boot = Message::try_from_bytes(format!(
        "program oscar-ladybird\narg file:///find.html\nwidth 800\nheight 600\nboot-epoch {epoch}\nladybird-ui-font-size {font_length}\nladybird-ca-roots-size {roots_size}\nladybird-open-url file:///find.html\n"
    ).as_bytes()).unwrap();
    grant(&mut boot, "window", window.into_untyped());
    grant(&mut boot, "ladybird-open-file", selected.duplicate_endpoint().unwrap());
    drop(selected);
    grant(&mut boot, "ladybird-ui-font", font.try_duplicate(READ_ONLY).unwrap().into_untyped());
    grant(&mut boot, "files", files.open_directory_endpoint("find-profile", true, deadline()).unwrap());
    grant(&mut boot, "services", network.browser_services());
    grant(&mut boot, "resolver", network.browser_resolver());
    for (name, memory) in grants { grant(&mut boot, name, memory.try_duplicate(READ_ONLY).unwrap().into_untyped()); }
    let browser = launch::spawn(browser_image.as_handle(), "Ladybird find", boot, Default::default()).unwrap();
    let page = wait_color(at, &browser, 0x26394c, 350_000);
    dimensions(at, &browser, 100, 60);
    key(seat, 46, 1); // Ctrl-= is the unshifted zoom-in shortcut.
    dimensions(at, &browser, 110, 66);
    key(seat, 45, 1);
    dimensions(at, &browser, 100, 60);
    key(seat, 45, 1);
    dimensions(at, &browser, 90, 54);
    key(seat, 39, 1); // Ctrl-0 restores actual CSS size.
    dimensions(at, &browser, 100, 60);
    key(seat, 46, 3); // Ctrl-+ also accepts the shifted key.
    dimensions(at, &browser, 110, 66);
    key(seat, 39, 1);
    dimensions(at, &browser, 100, 60);
    println!("ladybird-browser-vm: native zoom in/out/reset changed exact CSS pixel dimensions");

    key(seat, 9, 1); // Ctrl-F.
    modal(at, &browser, page, true);
    for usage in [17, 8, 8, 7, 15, 8] { key(seat, usage, 0); } // needle, matching uppercase Needle.
    key(seat, 40, 0);
    modal(at, &browser, page, false);
    wait_color(at, &browser, 0x674862, 200_000);
    key(seat, 10, 1); // Ctrl-G next.
    wait_color(at, &browser, 0x3b6857, 200_000);
    key(seat, 10, 1); // Wrap to the first match.
    wait_color(at, &browser, 0x674862, 200_000);
    key(seat, 10, 3); // Ctrl-Shift-G wraps backwards.
    wait_color(at, &browser, 0x3b6857, 200_000);
    key(seat, 10, 3);
    wait_color(at, &browser, 0x674862, 200_000);
    println!("ladybird-browser-vm: native find, next/previous and both wrap directions moved to real text matches");

    // The release goes to a different tab. It cannot clear the original
    // view's consumed-key flag, so deactivation must end that input sequence.
    input(seat, Input::SeatKey { usage: 41, state: KeyState::Press, modifiers: 0 });
    key(seat, 23, 1); // Ctrl-T.
    wait_color(at, &browser, 0xffffff, 200_000);
    input(seat, Input::SeatKey { usage: 41, state: KeyState::Release, modifiers: 0 });
    key(seat, 43, 3); // Return to the original view.
    wait_color(at, &browser, 0x674862, 200_000);
    wait_color(at, &browser, 0xbc7139, 6_000);
    key(seat, 41, 0); // A fresh Escape must reach its actual DOM handler.
    wait_color(at, &browser, 0xe8a066, 6_000);
    println!("ladybird-browser-vm: held find Escape released in another tab did not swallow a fresh DOM Escape");
    key(seat, 10, 1);
    modal(at, &browser, page, true);
    key(seat, 41, 0); // Cancel the prompt without forwarding Escape to the document.
    modal(at, &browser, page, false);
    key(seat, 9, 1);
    modal(at, &browser, page, true);
    key(seat, 40, 0);
    modal(at, &browser, page, false);
    key(seat, 10, 1);
    wait_color(at, &browser, 0x3b6857, 200_000);
    // A modal window is a separate focus-loss path without tab activation.
    // Release Escape there, then accept a new query. A fresh Escape must end
    // that search, which is observable because Ctrl-G opens the prompt again.
    input(seat, Input::SeatKey { usage: 41, state: KeyState::Press, modifiers: 0 });
    key(seat, 9, 1);
    modal(at, &browser, page, true);
    input(seat, Input::SeatKey { usage: 41, state: KeyState::Release, modifiers: 0 });
    key(seat, 40, 0);
    modal(at, &browser, page, false);
    key(seat, 41, 0);
    key(seat, 10, 1);
    modal(at, &browser, page, true);
    key(seat, 40, 0);
    modal(at, &browser, page, false);
    println!("ladybird-browser-vm: held find Escape released in a modal did not swallow the next search cancellation");
    // Changing only this fixed marker proves the new document rendered,
    // regardless of the original engine's legitimate scroll restoration.
    let changed = PAGE.replace("#bc7139", "#cd824a");
    source.write_all(0, changed.as_bytes(), deadline()).unwrap();
    source.sync(deadline()).unwrap();
    key(seat, 21, 1); // A new document clears find mode but retains its per-view query.
    wait_color(at, &browser, 0xcd824a, 6_000);
    key(seat, 10, 1);
    modal(at, &browser, page, true);
    key(seat, 40, 0); // Accept retained query; no new text input can supply it.
    modal(at, &browser, page, false);
    wait_color(at, &browser, 0x674862, 200_000);
    key(seat, 10, 1);
    wait_color(at, &browser, 0x3b6857, 200_000);
    key(seat, 61, 4);
    assert_eq!(browser.wait_until(Deadline::from_now(Duration::from_secs(10))).unwrap(), 0);
    println!("ladybird-browser-vm: find Escape, navigation reset, retained query and clean close passed");
}
