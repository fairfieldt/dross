#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui_native::WindowBackend;
dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).unwrap();
    let _ = sys::close(bootstrap);
    let fonts = || {
        let mut text = TextSystem::new(4 << 20);
        assert!(register_fonts(&mut text, &b).is_empty());
        text
    };
    if let Some(channel) = b.handle("window") {
        println!(
            "typing-cost native window backend: CPU compositor acknowledgement, no USB or scanout measurement"
        );
        let parent = WindowBackend::open(channel, 800, 600, "Typing measurement").unwrap();
        if let Some(ready) = b.handle("ready") {
            sys::channel_write(ready, b"ready", &[]).unwrap();
        }
        oscar_typing_cost::run(
            || {
                (
                    parent
                        .open_another(800, 600, "Typing measurement", true)
                        .unwrap(),
                    fonts(),
                )
            },
            sys::clock,
            true,
            |s| println!("{s}"),
        );
    } else {
        println!("typing-cost native headless backend: no compositor or display");
        oscar_typing_cost::run(
            || (oscar_typing_cost::headless(), fonts()),
            sys::clock,
            false,
            |s| println!("{s}"),
        );
    }
    0
}
