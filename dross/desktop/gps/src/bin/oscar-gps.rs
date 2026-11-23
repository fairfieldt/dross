//! oscar-gps: a native program on dross. Bootstrap: `window`, `location` (a connection to `location/control`, if the
//! machine has a receiver), fonts as `file/NAME`, values `width`, `height`, `locale`. Without `location` the window
//! says there is no receiver. Closing the window stops a session it started.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::directory,
    println, sys,
};
use oscar_gps::{ASK_MS, Gps, HEIGHT, Request, WIDTH, m};
use oscar_intl::Intl;
use oscar_location_control::client::Client;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

dross_rt::main!(main);

/// The service answers at once: no operation of its protocol blocks.
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(2))
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("gps bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    // With a view of its own (the launcher's `location-view`), the client connects again when the service restarts;
    // the launcher's first connection then goes unused. Without one, a service that fails once is gone for this
    // window.
    // SAFETY: the launcher gave these handles to this program alone.
    let reconnects = b.handle("location-view").is_some();
    let mut service = match (b.handle("location-view"), b.handle("location")) {
        (Some(view), connection) => {
            if let Some(connection) = connection {
                let _ = sys::close(connection);
            }
            Some(Client::reconnecting(directory::Client::new(unsafe { OwnedHandle::from_raw(view) })))
        }
        (None, connection) => connection.map(|handle| Client::new(unsafe { OwnedHandle::from_raw(handle) })),
    };
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: 1, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = Gps::build(&mut ui);
    // A failed answer leaves the window without a receiver until the next works: a reconnecting client tries again.
    let ask = |service: &mut Option<Client>, request: Option<Request>| {
        let answer = service.as_mut().and_then(|client| {
            match request {
                Some(Request::Start) => client.start(soon()),
                Some(Request::Stop) => client.stop(soon()),
                None => client.status(soon()),
            }
            .ok()
        });
        answer
    };
    let first = ask(&mut service, None);
    app.show(&mut ui, first);
    println!("gps: window open, receiver {}", if service.is_some() { "present" } else { "absent" });
    let mut unavailable = first.is_none();
    let mut started_here = false;
    let mut poll_at = sys::after_ms(ASK_MS);
    loop {
        if app.closed {
            if started_here {
                let _ = ask(&mut service, Some(Request::Stop));
            }
            return 0;
        }
        // A temporarily unavailable service can come back while the button is disabled.
        // Keep a fixed poll deadline even while input is arriving.
        let wait = if app.running() || (reconnects && unavailable) { poll_at } else { u64::MAX };
        if wait <= sys::clock() {
            let status = ask(&mut service, None);
            unavailable = status.is_none();
            if status.is_some_and(|s| s.state == oscar_location_control::State::Off) {
                started_here = false;
            }
            app.show(&mut ui, status);
            poll_at = sys::after_ms(ASK_MS);
            continue;
        }
        match ui.wait(wait) {
            Ok(Event::Timeout) => {}
            Ok(event) => {
                if let Some(request) = app.handle(&mut ui, event) {
                    // No satellite, signal or position is logged: only that the button was used.
                    println!("gps: {}", if request == Request::Start { "start" } else { "stop" });
                    let status = ask(&mut service, Some(request));
                    unavailable = status.is_none();
                    if status.is_some() {
                        started_here = request == Request::Start;
                    }
                    app.show(&mut ui, status);
                }
            }
            Err(e) => {
                println!("lost the window server: {e:?}");
                if started_here {
                    let _ = ask(&mut service, Some(Request::Stop));
                }
                return 1;
            }
        }
    }
}
