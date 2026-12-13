//! oscar-term: a terminal with tabs. A Linux program on dross: one PTY and shell per tab. It stays
//! single-threaded, reading the PTYs from its loop without blocking, because dross's fork refuses a
//! process with several threads and each new tab forks. Bootstrap: `window`, fonts as `file/NAME`,
//! values `width`, `height`, `locale`, `shell` (default /bin/sh).
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_intl::Intl;
use oscar_term::{Request, Tabs, m};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{Backend, Event, Scale, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};
use std::{
    collections::BTreeMap,
    ffi::CString,
    io::{ErrorKind, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

const WIDTH: u32 = 760;
const HEIGHT: u32 = 500;

// Reads per shell per look, so a flood can't keep the window from answering.
const READS: usize = 8;

struct Shell {
    master: std::fs::File,
    child: libc::pid_t,
}

/// Starts a shell on a new PTY.
fn spawn_shell(shell: &str, cols: u16, rows: u16) -> Option<Shell> {
    let program = CString::new(shell).ok()?;
    let interactive = CString::new("-i").ok()?;
    let term = CString::new("TERM=xterm-256color").ok()?;
    let home = CString::new("HOME=/root").ok()?;
    let path = CString::new("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin").ok()?;
    let environment = [
        term.as_ptr(),
        home.as_ptr(),
        path.as_ptr(),
        std::ptr::null(),
    ];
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
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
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
        libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
        Some(Shell {
            master: std::fs::File::from_raw_fd(master),
            child,
        })
    }
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("terminal bootstrap");
    let _ = sys::close(Handle(1));
    let window = b.handle("window").expect("window channel");
    let mut width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let mut height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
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
    // Poll the window and PTYs together: neither a key nor delayed shell output needs a timer.
    let notify = sys::notify_create().expect("terminal window notification");
    let fd = sys::import_unix_fd(notify).expect("terminal notification fd");
    // SAFETY: the import returned a new, close-on-exec descriptor.
    let window_fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let backend = match WindowBackend::open_shared(window, width, height, &title, notify) {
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
            scale: Scale::ONE,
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
    let mut tabs = Tabs::build(&mut ui);
    let _ = ui.set_resizable(oscar_term::MIN_WIDTH, oscar_term::MIN_HEIGHT);
    let mut shells: BTreeMap<u32, Shell> = BTreeMap::new();
    let mut bytes = vec![0u8; 16 * 1024];
    let mut fds = Vec::new();
    loop {
        for request in tabs.take_requests() {
            match request {
                Request::Spawn(number) => {
                    // The grid decides the shell's window size, so lay out first.
                    let _ = ui.frame();
                    let (cols, rows) = tabs
                        .grid_of(&ui, number)
                        .unwrap_or_else(|| Tabs::estimate_grid(width, height));
                    match spawn_shell(&shell, cols as u16, rows as u16) {
                        Some(process) => {
                            shells.insert(number, process);
                        }
                        None => {
                            eprintln!("can't start {shell}");
                            tabs.shell_ended(&mut ui, number);
                        }
                    }
                }
                Request::Kill(number) => {
                    if let Some(process) = shells.remove(&number) {
                        // SAFETY: a signal to a child of this process, then reaping it. Closing the
                        // master also hangs it up.
                        unsafe {
                            libc::kill(process.child, libc::SIGHUP);
                            libc::waitpid(process.child, std::ptr::null_mut(), libc::WNOHANG);
                        }
                    }
                }
                Request::Resize(number, cols, rows) => {
                    if let Some(process) = shells.get(&number) {
                        let size = libc::winsize {
                            ws_row: rows as u16,
                            ws_col: cols as u16,
                            ws_xpixel: 0,
                            ws_ypixel: 0,
                        };
                        // SAFETY: an open PTY and a valid winsize. The kernel tells the shell.
                        unsafe { libc::ioctl(process.master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
                    }
                }
                Request::Write(number, input) => {
                    if let Some(process) = shells.get_mut(&number) {
                        let _ = process.master.write_all(&input);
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

        let event = match ui.wait(0) {
            Ok(event) => event,
            Err(e) => {
                eprintln!("lost the window server: {e:?}");
                return;
            }
        };
        if let Event::Resized { width: w, height: h } = event {
            (width, height) = (w, h);
        }
        let timeout = if event != Event::Timeout {
            tabs.handle(&mut ui, event);
            // There may be more UI events, or a request to issue before sleeping.
            0
        } else {
            ui.next_timer().map_or(-1, |deadline| {
                deadline.saturating_sub(sys::clock()).div_ceil(1_000_000).min(i32::MAX as u64) as i32
            })
        };
        fds.clear();
        let readable = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        fds.push(readable(window_fd.as_raw_fd()));
        fds.extend(shells.values().map(|p| readable(p.master.as_raw_fd())));
        // SAFETY: poll writes only revents in the supplied array.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            eprintln!("terminal poll: {error}");
            return;
        }
        if fds[0].revents != 0 {
            // Take the notification bits; the next UI pump drains the window channel.
            if ui.backend_mut().wait(0).is_err() {
                return;
            }
        }

        let mut ended = Vec::new();
        for ((number, process), fd) in shells.iter_mut().zip(&fds[1..]) {
            if fd.revents == 0 {
                continue;
            }
            for _ in 0..READS {
                match process.master.read(&mut bytes) {
                    Ok(0) => {
                        ended.push(*number);
                        break;
                    }
                    Ok(n) => {
                        tabs.output(&mut ui, *number, &bytes[..n]);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    // A hung-up PTY reads as an error once the shell has gone.
                    Err(_) => {
                        ended.push(*number);
                        break;
                    }
                }
            }
        }
        for number in ended {
            if let Some(process) = shells.remove(&number) {
                // SAFETY: reaps this process's own child.
                unsafe { libc::waitpid(process.child, std::ptr::null_mut(), 0) };
            }
            tabs.shell_ended(&mut ui, number);
        }
    }
}
