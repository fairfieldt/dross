//! The window with every control, to try by hand or for `test-qemu.py --controls`. Says what the status line says, as it
//! changes, on the log. Ends when the window is closed, or after `hold-ms` if it's given one. Bootstrap: `window`, fonts as
//! `file/NAME`, values `locale` and `hold-ms`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{BackendError, Scale, Ui, UiOptions};
use oscar_ui_gallery::{
    controls::{CONTROLS_HEIGHT, CONTROLS_WIDTH, Controls},
    m,
};
use oscar_ui_native::{WindowBackend, preferences};

/// How long it sleeps at most, in nanoseconds: what wakes it wakes it at once, and this is for what it has to say.
const TICK: u64 = 100_000_000;

fn run(b: &Bootstrap) -> Result<(), BackendError> {
    let channel = b.handle("window").ok_or(BackendError::Disconnected)?;
    let languages = preferences(b);
    let tags: Vec<&str> = languages.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::controls_title());
    let backend = WindowBackend::open(channel, CONTROLS_WIDTH, CONTROLS_HEIGHT, &title).map_err(|_| BackendError::Disconnected)?;
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, b);
    let mut ui = Ui::open(backend, UiOptions { width: CONTROLS_WIDTH, height: CONTROLS_HEIGHT, scale: Scale::ONE, text, intl })?;
    let mut controls = Controls::build(&mut ui);
    ui.frame()?;
    println!("controls: open");
    let end = b.value_u64("hold-ms").map(sys::after_ms);
    let mut said = String::new();
    while end.is_none_or(|end| sys::clock() < end) {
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
    let result = run(&b);
    println!("controls: ended {result:?}, heap {} KiB", dross_rt::heap_used() / 1024);
    if result.is_ok() { 0 } else { 1 }
}
