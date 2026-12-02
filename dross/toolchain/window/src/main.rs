//! Ordinary Rust main and std, using the native window service.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Event, Scale, Ui, UiOptions,
    widgets::{Button, Column, Label},
};
use oscar_ui_native::WindowBackend;
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

fn main() {
    let boot = dross_host::take_bootstrap().expect("application bootstrap");
    let window = boot.handle("window").expect("window capability");
    let mut text = TextSystem::new(4 << 20);
    oscar_text_native::register_fonts(&mut text, &boot);
    let backend = WindowBackend::open(window, 320, 160, "Counter").expect("open window");
    let mut ui = Ui::open(
        backend,
        UiOptions {
            width: 320,
            height: 160,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .expect("open UI");
    let root = ui.root();
    let body = ui.add(root, Column::new().padding(12).gap(8));
    let label = ui.add(body, Label::plain("0"));
    let add = ui.add(body, Button::plain("Add").default());
    ui.focus(add);
    ui.frame().expect("draw window");
    println!("std-window: ready");
    let count = Arc::new(Mutex::new(0));
    let hold = boot.value_u64("hold-ms").map(Duration::from_millis);
    let start = Instant::now();
    while hold.is_none_or(|hold| start.elapsed() < hold) {
        match ui.wait(dross_rt::sys::after_ms(100)).expect("window event") {
            Event::CloseRequested => break,
            Event::Activated(id) if id == add => {
                let count = count.clone();
                let value = thread::spawn(move || {
                    let mut n = count.lock().unwrap();
                    *n += 1;
                    *n
                })
                .join()
                .unwrap();
                ui.update(label, |label, _| label.set_plain(value.to_string()));
                println!("std-window: count={value}");
            }
            _ => {}
        }
        ui.frame().expect("draw window");
    }
}
