//! The window with every control, to try by hand or for `test-qemu.py --controls`. Says what the status line says, as it
//! changes, on the log. Ends when the window is closed, or after `hold-ms`. Bootstrap: `window`, fonts as `file/NAME`,
//! and `locale`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::map_font;
use oscar_ui::{BackendError, Ui, UiOptions};
use oscar_ui_gallery::{
    controls::{CONTROLS_HEIGHT, CONTROLS_WIDTH, Controls},
    m,
};
use oscar_ui_native::{WindowBackend, preferences};

/// How long it sleeps at most, in nanoseconds: what wakes it wakes it at once, and this is for what it has to say.
const TICK: u64 = 100_000_000;

fn run(b: &Bootstrap, fonts: &[&'static [u8]]) -> Result<(), BackendError> {
    let channel = b.handle("window").ok_or(BackendError::Disconnected)?;
    let languages = preferences(b);
    let tags: Vec<&str> = languages.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::controls_title());
    let backend = WindowBackend::open(channel, CONTROLS_WIDTH, CONTROLS_HEIGHT, &title).map_err(|_| BackendError::Disconnected)?;
    let mut text = TextSystem::new(4 << 20);
    for font in fonts {
        text.register(font);
    }
    let mut ui = Ui::open(backend, UiOptions { width: CONTROLS_WIDTH, height: CONTROLS_HEIGHT, scale: 1, text, intl })?;
    let mut controls = Controls::build(&mut ui);
    ui.frame()?;
    println!("controls: open");
    let end = sys::after_ms(b.value_u64("hold-ms").unwrap_or(1_800_000));
    let mut said = String::new();
    while sys::clock() < end {
        if !controls.serve(&mut ui, sys::clock() + TICK)? {
            println!("controls: closed");
            break;
        }
        if controls.said() != said {
            said = String::from(controls.said());
            println!("controls: {said}");
        }
    }
    Ok(())
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let mut fonts: Vec<&'static [u8]> = Vec::new();
    for (name, handle) in &b.handles {
        if name.starts_with("file/") {
            fonts.push(map_font(*handle).expect("font"));
        }
    }
    let result = run(&b, &fonts);
    println!("controls: ended {result:?}, heap {} KiB", dross_rt::heap_used() / 1024);
    if result.is_ok() { 0 } else { 1 }
}
