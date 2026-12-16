//! The program's window, for `platform/SDL_drossvideo.c`.
use crate::input::{Event, Translator};
use dross_rt::Error;
use oscar_desktop::{
    canvas::{Canvas, Rect, char_w},
    protocol::{Cursor, Input, Message, TouchPhase},
};
use oscar_desktop_native::window::{Event as WindowEvent, Window};
use std::{
    ffi::{CStr, c_char, c_int},
    sync::Mutex,
    time::{Duration, Instant},
};

const BACKGROUND: u32 = 0x202526;
const TEXT: u32 = 0xe8e8e8;
const LINE_HEIGHT: i32 = 18;
const MARGIN: i32 = 16;
/// The smallest the user can make the window.
const MIN_SIZE: (u32, u32) = (320, 240);
/// How often the window server is heard from, whatever the program is doing: it disconnects a client that doesn't read.
const PUMP_EVERY: Duration = Duration::from_millis(4);
/// How long a frame waits for the window server to be done with the last one before it's dropped.
const FRAME_WAIT: Duration = Duration::from_millis(100);

struct Platform {
    window: Window,
    translator: Translator,
    /// The window server can hide the pointer.
    hides: bool,
}

/// Any thread may be here. Nothing in SDL is called while this is held.
static PLATFORM: Mutex<Option<Platform>> = Mutex::new(None);

/// Gives SDL the program's window. Call once, before SDL. `pointer` is whether the launcher gave `window-pointer`, and
/// the window was opened with `UNDERSTANDS_SECONDARY`: the program can hide the pointer, and the right button can be held.
pub fn install(mut window: Window, pointer: bool) {
    let _ = window.set_resizable(MIN_SIZE.0, MIN_SIZE.1);
    *PLATFORM.lock().unwrap() = Some(Platform {
        window,
        translator: Translator::new(pointer),
        hides: pointer,
    });
    std::thread::spawn(|| {
        loop {
            with(Platform::pump);
            std::thread::sleep(PUMP_EVERY);
        }
    });
}

fn with<T>(f: impl FnOnce(&mut Platform) -> T) -> T {
    f(PLATFORM
        .lock()
        .unwrap()
        .as_mut()
        .expect("oscar_sdl3::install was not called"))
}

impl Platform {
    fn pump(&mut self) {
        for _ in 0..64 {
            match self.window.poll(0) {
                Ok(Some(WindowEvent::Close)) => self.close(),
                Ok(Some(WindowEvent::Focus(focused))) => self.translator.focus(focused),
                Ok(Some(WindowEvent::Input(input))) => self.input(input),
                Ok(Some(WindowEvent::Text(text))) => self.translator.text(&text),
                Ok(Some(WindowEvent::Resized { width, height })) => {
                    self.translator
                        .events
                        .push_back(Event::Resized { width, height });
                }
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => {
                    self.close();
                    break;
                }
            }
        }
    }

    /// Asks the program to quit, once until it has heard.
    fn close(&mut self) {
        if !self.translator.events.contains(&Event::Quit) {
            self.translator.events.push_back(Event::Quit);
        }
    }

    fn input(&mut self, input: Input) {
        match input {
            Input::KeyboardState { modifiers, keys } => self.translator.keyboard(modifiers, keys),
            Input::Pointer { x, y, down } => self.translator.pointer(x, y, down),
            Input::SecondaryPress { x, y } => self.translator.secondary_press(x, y),
            Input::SecondaryRelease { x, y } => self.translator.secondary_release(x, y),
            Input::Wheel { delta, .. } => self.translator.events.push_back(Event::Wheel(delta)),
            Input::Touch {
                phase: TouchPhase::Cancel,
                ..
            } => self.translator.cancel(),
            _ => {}
        }
    }

    fn present(&mut self, pixels: &[u32]) {
        if self.window.present(pixels).is_err() {
            self.close();
        }
    }
}

/// Whether the window can take a frame within `limit`.
fn wait_for_frame(limit: Duration) -> bool {
    let start = Instant::now();
    loop {
        let ready = with(|p| {
            p.pump();
            p.window.can_present()
        });
        if ready || start.elapsed() >= limit {
            return ready;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Fills the window with `message` and waits for it to be closed: for a program that can't start.
pub fn show(message: &str) {
    let mut shown = None;
    loop {
        let (size, closed) = with(|p| {
            p.pump();
            (
                p.window.dimensions(),
                p.translator
                    .events
                    .drain(..)
                    .any(|event| event == Event::Quit),
            )
        });
        if closed {
            return;
        }
        if shown != Some(size) && wait_for_frame(FRAME_WAIT) {
            let Ok(mut canvas) = Canvas::new(size.0, size.1) else {
                return;
            };
            let bounds = canvas.bounds();
            canvas.fill(bounds, BACKGROUND);
            let columns = ((size.0 as i32 - 2 * MARGIN) / char_w()).max(1) as usize;
            for (row, line) in wrap(message, columns).iter().enumerate() {
                canvas.text(
                    MARGIN,
                    MARGIN + row as i32 * LINE_HEIGHT,
                    line,
                    TEXT,
                    Rect::new(0, 0, size.0, size.1),
                );
            }
            with(|p| {
                if p.window.dimensions() == size {
                    p.present(canvas.pixels());
                    shown = Some(size);
                }
            });
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// `text` in lines of at most `columns` characters, broken between words.
fn wrap(text: &str, columns: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().expect("a line");
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > columns {
            lines.push(word.into());
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    lines
}

/// # Safety
/// `out` is a `struct oscar_event`.
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_sdl_poll(out: *mut c_int) -> bool {
    let event = with(|p| {
        p.pump();
        p.translator.events.pop_front()
    });
    let Some(event) = event else { return false };
    // SAFETY: the caller's three ints.
    unsafe { core::ptr::copy_nonoverlapping(event.fields().as_ptr(), out, 3) };
    true
}

/// # Safety
/// The pointers are live ints.
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_sdl_size(width: *mut c_int, height: *mut c_int) {
    let (w, h) = with(|p| p.window.dimensions());
    // SAFETY: the caller's ints.
    unsafe { (*width, *height) = (w as c_int, h as c_int) };
}

/// Shows a frame; false if it was dropped: the window has another size by now, or the server still holds the last one.
///
/// # Safety
/// `pixels` holds `height` rows of `stride` pixels.
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_sdl_present(
    pixels: *const u32,
    stride: c_int,
    width: c_int,
    height: c_int,
) -> bool {
    if !wait_for_frame(FRAME_WAIT) {
        return false;
    }
    let (stride, width, height) = (stride as usize, width as usize, height as usize);
    // SAFETY: the caller's.
    let pixels = unsafe { core::slice::from_raw_parts(pixels, stride * height) };
    with(|p| {
        if p.window.dimensions() != (width as u32, height as u32) {
            return false;
        }
        if stride == width {
            p.present(pixels);
        } else {
            let packed: Vec<u32> = pixels
                .chunks(stride)
                .flat_map(|row| &row[..width])
                .copied()
                .collect();
            p.present(&packed);
        }
        true
    })
}

/// # Safety
/// `title` is a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn oscar_sdl_title(title: *const c_char) {
    // SAFETY: the caller's.
    let title = unsafe { CStr::from_ptr(title) }.to_string_lossy();
    with(|p| {
        let _ = p.window.set_title(&title);
    });
}

/// Shows the pointer over the window, or hides it for a program that draws its own.
#[unsafe(no_mangle)]
extern "C" fn oscar_sdl_show_pointer(shown: bool) {
    with(|p| {
        if p.hides {
            let cursor = if shown { Cursor::Arrow } else { Cursor::Hidden };
            let _ = p.window.send_message(Message::SetCursor(cursor));
        }
    });
}
