//! oscar-chat-gui: the chat window on Oscar's desktop. A Linux program on dross: the window server on its
//! `window` channel (bootstrap), the trashcan server over TCP from a second thread, which wakes the window's loop.
//! Bootstrap values: `width`, `height` (the window's), `server` (HOST:PORT; else as for oscar-chat), `locale`
//! (BCP 47 tags separated by commas). Fonts are bootstrap handles `file/NAME`. Arguments, if any, are an opening
//! message, sent once the window is open.

use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_chat::{Chat, plain, server_address};
use oscar_chat_window::{ChatWindow, Failure, HEIGHT, Request, WIDTH, m};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

// How long a message waits for a server that isn't accepting connections yet, as while it loads its model.
const SERVER_WAIT: Duration = Duration::from_secs(600);
const SERVER_RETRY: Duration = Duration::from_secs(3);

enum News {
    Waiting,
    Start,
    Text(String),
    Done,
    Failed(Failure),
}

fn failure(error: &str) -> Failure {
    if error.starts_with("can't reach") {
        Failure::Unreachable
    } else {
        Failure::Other(String::from(error))
    }
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("chat bootstrap");
    let _ = sys::close(Handle(1));
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);

    let mut text = TextSystem::new(4 << 20);
    let rejected = register_fonts(&mut text, &b);
    if !rejected.is_empty() {
        eprintln!("not fonts: {rejected:?}");
    }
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
    let mut app = ChatWindow::build(&mut ui);
    let _ = ui.set_resizable(oscar_chat_window::MIN_WIDTH, oscar_chat_window::MIN_HEIGHT);

    let (requests, work) = mpsc::channel::<Request>();
    let (news, arrivals) = mpsc::channel::<News>();
    let server = server_address(b.value("server").map(String::from));
    std::thread::spawn(move || {
        let mut chat = Chat::new(server);
        let tell = |item: News| {
            let _ = news.send(item);
            waker.wake();
        };
        for request in work {
            match request {
                Request::Reset => chat.reset(),
                Request::Send(text) => {
                    let started = Instant::now();
                    loop {
                        tell(News::Start);
                        match chat.ask(&text, |delta| tell(News::Text(plain(delta)))) {
                            Ok(_) => tell(News::Done),
                            Err(e)
                                if e.starts_with("can't reach")
                                    && started.elapsed() < SERVER_WAIT =>
                            {
                                tell(News::Waiting);
                                std::thread::sleep(SERVER_RETRY);
                                continue;
                            }
                            Err(e) => tell(News::Failed(failure(&e))),
                        }
                        break;
                    }
                }
            }
        }
    });

    let opening = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    if !opening.is_empty() {
        app.say(&mut ui, &opening);
    }
    loop {
        for request in app.take_requests() {
            let _ = requests.send(request);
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
                for item in arrivals.try_iter() {
                    match item {
                        News::Waiting => app.waiting(&mut ui),
                        News::Start => app.reply_start(&mut ui),
                        News::Text(text) => app.reply_text(&mut ui, &text),
                        News::Done => app.reply_done(&mut ui),
                        News::Failed(why) => app.reply_failed(&mut ui, &why),
                    }
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
