//! oscar-term: a terminal with tabs. A Linux program on dross: one PTY and shell per tab, each with a
//! thread reading it and waking the window's loop. Bootstrap: `window`, fonts as `file/NAME`, values
//! `width`, `height`, `locale`, `shell` (default /bin/sh).
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_intl::Intl;
use oscar_term::{Request, Tabs, m};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Event, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use std::{collections::BTreeMap, ffi::CString, io::{Read, Write}, os::fd::FromRawFd, sync::mpsc};

const WIDTH: u32 = 760;
const HEIGHT: u32 = 500;

enum News {
    Output(u32, Vec<u8>),
    Ended(u32),
}

struct Shell {
    master: std::fs::File,
    child: libc::pid_t,
}

/// Starts a shell on a new PTY. Returns its writable end and the descriptor for reading.
fn spawn_shell(shell: &str, cols: u16, rows: u16) -> Option<(Shell, std::fs::File)> {
    let program = CString::new(shell).ok()?;
    let interactive = CString::new("-i").ok()?;
    let term = CString::new("TERM=xterm-256color").ok()?;
    let home = CString::new("HOME=/root").ok()?;
    let path = CString::new("PATH=/usr/sbin:/usr/bin:/sbin:/bin").ok()?;
    let environment = [term.as_ptr(), home.as_ptr(), path.as_ptr(), std::ptr::null()];
    // SAFETY: the ordinary POSIX PTY lifecycle, with results checked before ownership transfers.
    // Between fork and exec, the child only makes async-signal-safe calls.
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
        if master < 0 || libc::grantpt(master) != 0 || libc::unlockpt(master) != 0 {
            return None;
        }
        let slave = libc::open(libc::ptsname(master), libc::O_RDWR | libc::O_NOCTTY);
        if slave < 0 {
            libc::close(master);
            return None;
        }
        let size = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
        libc::ioctl(master, libc::TIOCSWINSZ, &size);
        let child = libc::fork();
        if child < 0 {
            libc::close(master);
            libc::close(slave);
            return None;
        }
        if child == 0 {
            if libc::setsid() < 0 || libc::ioctl(slave, libc::TIOCSCTTY, 0) < 0 {
                libc::_exit(126);
            }
            for target in 0..3 {
                if libc::dup2(slave, target) < 0 {
                    libc::_exit(126);
                }
            }
            if slave > 2 {
                libc::close(slave);
            }
            let arguments = [program.as_ptr(), interactive.as_ptr(), std::ptr::null()];
            libc::execve(program.as_ptr(), arguments.as_ptr(), environment.as_ptr());
            libc::_exit(127);
        }
        libc::close(slave);
        let reader = libc::dup(master);
        if reader < 0 {
            libc::close(master);
            return None;
        }
        Some((Shell { master: std::fs::File::from_raw_fd(master), child }, std::fs::File::from_raw_fd(reader)))
    }
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("terminal bootstrap");
    let _ = sys::close(Handle(1));
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let shell = String::from(b.value("shell").unwrap_or("/bin/sh"));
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
    let mut tabs = Tabs::build(&mut ui);
    let (news, arrivals) = mpsc::channel::<News>();
    let mut shells: BTreeMap<u32, Shell> = BTreeMap::new();
    loop {
        for request in tabs.take_requests() {
            match request {
                Request::Spawn(number) => {
                    // The grid decides the shell's window size, so lay out first.
                    let _ = ui.frame();
                    let (cols, rows) = tabs.grid_of(&ui, number).unwrap_or_else(|| Tabs::estimate_grid(width, height));
                    match spawn_shell(&shell, cols as u16, rows as u16) {
                        Some((process, mut reader)) => {
                            shells.insert(number, process);
                            let news = news.clone();
                            std::thread::spawn(move || {
                                let mut bytes = vec![0u8; 16 * 1024];
                                loop {
                                    match reader.read(&mut bytes) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => {
                                            if news.send(News::Output(number, bytes[..n].to_vec())).is_err() {
                                                return;
                                            }
                                            waker.wake();
                                        }
                                    }
                                }
                                let _ = news.send(News::Ended(number));
                                waker.wake();
                            });
                        }
                        None => {
                            eprintln!("can't start {shell}");
                            tabs.shell_ended(&mut ui, number);
                        }
                    }
                }
                Request::Kill(number) => {
                    if let Some(process) = shells.remove(&number) {
                        // SAFETY: a signal to a child of this process. Closing the master also hangs it up.
                        unsafe { libc::kill(process.child, libc::SIGHUP) };
                    }
                }
                Request::Write(number, bytes) => {
                    if let Some(process) = shells.get_mut(&number) {
                        let _ = process.master.write_all(&bytes);
                    }
                }
            }
        }
        if tabs.closed {
            for process in shells.values() {
                // SAFETY: as above.
                unsafe { libc::kill(process.child, libc::SIGHUP) };
            }
            return;
        }
        let event = match ui.wait(u64::MAX) {
            Ok(event) => event,
            Err(e) => {
                eprintln!("lost the window server: {e:?}");
                return;
            }
        };
        if event == Event::Woken {
            for item in arrivals.try_iter() {
                match item {
                    News::Output(number, bytes) => tabs.output(&mut ui, number, &bytes),
                    News::Ended(number) => {
                        if let Some(process) = shells.remove(&number) {
                            let mut status = 0;
                            // SAFETY: reaps this process's own child.
                            unsafe { libc::waitpid(process.child, &mut status, 0) };
                        }
                        tabs.shell_ended(&mut ui, number);
                    }
                }
            }
        } else {
            tabs.handle(&mut ui, event);
        }
    }
}
