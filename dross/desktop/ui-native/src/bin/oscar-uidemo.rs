//! A chat window and a form to try by hand, beside whatever else the session runs. There's no
//! server behind the chat: replies come from a list. Ends when both windows are closed, when the
//! window server goes away, or after `hold-ms`. Bootstrap: `window`, `window2`, fonts as `file/NAME`,
//! and `form-locale`, the form's language.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_chat_window::ChatWindow;
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::map_font;
use oscar_ui::{BackendError, Event, Ui, UiOptions};
use oscar_ui_gallery as gallery;
use oscar_ui_native::WindowBackend;

const CHAT_SIZE: (u32, u32) = (420, 300);
const FORM_SIZE: (u32, u32) = (400, 350);
// Idle wakes, for the caret. Anything from the window server wakes this at once.
const TICK_MS: u64 = 25;

const REPLIES: &[&str] = &[
    "Scram! I'm busy with my trash.",
    "What do you want? مرحبا, I guess.",
    "Bah. שלום. Now go away.",
    "नमस्ते. See? I can be polite. I hate it.",
    "こんにちは。 That's all you get.",
    "สวัสดี! Now leave me in my can.",
    "e\u{301}te\u{301}? It's always garbage weather in here. Lovely.",
];

fn text(fonts: &[&'static [u8]]) -> TextSystem {
    let mut system = TextSystem::new(4 << 20);
    for font in fonts {
        system.register(font);
    }
    system
}

fn run(b: &Bootstrap, fonts: &[&'static [u8]], notify: Handle) -> Result<(), BackendError> {
    let refused = |_| BackendError::Disconnected;
    let intl = Intl::new(&["en"]);
    let title = intl.format(&oscar_chat_window::m::title());
    let channel = b.handle("window").ok_or(BackendError::Disconnected)?;
    let (width, height) = CHAT_SIZE;
    let backend =
        WindowBackend::open_shared(channel, width, height, &title, notify).map_err(refused)?;
    let options = UiOptions {
        width,
        height,
        scale: 1,
        text: text(fonts),
        intl,
    };
    let mut chat_ui = Ui::open(backend, options)?;
    let mut chat = ChatWindow::build(&mut chat_ui);
    let mut chat_open = Some(());
    let mut next_reply = 0;

    let mut form = None;
    if let Some(channel) = b.handle("window2") {
        let intl = Intl::new(&[b.value("form-locale").unwrap_or("ar")]);
        // The window server's title font is Basic Latin until title masks.
        let title = intl.format(&gallery::m::title());
        let title = if title.is_ascii() {
            title.as_str()
        } else {
            "Form"
        };
        let (width, height) = FORM_SIZE;
        let backend =
            WindowBackend::open_shared(channel, width, height, title, notify).map_err(refused)?;
        let options = UiOptions {
            width,
            height,
            scale: 1,
            text: text(fonts),
            intl,
        };
        let mut ui = Ui::open(backend, options)?;
        let handles = gallery::form(&mut ui);
        ui.focus(handles.name);
        form = Some((ui, handles));
    }

    let end = sys::after_ms(b.value_u64("hold-ms").unwrap_or(1_800_000));
    let mut announced = false;
    while sys::clock() < end {
        if chat_open.is_some() {
            loop {
                let event = chat_ui.wait(sys::clock())?;
                if event == Event::Timeout {
                    break;
                }
                chat.handle(&mut chat_ui, event);
            }
            if chat.closed {
                println!("demo: chat closed");
                chat_open = None;
            } else if !chat.take_requests().is_empty() && chat.is_busy() {
                chat.reply_start(&mut chat_ui);
                chat.reply_text(&mut chat_ui, REPLIES[next_reply % REPLIES.len()]);
                chat.reply_done(&mut chat_ui);
                next_reply += 1;
            }
        }
        if let Some((ui, handles)) = &mut form {
            let mut closed = false;
            loop {
                match ui.wait(sys::clock())? {
                    Event::Timeout => break,
                    Event::CloseRequested => closed = true,
                    Event::Activated(id) if id == handles.save => {
                        let name = ui.get(handles.name).map(|f| f.text()).unwrap_or_default();
                        ui.update(handles.status, |s, _| {
                            s.set_message(gallery::m::saved_as(name))
                        });
                    }
                    Event::Activated(id) if id == handles.cancel => {
                        ui.update(handles.name, |f, cx| f.set_text(cx, ""));
                        ui.update(handles.notes, |f, cx| f.set_text(cx, ""));
                        ui.update(handles.status, |s, _| s.set_message(gallery::m::count(3)));
                    }
                    _ => {}
                }
            }
            if closed {
                println!("demo: form closed");
                form = None;
            }
        }
        if chat_open.is_none() && form.is_none() {
            break;
        }
        if !announced {
            announced = true;
            println!("demo: windows open");
        }
        let _ = sys::notify_wait(notify, sys::after_ms(TICK_MS));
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
    let notify = sys::notify_create().expect("notification");
    // Closing the session's own program ends the window server, and with it this demo.
    let result = run(&b, &fonts, notify);
    println!(
        "demo: ended {result:?}, heap {} KiB",
        dross_rt::heap_used() / 1024
    );
    0
}
