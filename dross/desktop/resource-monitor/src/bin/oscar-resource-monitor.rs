#![no_std]
#![no_main]
extern crate alloc;

use alloc::{string::String, sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::telemetry::{BOOTSTRAP, MAX_BYTES, SAMPLE, SERVICE};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, schema},
    sync::Mutex,
    sys, thread,
};
use oscar_intl::Intl;
use oscar_resource_monitor::{
    Sample, Usage,
    window::{HEIGHT, Monitor, WIDTH, m},
};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Scale, Ui, UiOptions};
use oscar_ui_native::{Waker, WindowBackend, preferences};

dross_rt::main!(main, stack = 128 << 10);

struct Polling {
    focused: AtomicBool,
    reading: Mutex<Option<Option<Usage>>>,
}

fn poll(mut view: directory::Client, polling: Arc<Polling>, waker: Waker) {
    let mut endpoint: Option<OwnedHandle> = None;
    let mut previous: Option<Sample> = None;
    let mut available = None;
    let mut bytes = vec![0; MAX_BYTES];
    loop {
        if endpoint.is_none() {
            // The desktop directory can spend up to 30 s handing off a connection. Keep that wait off the UI thread.
            let until = Deadline::from_now(Duration::from_secs(32));
            endpoint = view
                .connect(
                    SERVICE,
                    schema::PROTOCOL_TELEMETRY,
                    directory::ENDPOINT_RIGHTS,
                    until,
                )
                .ok()
                .map(|connection| connection.endpoint);
        }
        let sample = endpoint.as_ref().and_then(|handle| {
            let raw = handle.as_handle().as_raw();
            sys::channel_write(raw, SAMPLE, &[]).ok()?;
            let (length, _) =
                sys::channel_read(raw, &mut bytes, &mut [], sys::after_ms(500)).ok()?;
            Sample::decode(&bytes[..length])
        });
        if sample.is_none() {
            endpoint = None;
        }
        let has_sample = sample.is_some();
        if has_sample || available != Some(has_sample) {
            let usage = sample.as_ref().map(|new| new.usage(previous.as_ref()));
            *polling.reading.lock() = Some(usage);
            waker.wake();
        }
        previous = sample;
        available = Some(has_sample);
        if view.is_retired() {
            return;
        }
        let seconds = if has_sample && polling.focused.load(Ordering::Relaxed) {
            1
        } else {
            3
        };
        thread::sleep(Duration::from_secs(seconds));
    }
}

fn main(boot: Handle) -> i32 {
    let bootstrap = Bootstrap::read(boot).expect("resource monitor bootstrap");
    let _ = sys::close(boot);
    let width = bootstrap
        .value_u64("width")
        .map_or(WIDTH, |value| value as u32);
    let height = bootstrap
        .value_u64("height")
        .map_or(HEIGHT, |value| value as u32);
    let mut text = TextSystem::new(1 << 20);
    let _ = register_fonts(&mut text, &bootstrap);
    if text.families().is_empty() {
        println!("resource monitor: no fonts");
        return 1;
    }
    let tags = preferences(&bootstrap);
    let tags: Vec<_> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    let title = intl.format(&m::title());
    let window = bootstrap
        .handle("window")
        .expect("resource monitor window channel");
    let Ok(backend) = WindowBackend::open(window, width, height, &title) else {
        println!("resource monitor: open window failed");
        return 1;
    };
    let waker = backend.waker();
    let Ok(mut ui) = Ui::open(
        backend,
        UiOptions {
            width,
            height,
            scale: Scale::ONE,
            text,
            intl,
        },
    ) else {
        return 1;
    };
    let mut monitor = Monitor::build(&mut ui);
    let polling = Arc::new(Polling {
        focused: AtomicBool::new(true),
        reading: Mutex::new(None),
    });
    let started = bootstrap.handle(BOOTSTRAP).is_some_and(|handle| {
        let polling = polling.clone();
        let options = thread::Options {
            stack_bytes: 32 << 10,
            ..Default::default()
        };
        let thread = thread::spawn_with(options, move || {
            // SAFETY: the launcher gave this view to the monitor, and this thread alone takes ownership.
            let view = directory::Client::new(unsafe { OwnedHandle::from_raw(handle) });
            poll(view, polling, waker);
        });
        if thread.is_err() {
            let _ = sys::close(handle);
        }
        thread.is_ok()
    });
    if !started {
        monitor.show(&mut ui, None);
    }
    println!("resource monitor: window open");
    loop {
        match ui.wait(u64::MAX) {
            Ok(Event::CloseRequested) => return 0,
            Ok(Event::WindowFocus(focused)) => polling.focused.store(focused, Ordering::Relaxed),
            Ok(Event::Woken) => {
                let reading = polling.reading.lock().take();
                if let Some(usage) = reading {
                    monitor.show(&mut ui, usage);
                }
            }
            Ok(event) => monitor.handle(&mut ui, event),
            Err(error) => {
                println!("resource monitor: window server: {error:?}");
                return 1;
            }
        }
    }
}
