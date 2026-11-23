//! oscar-notepad: a native program on dross, for files in the directory it is given. Bootstrap: `window`, `files` (a
//! directory capability), fonts as `file/NAME`, values `width`, `height`, `locale`, `args` (a file to open). A file's
//! path is relative to the directory; a leading slash means the same.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{
    Handle, bootstrap::Bootstrap, owned::OwnedHandle, println, protocol::filesystem::Directory, sys,
};
use oscar_intl::Intl;
use oscar_notepad::{HEIGHT, Notepad, Request, WIDTH, m};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

#[path = "../files.rs"]
mod files;
use files::{read, write};

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("notepad bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    // It connects again through the launcher's files-view when fsd restarts.
    let mut files = Directory::from_bootstrap(&b, "files");
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let messages = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let mut ui = match Ui::open(
        backend,
        UiOptions {
            width,
            height,
            scale: 1,
            text,
            intl,
        },
    ) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = Notepad::build(&mut ui);
    let _ = ui.set_resizable(oscar_notepad::MIN_WIDTH, oscar_notepad::MIN_HEIGHT);
    if let Some(path) = b.value("open-path").or_else(|| b.value("args")) {
        match read(&mut files, path, &messages) {
            Ok(content) => app.opened(&mut ui, path, &content),
            Err(failure) => app.open_failed(&mut ui, path, &failure),
        }
        let title = ui.intl().format(&app.title());
        let _ = ui.set_title(&title);
    }
    loop {
        if app.closed {
            return 0;
        }
        let event = match ui.wait(u64::MAX) {
            Ok(event) => event,
            Err(e) => {
                println!("lost the window server: {e:?}");
                return 1;
            }
        };
        let mut retitle = app.handle(&mut ui, event);
        for request in app.take_requests() {
            match request {
                Request::Open(path) => match read(&mut files, &path, &messages) {
                    Ok(content) => app.opened(&mut ui, &path, &content),
                    Err(failure) => app.open_failed(&mut ui, &path, &failure),
                },
                Request::Save(path, content) => match write(&mut files, &path, &content, &messages)
                {
                    Ok(()) => app.saved(&mut ui, &path, &content),
                    Err(failure) => app.save_failed(&mut ui, &path, &failure),
                },
            }
            retitle = true;
        }
        if retitle {
            let title = ui.intl().format(&app.title());
            let _ = ui.set_title(&title);
        }
    }
}
