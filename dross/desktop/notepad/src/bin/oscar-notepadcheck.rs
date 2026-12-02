//! Private bounded app/filesystem model check for generated VM fixtures only.
#![no_std]
#![no_main]
extern crate alloc;
#[path = "../acceptance.rs"]
mod acceptance;
#[path = "../files.rs"]
mod files;
use alloc::format;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::filesystem::Directory,
    sys,
};
use oscar_intl::Intl;
use oscar_notepad::{Notepad, Request};
use oscar_text::TextSystem;
use oscar_ui::{Headless, Scale, Ui, UiOptions};
dross_rt::main!(main);
fn opened(font: &'static [u8]) -> (Ui<Headless>, Notepad) {
    let mut text = TextSystem::new(1 << 20);
    text.register(font);
    let mut ui = Ui::open(
        Headless::default(),
        UiOptions {
            width: 640,
            height: 480,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .expect("UI");
    let app = Notepad::build(&mut ui);
    ui.frame().expect("frame");
    (ui, app)
}
fn main(h: Handle) -> i32 {
    let b = Bootstrap::read(h).expect("check bootstrap");
    sys::close(h).unwrap();
    // No disk, driver or hardware capabilities are accepted by this check.
    // Root must review any native adaptation; this flag is a guard, not isolation.
    assert_eq!(b.value("fixture"), Some("generated-vm"));
    let nonce = b.value("run-id").expect("unique run id");
    assert!(nonce.len() == 32 && nonce.bytes().all(|c| c.is_ascii_hexdigit()));
    let directory = b.handle("files").expect("filesystem service");
    let mut files =
        Some(Directory::new(unsafe { OwnedHandle::from_raw(directory) }).expect("directory"));
    let scope = format!("notepadcheck-{nonce}");
    // Must be NEW: never reuse or overwrite an existing acceptance directory.
    files
        .as_mut()
        .unwrap()
        .create_directory(&scope, Deadline::from_now(Duration::from_secs(30)))
        .expect("new scope");
    let font = oscar_text_native::map_font(b.handle("file/NotoSans-Regular.ttf").expect("font"))
        .expect("font map");
    let intl = Intl::new(&["en"]);
    let start = sys::clock();
    for cycle in 0..8 {
        assert!(
            sys::clock().saturating_sub(start) < 120_000_000_000,
            "overall deadline"
        );
        let began = sys::clock();
        let before = dross_rt::heap_used();
        {
            let path = format!("{scope}/cycle-{cycle}.txt");
            let text = format!("{nonce} cycle {cycle}\nNotepad readback\n");
            let mut io = |request| match request {
                Request::Save(path, text) => {
                    files::write(&mut files, &path, &text, &intl).map(|()| None)
                }
                Request::Open(path) => files::read(&mut files, &path, &intl).map(Some),
            };
            {
                let (mut ui, mut app) = opened(font);
                acceptance::save(&mut ui, &mut app, &path, &text, &mut io).expect("save");
            }
            {
                let (mut ui, mut app) = opened(font);
                acceptance::open(&mut ui, &mut app, &path, &text, &mut io).expect("open fresh app");
            }
        }
        println!(
            "notepadcheck: cycle={} phase={} elapsed_us={} heap_before={} heap_after={} PASS",
            cycle,
            if cycle < 2 { "warmup" } else { "measured" },
            (sys::clock() - began) / 1000,
            before,
            dross_rt::heap_used()
        );
    }
    println!("notepadcheck: model app save/open/readback PASS");
    0
}
