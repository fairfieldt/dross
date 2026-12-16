//! The window: its events, for `sdl.c`, and its surface, for `wsi.rs` and for messages.
use dross_rt::Error;
use oscar_desktop::{
    canvas::{Canvas, Rect, char_w},
    protocol::{Cursor, Input, Message},
};
use oscar_desktop_native::window::{Event as WindowEvent, Window};
use oscar_quake::{
    data::{engine_message, wrap},
    input::{Event, Translator},
};
use std::{
    ffi::{CStr, c_char, c_int},
    sync::Mutex,
    time::{Duration, Instant},
};

const BACKGROUND: u32 = 0x202526;
const TEXT: u32 = 0xe8e8e8;
const LINE_HEIGHT: i32 = 18;
const MARGIN: i32 = 16;

struct Platform {
    window: Window,
    translator: Translator,
    focused: bool,
    /// The window server can hide the pointer (launcher value `window-pointer`).
    hides: bool,
    /// The most surfaces the window server gives a window, if it gives each back itself (launcher value
    /// `window-surfaces`).
    surfaces: Option<u32>,
}

/// Any engine thread may be here. Nothing in the engine is called while this is held.
static PLATFORM: Mutex<Option<Platform>> = Mutex::new(None);

/// How often the window server is heard from, whatever the engine is doing.
const PUMP_EVERY: Duration = Duration::from_millis(4);

pub fn install(window: Window, surfaces: Option<u32>, pointer: bool) {
    *PLATFORM.lock().unwrap() = Some(Platform { window, translator: Translator::new(pointer), focused: true, hides: pointer, surfaces });
    // The engine only asks for events between frames, and starting up or loading a map takes seconds. The window
    // server disconnects a client that doesn't read, and a gamepad's sticks report all the time.
    std::thread::spawn(|| {
        loop {
            with(Platform::pump);
            std::thread::sleep(PUMP_EVERY);
        }
    });
}

fn with<T>(f: impl FnOnce(&mut Platform) -> T) -> T {
    f(PLATFORM.lock().unwrap().as_mut().expect("window installed"))
}

impl Platform {
    /// Takes in what the window server has said.
    fn pump(&mut self) {
        for _ in 0..64 {
            match self.window.poll(0) {
                Ok(Some(WindowEvent::Close)) => self.translator.close(),
                Ok(Some(WindowEvent::Focus(focused))) => {
                    self.focused = focused;
                    self.translator.focus(focused);
                }
                Ok(Some(WindowEvent::Input(input))) => self.input(input),
                Ok(Some(WindowEvent::Text(text))) => {
                    for character in text.chars() {
                        self.translator.character(character);
                    }
                }
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => {
                    self.translator.close();
                    break;
                }
            }
        }
    }

    fn input(&mut self, input: Input) {
        match input {
            Input::KeyboardState { modifiers, keys } => self.translator.keyboard(modifiers, keys),
            Input::Pointer { x, y, down } => self.translator.pointer(x, y, down),
            Input::SecondaryPress { x, y } => self.translator.secondary_press(x, y),
            Input::SecondaryRelease { x, y } => self.translator.secondary_release(x, y),
            Input::Wheel { delta, .. } => self.translator.wheel(delta),
            Input::Gamepad { buttons, axes } => self.translator.gamepad_report(buttons, axes),
            Input::Touch { phase: oscar_desktop::protocol::TouchPhase::Cancel, .. } => {
                let (x, y, _) = self.translator.position();
                self.translator.pointer(x, y, false);
            }
            Input::Touch { .. } | Input::TouchFrame { .. } | Input::Key { .. } | Input::SeatKey { .. } => {}
        }
    }
}

/// The window's size, which doesn't change.
pub fn window_size() -> (u32, u32) {
    with(|p| p.window.dimensions())
}

/// The most surfaces the window may have, if the server gives each back itself; otherwise frames go to the one surface,
/// which is free again at FrameDone.
pub fn window_surfaces() -> Option<u32> {
    with(|p| p.surfaces)
}

/// Asks the server for `count` more surfaces; `surface_count` grows as they come.
pub fn request_surfaces(count: u32) {
    with(|p| {
        if count > 0 && p.window.request_surfaces(count).is_err() {
            p.translator.close();
        }
    })
}

pub fn surface_count() -> u32 {
    with(|p| {
        p.pump();
        p.window.surface_count()
    })
}

/// Surface `index`'s Memory as this process maps it, for as long as the process lives.
pub fn surface_at(index: u32) -> Option<(*mut u8, u64)> {
    with(|p| p.window.surface(index))
}

/// Whether the server has given surface `index` back.
pub fn surface_free(index: u32) -> bool {
    with(|p| {
        p.pump();
        p.window.is_free(index)
    })
}

/// Surface `index` has a finished frame in it; the GPU's fence for it must have been seen.
pub fn present_surface(index: u32) {
    with(|p| {
        if p.window.present_surface(index, &[]).is_err() {
            p.translator.close();
        }
    })
}

pub fn can_present() -> bool {
    with(|p| {
        p.pump();
        p.window.can_present()
    })
}

/// Waits up to `limit` for the window server to be done with the last frame. False if it isn't yet.
pub fn wait_for_frame(limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        if can_present() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The surface has a finished frame in it. The GPU's fence for it must have been seen.
pub fn present_ready() {
    with(|p| {
        if p.window.present_ready().is_err() {
            p.translator.close();
        }
    })
}

/// Fills the window with `message` and waits for it to be closed.
pub fn show(message: &str) {
    let (width, height) = window_size();
    let Ok(mut canvas) = Canvas::new(width, height) else { return };
    let bounds = canvas.bounds();
    canvas.fill(bounds, BACKGROUND);
    let columns = ((width as i32 - 2 * MARGIN) / char_w()).max(1) as usize;
    for (row, line) in wrap(message, columns).iter().enumerate() {
        canvas.text(MARGIN, MARGIN + row as i32 * LINE_HEIGHT, line, TEXT, Rect::new(0, 0, width, height));
    }
    let mut shown = false;
    loop {
        let closed = with(|p| {
            p.pump();
            if !shown && p.window.can_present() {
                shown = p.window.present(canvas.pixels()).is_ok();
            }
            p.translator.events.drain(..).any(|event| event == Event::Quit)
        });
        if closed {
            return;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// The next event. # Safety: `out` holds five ints.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_poll_event(out: *mut c_int) -> c_int {
    let event = with(|p| {
        p.pump();
        p.translator.events.pop_front()
    });
    let Some(event) = event else { return 0 };
    // SAFETY: the caller's five ints.
    unsafe { core::ptr::copy_nonoverlapping(event.fields().as_ptr(), out, 5) };
    1
}

/// # Safety: the pointers are live ints.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_window_size(w: *mut c_int, h: *mut c_int) {
    let (width, height) = window_size();
    // SAFETY: the caller's ints.
    unsafe {
        *w = width as c_int;
        *h = height as c_int;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn oscar_focused() -> c_int {
    with(|p| p.focused) as c_int
}

/// # Safety: the pointers are live ints.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_pointer(x: *mut c_int, y: *mut c_int, down: *mut c_int) {
    let (at_x, at_y, pressed) = with(|p| p.translator.position());
    // SAFETY: the caller's ints.
    unsafe {
        *x = at_x;
        *y = at_y;
        *down = pressed as c_int;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn oscar_show_pointer(shown: c_int) {
    with(|p| {
        if p.hides {
            let cursor = if shown != 0 { Cursor::Arrow } else { Cursor::Hidden };
            let _ = p.window.send_message(Message::SetCursor(cursor));
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn oscar_gamepad_present() -> c_int {
    with(|p| {
        p.pump();
        p.translator.gamepad.is_some()
    }) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn oscar_gamepad_button(button: c_int) -> c_int {
    with(|p| p.translator.gamepad.is_some_and(|pad| pad.button(button))) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn oscar_gamepad_axis(axis: c_int) -> c_int {
    with(|p| p.translator.gamepad.map_or(0, |pad| pad.axis(axis))) as c_int
}

/// The engine's message before it stops, in the window. # Safety: `text` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oscar_message(text: *const c_char) {
    // SAFETY: the caller's string.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    println!("oscar-quake: {text}");
    show(engine_message(&text));
}
