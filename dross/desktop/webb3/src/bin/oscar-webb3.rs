//! oscar-webb3: a Linux program on dross. Bootstrap: `window`, fonts as `file/NAME`, values `webb3`
//! (the server, HOST:PORT), `width`, `height`, `locale`. The device key is in `KEY_FILE`.
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use oscar_webb3::{App, HEIGHT, Net, WIDTH, http::Client, m};
use std::sync::mpsc;

const KEY_FILE: &str = "/etc/oscar/webb3-key";

fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    sys::random(&mut bytes).expect("random bytes");
    bytes
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("webb3 bootstrap");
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
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            eprintln!("the window server refused the window: {e:?}");
            return;
        }
    };
    let waker = backend.waker();
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            eprintln!("can't open the window: {e:?}");
            return;
        }
    };
    let mut app = App::build(&mut ui, random);
    let _ = ui.set_resizable(oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
    let key = std::fs::read_to_string(KEY_FILE).map(|k| k.trim().to_string()).unwrap_or_default();
    let address = b.value("webb3").map(String::from).unwrap_or_default();
    let mut net = None;
    if key.is_empty() || address.is_empty() {
        app.say(&mut ui, m::no_key(KEY_FILE));
    } else {
        let (news, arrivals) = mpsc::channel();
        net = Some((
            Net::start(Client { address, key }, move |item| {
                let _ = news.send(item);
                waker.wake();
            }),
            arrivals,
        ));
    }
    loop {
        if let Some((net, _)) = &mut net {
            for request in app.take_requests() {
                net.request(request);
            }
        }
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
        match event {
            Event::Woken => {
                if let Some((_, arrivals)) = &net {
                    let news: Vec<_> = arrivals.try_iter().collect();
                    for item in news {
                        app.news(&mut ui, item);
                    }
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
