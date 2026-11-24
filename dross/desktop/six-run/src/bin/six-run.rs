//! six-run: starts Linux programs for Six, which is native and has no fork, pipes or PTYs. A Linux program on dross, kept to one
//! thread because dross's fork refuses a process with several, and `poll` covers both the programs' output and the channel, through
//! the notification bound to it. Bootstrap: `control`, the channel to Six. It ends when that does, taking its programs with it.
use dross_abi::Error;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use six_run::{Ask, MAX_OUTPUT, Tell};
use std::{collections::BTreeMap, ffi::CString, ptr};

const CHANNEL_BIT: u64 = 1;
const PATH: &str = "PATH=/usr/local/bin:/usr/local/sbin:/usr/bin:/usr/sbin:/bin:/sbin";
/// What's waiting for Six to read before this stops reading more from a program.
const MOST_WAITING: usize = 256 << 10;
/// What's waiting for a program to read. One that lets this much build up has stopped listening, and is ended.
const MOST_UNWRITTEN: usize = 64 << 20;

struct Process {
    child: libc::pid_t,
    /// A terminal's master, or standard input's pipe.
    input: Option<libc::c_int>,
    /// What to read: on a terminal, only the one.
    outputs: Vec<(libc::c_int, bool)>,
    exited: Option<i32>,
    terminal: bool,
    /// What it hasn't read yet, in order: a message cut short would make no sense to a language server.
    unwritten: std::collections::VecDeque<u8>,
}

impl Process {
    /// Gives it what it'll take now.
    fn write_some(&mut self) {
        let Some(input) = self.input else {
            self.unwritten.clear();
            return;
        };
        while !self.unwritten.is_empty() {
            let (bytes, _) = self.unwritten.as_slices();
            // SAFETY: an fd this process owns, and bytes it holds.
            let wrote = unsafe { libc::write(input, bytes.as_ptr().cast(), bytes.len()) };
            if wrote <= 0 {
                // A pipe with no one left to read says so here, and the exit comes by itself.
                if wrote < 0 && errno() != libc::EAGAIN {
                    self.unwritten.clear();
                }
                return;
            }
            self.unwritten.drain(..wrote as usize);
        }
    }
}

fn errno() -> i32 {
    // SAFETY: reads this thread's error number.
    unsafe { *libc::__errno_location() }
}

fn c_strings(words: &[String]) -> Option<Vec<CString>> {
    words.iter().map(|word| CString::new(word.as_str()).ok()).collect()
}

/// Starts a program. What goes wrong before it can run comes back as an error number.
fn start(terminal: Option<(u16, u16)>, directory: &str, argv: &[String]) -> Result<Process, i32> {
    let argv = c_strings(argv).ok_or(libc::EINVAL)?;
    let mut argv_pointers: Vec<*const libc::c_char> = argv.iter().map(|word| word.as_ptr()).collect();
    argv_pointers.push(ptr::null());
    let directory = CString::new(directory).map_err(|_| libc::EINVAL)?;
    let term = CString::new("TERM=xterm-256color").map_err(|_| libc::EINVAL)?;
    let home = CString::new("HOME=/root").map_err(|_| libc::EINVAL)?;
    let path = CString::new(PATH).map_err(|_| libc::EINVAL)?;
    let environment = [term.as_ptr(), home.as_ptr(), path.as_ptr(), ptr::null()];
    // A pipe that closes on exec tells the parent whether exec worked, and if not, why.
    let mut report = [0; 2];
    // SAFETY: the ordinary POSIX process lifecycle, with results checked before ownership transfers. Between fork and exec the child
    // only makes async-signal-safe calls.
    unsafe {
        if libc::pipe2(report.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return Err(errno());
        }
        let mut stdin = [-1; 2];
        let mut stdout = [-1; 2];
        let mut stderr = [-1; 2];
        let (mut master, mut slave) = (-1, -1);
        match terminal {
            Some((cols, rows)) => {
                master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC);
                if master < 0 || libc::grantpt(master) != 0 || libc::unlockpt(master) != 0 {
                    return Err(errno());
                }
                slave = libc::open(libc::ptsname(master), libc::O_RDWR | libc::O_NOCTTY);
                if slave < 0 {
                    return Err(errno());
                }
                let size = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
                libc::ioctl(master, libc::TIOCSWINSZ, &size);
            }
            None => {
                if libc::pipe2(stdin.as_mut_ptr(), libc::O_CLOEXEC) != 0
                    || libc::pipe2(stdout.as_mut_ptr(), libc::O_CLOEXEC) != 0
                    || libc::pipe2(stderr.as_mut_ptr(), libc::O_CLOEXEC) != 0
                {
                    return Err(errno());
                }
            }
        }
        let child = libc::fork();
        if child < 0 {
            return Err(errno());
        }
        if child == 0 {
            let fail = || -> ! {
                let number = errno().to_ne_bytes();
                libc::write(report[1], number.as_ptr().cast(), number.len());
                libc::_exit(127)
            };
            if terminal.is_some() {
                if libc::setsid() < 0 || libc::ioctl(slave, libc::TIOCSCTTY, 0) < 0 {
                    fail();
                }
                for target in 0..3 {
                    if libc::dup2(slave, target) < 0 {
                        fail();
                    }
                }
                if slave > 2 {
                    libc::close(slave);
                }
            } else {
                libc::setpgid(0, 0);
                if libc::dup2(stdin[0], 0) < 0 || libc::dup2(stdout[1], 1) < 0 || libc::dup2(stderr[1], 2) < 0 {
                    fail();
                }
            }
            if libc::chdir(directory.as_ptr()) != 0 {
                fail();
            }
            libc::execvpe(argv_pointers[0], argv_pointers.as_ptr(), environment.as_ptr());
            fail();
        }
        libc::close(report[1]);
        let mut number = [0u8; 4];
        let told = libc::read(report[0], number.as_mut_ptr().cast(), number.len());
        libc::close(report[0]);
        if told == 4 {
            let mut status = 0;
            libc::waitpid(child, &mut status, 0);
            for fd in [master, slave, stdin[0], stdin[1], stdout[0], stdout[1], stderr[0], stderr[1]] {
                if fd >= 0 {
                    libc::close(fd);
                }
            }
            return Err(i32::from_ne_bytes(number));
        }
        let mut process = Process { child, input: None, outputs: Vec::new(), exited: None, terminal: terminal.is_some(), unwritten: Default::default() };
        if terminal.is_some() {
            libc::close(slave);
            libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
            process.input = Some(master);
            process.outputs.push((master, false));
        } else {
            libc::close(stdin[0]);
            libc::close(stdout[1]);
            libc::close(stderr[1]);
            for fd in [stdin[1], stdout[0], stderr[0]] {
                libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
            }
            process.input = Some(stdin[1]);
            process.outputs.push((stdout[0], false));
            process.outputs.push((stderr[0], true));
        }
        Ok(process)
    }
}

/// Keeps what can't go out yet, in order, as the channel has a limit of its own.
struct Outbox {
    control: Handle,
    waiting: std::collections::VecDeque<Vec<u8>>,
    bytes: usize,
}
impl Outbox {
    fn send(&mut self, tell: Tell) {
        let message = tell.encode();
        self.bytes += message.len();
        self.waiting.push_back(message);
        self.flush();
    }
    fn flush(&mut self) {
        while let Some(message) = self.waiting.front() {
            match sys::channel_write(self.control, message, &[]) {
                Ok(()) => {
                    self.bytes -= message.len();
                    self.waiting.pop_front();
                }
                Err(_) => return,
            }
        }
    }
}

/// Reports a process that has ended, once its output has all been read.
fn reap(processes: &mut BTreeMap<u32, Process>, outbox: &mut Outbox) {
    let mut done = Vec::new();
    for (number, process) in processes.iter_mut() {
        if process.exited.is_none() {
            let mut status = 0;
            // SAFETY: waits on this process's own child, without blocking.
            if unsafe { libc::waitpid(process.child, &mut status, libc::WNOHANG) } == process.child {
                process.exited = Some(if libc::WIFSIGNALED(status) { 128 + libc::WTERMSIG(status) } else { libc::WEXITSTATUS(status) });
            }
        }
        if let Some(code) = process.exited
            && process.outputs.is_empty()
        {
            done.push((*number, code));
        }
    }
    for (number, code) in done {
        if let Some(process) = processes.remove(&number) {
            if let Some(input) = process.input {
                // SAFETY: an fd this process owns, on its way out.
                unsafe { libc::close(input) };
            }
            let _ = process.terminal;
        }
        outbox.send(Tell::Exit { process: number, code });
    }
}

fn answer(ask: Ask, processes: &mut BTreeMap<u32, Process>, outbox: &mut Outbox) {
    match ask {
        Ask::Start { process, terminal, directory, argv } => match start(terminal, &directory, &argv) {
            Ok(started) => {
                processes.insert(process, started);
            }
            Err(errno) => outbox.send(Tell::Failed { process, errno }),
        },
        Ask::Input { process, bytes } => {
            if let Some(found) = processes.get_mut(&process) {
                found.unwritten.extend(&bytes);
                found.write_some();
                if found.unwritten.len() > MOST_UNWRITTEN {
                    // SAFETY: a signal to this process's own child.
                    unsafe { libc::kill(found.child, libc::SIGKILL) };
                    found.unwritten.clear();
                }
            }
        }
        Ask::Resize { process, cols, rows } => {
            if let Some(found) = processes.get(&process)
                && found.terminal
                && let Some(input) = found.input
            {
                let size = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
                // SAFETY: an open terminal and a valid winsize. The kernel tells the program.
                unsafe { libc::ioctl(input, libc::TIOCSWINSZ, &size) };
            }
        }
        Ask::Signal { process, signal } => {
            if let Some(found) = processes.get(&process) {
                // SAFETY: a signal to this process's own child and those it's started.
                unsafe {
                    libc::kill(-found.child, signal as i32);
                    libc::kill(found.child, signal as i32);
                }
            }
        }
        Ask::CloseInput { process } => {
            if let Some(found) = processes.get_mut(&process)
                && !found.terminal
                && let Some(input) = found.input.take()
            {
                // SAFETY: an fd this process owns.
                unsafe { libc::close(input) };
            }
        }
    }
}

fn main() {
    let b = Bootstrap::read(Handle(1)).expect("six-run bootstrap");
    let _ = sys::close(Handle(1));
    let control = b.handle("control").expect("six-run control channel");
    let notify = sys::notify_create().expect("six-run notification");
    sys::channel_bind(control, notify, CHANNEL_BIT).expect("six-run channel");
    let notify_fd = sys::import_unix_fd(notify).expect("six-run notification fd");
    let mut processes: BTreeMap<u32, Process> = BTreeMap::new();
    let mut outbox = Outbox { control, waiting: Default::default(), bytes: 0 };
    let mut message = vec![0u8; MAX_OUTPUT * 2];
    let mut output = vec![0u8; MAX_OUTPUT];
    loop {
        // What came from Six.
        loop {
            match sys::channel_read(control, &mut message, &mut [], 0) {
                Ok((length, _)) => {
                    if let Some(ask) = Ask::decode(&message[..length]) {
                        answer(ask, &mut processes, &mut outbox);
                    }
                }
                Err(Error::TimedOut | Error::ShouldWait) => break,
                // Six has gone, so everything goes with it.
                Err(_) => {
                    for process in processes.values() {
                        // SAFETY: a signal to this process's own children.
                        unsafe {
                            libc::kill(-process.child, libc::SIGHUP);
                            libc::kill(process.child, libc::SIGHUP);
                        }
                    }
                    return;
                }
            }
        }
        outbox.flush();
        // What the programs have written, unless Six has fallen behind.
        let mut fds = vec![libc::pollfd { fd: notify_fd, events: libc::POLLIN, revents: 0 }];
        let mut owners = Vec::new();
        for process in processes.values_mut() {
            process.write_some();
        }
        if outbox.bytes < MOST_WAITING {
            for (number, process) in &processes {
                for (fd, error) in &process.outputs {
                    fds.push(libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 });
                    owners.push((*number, *fd, *error));
                }
            }
        }
        // A short wait when there's something to tell or a child to reap, since neither wakes this.
        let unwritten = processes.values().any(|process| !process.unwritten.is_empty());
        let timeout = if !outbox.waiting.is_empty() || unwritten { 5 } else if processes.is_empty() { 1000 } else { 50 };
        // SAFETY: an array of pollfd of the length given.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready > 0 {
            if fds[0].revents != 0 {
                // Reading these clears the wake-up, and the messages are read above.
                let _ = sys::notify_wait(notify, 0);
            }
            for (at, (number, fd, error)) in owners.iter().enumerate() {
                let revents = fds[at + 1].revents;
                if revents == 0 {
                    continue;
                }
                // SAFETY: an fd this process owns, into its own buffer.
                let got = unsafe { libc::read(*fd, output.as_mut_ptr().cast(), output.len()) };
                if got > 0 {
                    outbox.send(Tell::Output { process: *number, error: *error, bytes: output[..got as usize].to_vec() });
                } else if got == 0 || errno() != libc::EAGAIN {
                    // Output's over: a hung-up terminal reads as an error once the program has gone.
                    if let Some(process) = processes.get_mut(number) {
                        process.outputs.retain(|(other, _)| other != fd);
                        if process.input != Some(*fd) {
                            // SAFETY: an fd this process owns, and nothing else will use it now.
                            unsafe { libc::close(*fd) };
                        }
                    }
                }
            }
        }
        reap(&mut processes, &mut outbox);
    }
}
