//! oscar-chat-gui: the chat window on Oscar's desktop. A native program on dross: the window server on its `window`
//! channel, the trashcan server through its `network` and `resolver` capabilities from a second thread, which wakes
//! the window's loop. Bootstrap values: `width`, `height` (the window's), `server` (HOST:PORT), `locale` (BCP 47 tags
//! separated by commas), `args` (an opening message, sent once the window is open). Fonts are handles `file/NAME`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    sync::channel,
    sys,
    thread::{self, Options},
};
use oscar_chat::{Chat, DEFAULT_SERVER, plain};
use oscar_chat_window::{ChatWindow, Failure, HEIGHT, Request, WIDTH, m};
use oscar_http::native::NativeNetwork;
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

// How long a message waits for a server that isn't accepting connections yet, as while it loads its model.
const SERVER_WAIT: Duration = Duration::from_secs(600);
const SERVER_RETRY: Duration = Duration::from_secs(3);
// Parsing a reply and building a request recurse a little.
const WORKER_STACK: u64 = 1 << 20;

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

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("chat bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);

    let mut text = TextSystem::new(4 << 20);
    let rejected = register_fonts(&mut text, &b);
    if !rejected.is_empty() {
        println!("not fonts: {rejected:?}");
    }
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    let tags = preferences(&b);
    let tags: alloc::vec::Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let reply_ready=intl.format(&m::reply_ready());
    let notifications=b.handle("notifications");
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let waker = backend.waker();
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = ChatWindow::build(&mut ui);
    let _ = ui.set_resizable(oscar_chat_window::MIN_WIDTH, oscar_chat_window::MIN_HEIGHT);

    let (requests, work) = channel::<Request>();
    let (news, arrivals) = channel::<News>();
    let server = String::from(b.value("server").unwrap_or(DEFAULT_SERVER));
    // Where the server isn't on this machine, nothing here is loading it, so the launcher can say not to wait: `server-wait`, in seconds.
    let server_wait = b.value_u64("server-wait").map_or(SERVER_WAIT, Duration::from_secs);
    let network = NativeNetwork::new(b.handle("network"), b.handle("resolver"));
    let worker = Options { stack_bytes: WORKER_STACK, ..Options::default() };
    let started = thread::spawn_with(worker, move || {
        let mut chat = Chat::new(network, server);
        let tell = |item: News| {
            let _ = news.send(item);
            waker.wake();
        };
        for request in work.iter() {
            match request {
                Request::Reset => chat.reset(),
                Request::Send(text) => {
                    let deadline = Deadline::from_now(server_wait);
                    loop {
                        tell(News::Start);
                        match chat.ask(&text, |delta| tell(News::Text(plain(delta)))) {
                            Ok(_) => tell(News::Done),
                            Err(e) if e.starts_with("can't reach") && !deadline.has_elapsed() => {
                                tell(News::Waiting);
                                thread::sleep(SERVER_RETRY);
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
    if let Err(e) = started {
        println!("can't start the chat thread: {e:?}");
        return 1;
    }

    if let Some(opening) = b.value("args") {
        app.say(&mut ui, opening);
    }
    loop {
        for request in app.take_requests() {
            let _ = requests.send(request);
        }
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
        match event {
            Event::Woken => {
                for item in arrivals.try_iter() {
                    match item {
                        News::Waiting => app.waiting(&mut ui),
                        News::Start => app.reply_start(&mut ui),
                        News::Text(text) => app.reply_text(&mut ui, &text),
                        News::Done => {
                            app.reply_done(&mut ui);
                            if let Some(sink)=notifications {let _=sys::channel_write(sink,reply_ready.as_bytes(),&[]);}
                        }
                        News::Failed(why) => app.reply_failed(&mut ui, &why),
                    }
                }
            }
            event => app.handle(&mut ui, event),
        }
    }
}
