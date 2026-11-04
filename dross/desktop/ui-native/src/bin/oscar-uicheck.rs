//! Runs the toolkit under native conditions and compares it with the host's goldens. Given window
//! channels, it then opens real windows and stays up for `hold-ms`, reporting what the user does.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_chat_window::{ChatWindow, sample_conversation};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::map_font;
use oscar_ui::{BackendError, Event, Headless, Role, Ui, UiOptions};
use oscar_ui_gallery as gallery;
use oscar_ui_native::WindowBackend;

const GALLERY: &str = include_str!("../../../ui-gallery/golden/manifest.txt");
const CHAT: &str = include_str!("../../../chat-window/golden/manifest.txt");

fn text(fonts: &[&'static [u8]]) -> TextSystem {
    let mut system = TextSystem::new(4 << 20);
    for font in fonts {
        system.register(font);
    }
    system
}

fn check(fonts: &[&'static [u8]]) -> usize {
    let mut failed = 0;
    for scene in gallery::SCENES {
        let start = sys::clock();
        let Ok((ui, _)) = gallery::play(Headless::default(), text(fonts), scene) else {
            println!("uicheck: {} failed to open", scene.name);
            failed += 1;
            continue;
        };
        let canvas = ui.canvas();
        let line =
            gallery::manifest_line(scene.name, canvas.width(), canvas.height(), canvas.pixels());
        if !GALLERY.lines().any(|l| l == line.trim_end()) {
            println!("uicheck: MISMATCH {}", line.trim_end());
            failed += 1;
        }
        if ui.backend().pixels != canvas.pixels() {
            println!("uicheck: STALE {}", scene.name);
            failed += 1;
        }
        println!(
            "uicheck: scene {} {} us, heap {} KiB",
            scene.name,
            (sys::clock() - start) / 1000,
            dross_rt::heap_used() / 1024
        );
    }
    failed
}

fn check_chat(fonts: &[&'static [u8]]) -> usize {
    let options = UiOptions {
        width: oscar_chat_window::WIDTH,
        height: oscar_chat_window::HEIGHT,
        scale: 1,
        text: text(fonts),
        intl: Intl::new(&["en"]),
    };
    let Ok(mut ui) = Ui::open(Headless::default(), options) else {
        return 1;
    };
    let mut window = ChatWindow::build(&mut ui);
    sample_conversation(&mut window, &mut ui);
    let now = ui.backend().clock;
    while let Ok(event) = ui.wait(now) {
        if event == Event::Timeout {
            break;
        }
        window.handle(&mut ui, event);
    }
    let canvas = ui.canvas();
    let hash = oscar_chat_window::hash(canvas.width(), canvas.height(), canvas.pixels());
    let line = alloc::format!("chat {} {} {hash:016x}", canvas.width(), canvas.height());
    if CHAT.trim() == line {
        0
    } else {
        println!("uicheck: MISMATCH {line}");
        1
    }
}

/// A real chat window and, if there's a second channel, a real form window.
fn windows(b: &Bootstrap, fonts: &[&'static [u8]], channel: Handle) -> Result<(), BackendError> {
    let hold = b.value_u64("hold-ms").unwrap_or(2000);
    let intl = Intl::new(&["en"]);
    let title = intl.format(&oscar_chat_window::m::title());
    let backend = WindowBackend::open(
        channel,
        oscar_chat_window::WIDTH,
        oscar_chat_window::HEIGHT,
        &title,
    )
    .map_err(|_| BackendError::Disconnected)?;
    let options = UiOptions {
        width: oscar_chat_window::WIDTH,
        height: oscar_chat_window::HEIGHT,
        scale: 1,
        text: text(fonts),
        intl,
    };
    let mut chat_ui = Ui::open(backend, options)?;
    let mut chat = ChatWindow::build(&mut chat_ui);
    sample_conversation(&mut chat, &mut chat_ui);

    let locale = b.value("form-locale").unwrap_or("ar");
    let mut form = None;
    if let Some(channel) = b.handle("window2") {
        let intl = Intl::new(&[locale]);
        let title = intl.format(&gallery::m::title());
        // The window server's title font is still Basic Latin until title masks.
        let title = if title.is_ascii() {
            title
        } else {
            alloc::string::String::from("Form")
        };
        let backend = WindowBackend::open(channel, gallery::WIDTH, gallery::HEIGHT, &title)
            .map_err(|_| BackendError::Disconnected)?;
        let options = UiOptions {
            width: gallery::WIDTH,
            height: gallery::HEIGHT,
            scale: 1,
            text: text(fonts),
            intl,
        };
        let mut ui = Ui::open(backend, options)?;
        let handles = gallery::form(&mut ui);
        form = Some((ui, handles));
    }

    let end = sys::clock().saturating_add(hold.saturating_mul(1_000_000));
    let mut opened = false;
    let mut requests = Vec::new();
    while sys::clock() < end {
        let tick = sys::clock().saturating_add(10_000_000).min(end);
        let event = chat_ui.wait(tick)?;
        chat.handle(&mut chat_ui, event);
        requests.append(&mut chat.take_requests());
        if chat.is_busy() {
            // Nothing is listening in this check: every message gets the same answer.
            chat.reply_start(&mut chat_ui);
            chat.reply_text(&mut chat_ui, "Scram!");
            chat.reply_done(&mut chat_ui);
        }
        if let Some((ui, handles)) = &mut form
            && let Event::Activated(id) = ui.wait(sys::clock())?
            && id == handles.save
        {
            println!(
                "uicheck: form saved {:?}",
                ui.get(handles.name).map(|f| f.text())
            );
        }
        if !opened {
            opened = true;
            println!("uicheck: windows open");
        }
    }
    println!("uicheck: requests {requests:?}");
    if let Some((ui, handles)) = &form {
        println!(
            "uicheck: form name {:?}",
            ui.get(handles.name).map(|f| f.text())
        );
    }
    println!(
        "uicheck: input {:?}",
        chat_ui.find(Role::TextField, "Message").map(|i| i.value)
    );
    Ok(())
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let mut fonts = Vec::new();
    for (name, handle) in &b.handles {
        if name.starts_with("file/") {
            fonts.push(map_font(*handle).expect("font"));
        }
    }
    println!("uicheck: {} fonts", fonts.len());
    let mut failed = check(&fonts);
    failed += check_chat(&fonts);
    if let Some(channel) = b.handle("window")
        && let Err(error) = windows(&b, &fonts, channel)
    {
        println!("uicheck: window failed: {error:?}");
        failed += 1;
    }
    println!("uicheck: heap {} KiB", dross_rt::heap_used() / 1024);
    println!("uicheck: {}", if failed == 0 { "ok" } else { "FAILED" });
    i32::from(failed != 0)
}
