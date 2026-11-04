//! oscar-notepad: a Linux program on dross, for ordinary files. Bootstrap: `window`, fonts as `file/NAME`,
//! values `width`, `height`, `locale`. An argument is a file to open.
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_intl::Intl;
use oscar_notepad::{Failure, HEIGHT, MAX_FILE, Notepad, Request, WIDTH};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

fn read(path: &str) -> Result<String, Failure> {
    let bytes = std::fs::read(path).map_err(|e| Failure::Other(e.to_string()))?;
    if bytes.len() > MAX_FILE {
        return Err(Failure::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| Failure::NotText)
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("notepad bootstrap");
    let _ = sys::close(Handle(1));
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        eprintln!("no fonts: pass them to this program as file/NAME");
        return;
    }
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&oscar_notepad::m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            eprintln!("the window server refused the window: {e:?}");
            return;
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
            eprintln!("can't open the window: {e:?}");
            return;
        }
    };
    let mut app = Notepad::build(&mut ui);
    let _ = ui.set_resizable(oscar_notepad::MIN_WIDTH, oscar_notepad::MIN_HEIGHT);
    if let Some(path) = std::env::args().nth(1) {
        match read(&path) {
            Ok(content) => app.opened(&mut ui, &path, &content),
            Err(failure) => app.open_failed(&mut ui, &path, &failure),
        }
    }
    loop {
        if app.closed {
            return;
        }
        let event = match ui.wait(u64::MAX) {
            Ok(event) => event,
            Err(e) => {
                eprintln!("lost the window server: {e:?}");
                return;
            }
        };
        let mut retitle = app.handle(&mut ui, event);
        for request in app.take_requests() {
            match request {
                Request::Open(path) => match read(&path) {
                    Ok(content) => app.opened(&mut ui, &path, &content),
                    Err(failure) => app.open_failed(&mut ui, &path, &failure),
                },
                Request::Save(path, content) => match std::fs::write(&path, &content) {
                    Ok(()) => app.saved(&mut ui, &path, &content),
                    Err(e) => app.save_failed(&mut ui, &path, &Failure::Other(e.to_string())),
                },
            }
            retitle = true;
        }
        if retitle {
            let title = ui.intl().format(&app.title());
            // A title too long for the protocol keeps the previous one.
            let title: String = title
                .chars()
                .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
                .collect();
            let _ = ui.set_title(&title);
        }
    }
}
