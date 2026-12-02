//! The programs on dross: `trash`, with the shell, and `oscar-terminal`, with a byte stream. Bootstrap: `window`, fonts
//! as `file/NAME`, values `width`, `height`, `locale`; `ready`, an optional channel told once the first frame is
//! accepted; `terminal`, the stream, for `oscar-terminal`. Other `file/NAME` are the files the shell can read.
use alloc::{format, string::String, vec, vec::Vec};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use oscar_desktop::{protocol::MAX_PACKET, shell::Environment};
use oscar_desktop_native::{idle, read};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Backend, BackendError, Event, Scale, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

use crate::{HEIGHT, MIN_HEIGHT, MIN_WIDTH, Trash, WIDTH};

/// How often to retry what can't wait for the window or the stream to wake this.
const RETRY_MS: u64 = 16;
/// Reads of the stream per turn of the loop, so that a flood can't starve the keyboard or painting.
const READS: usize = 8;

/// The module directory is the native shell's read-only namespace. No invented files.
struct Modules {
    entries: Vec<(String, Handle)>,
}
impl Environment for Modules {
    fn pwd(&self) -> String {
        String::from("/")
    }
    fn cd(&mut self, path: &str) -> Result<(), String> {
        if matches!(path, "/" | "." | "..") {
            Ok(())
        } else {
            Err(String::from("directory not found"))
        }
    }
    fn list(&mut self, path: &str) -> Result<String, String> {
        self.cd(path)?;
        Ok(self.entries.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join("\n"))
    }
    fn read(&mut self, path: &str) -> Result<String, String> {
        let name = path.trim_start_matches('/');
        let h = self
            .entries
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, h)| *h)
            .ok_or_else(|| String::from("file not found"))?;
        let len = sys::mem_size(h).map_err(|e| format!("{e:?}"))?;
        if len == 0 {
            return Ok(String::new());
        }
        let at = sys::vm_map(h, 0, len, 0, dross_abi::vm::READ).map_err(|e| format!("{e:?}"))?;
        // SAFETY: the kernel validated this read-only memory object mapping. It is
        // live until vm_unmap below; the string owns a copy before that unmap.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, len.min(32 * 1024) as usize) };
        let result = core::str::from_utf8(bytes)
            .map(String::from)
            .map_err(|_| String::from("file is not UTF-8"));
        let _ = sys::vm_unmap(at, len);
        result
    }
}

pub fn client_main(bootstrap: Handle, terminal: bool) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("desktop bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    // Optional supervisor handshake after the first accepted frame. No device
    // authority is carried by this private, one-use readiness endpoint.
    let mut ready = b.handle("ready");
    let stream = terminal.then(|| b.handle("terminal").expect("terminal byte stream"));
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    if width < MIN_WIDTH || height < MIN_HEIGHT {
        println!("a window of {width}x{height} is too small for this program");
        return 1;
    }
    let mut text = TextSystem::new(4 << 20);
    // What isn't a font is a file for the shell.
    let files = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: pass them to this program as file/NAME");
        return 1;
    }
    let mut env = Modules {
        entries: files
            .into_iter()
            .filter_map(|name| b.handle(&format!("file/{name}")).map(|handle| (name, handle)))
            .collect(),
    };
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let intl = Intl::new(&tags);
    // A program with no window of its own runs in this one, under its own name.
    let title = b.value("title").map(String::from).unwrap_or_else(|| intl.format(&Trash::title(terminal)));
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = if terminal { Trash::terminal(&mut ui) } else { Trash::shell(&mut ui) };
    if let Some(channel) = stream
        && ui.backend_mut().watch(channel).is_err()
    {
        return 1;
    }
    let mut bytes = vec![0; MAX_PACKET];
    let mut pending = Vec::new();
    loop {
        let mut more = false;
        if let Some(channel) = stream {
            more = true;
            for _ in 0..READS {
                match read(channel, &mut bytes, 0) {
                    Ok(n) => app.feed(&mut ui, &bytes[..n]),
                    Err(e) if idle(e) => {
                        more = false;
                        break;
                    }
                    Err(Error::PeerClosed) => {
                        app.closed = true;
                        break;
                    }
                    Err(_) => return 1,
                }
            }
            if pending.is_empty() {
                pending = app.take_input();
            }
            if !pending.is_empty() {
                match sys::channel_write(channel, &pending, &[]) {
                    Ok(()) => pending.clear(),
                    Err(Error::ShouldWait) => {}
                    Err(_) => return 1,
                }
            }
        }
        if app.closed {
            return 0;
        }
        if ready.is_some() && ui.is_clean() && ui.backend().can_present()
            && let Some(channel) = ready.take()
        {
            let result = sys::channel_write(channel, b"ready", &[]);
            let _ = sys::close(channel);
            if result.is_err() {
                return 1;
            }
        }
        let deadline = if more {
            sys::clock()
        } else if ready.is_some() || !pending.is_empty() {
            sys::after_ms(RETRY_MS)
        } else {
            u64::MAX
        };
        match ui.wait(deadline) {
            Ok(Event::Timeout) => {}
            Ok(event) => app.handle(&mut ui, event, &mut env),
            Err(BackendError::Disconnected) => return 0,
            Err(BackendError::Protocol) => return 1,
        }
    }
}
