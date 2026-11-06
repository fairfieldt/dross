//! Host seat/display adapter. Protocol serialization is used even in this process.
use minifb::{Key as HostKey, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
use oscar_desktop::{
    app::{HEIGHT, Trash, WIDTH},
    canvas::Canvas,
    protocol::{Input, KeyState, Packet},
    server::{Delivery, Server},
    shell::Environment,
};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

struct Files {
    cwd: PathBuf,
}
impl Files {
    fn path(&self, path: &str) -> PathBuf {
        self.cwd.join(path)
    }
}
impl Environment for Files {
    fn pwd(&self) -> String {
        self.cwd.display().to_string()
    }
    fn cd(&mut self, path: &str) -> Result<(), String> {
        let path = self.path(path).canonicalize().map_err(|e| e.to_string())?;
        if !path.is_dir() {
            return Err("not a directory".into());
        }
        self.cwd = path;
        Ok(())
    }
    fn list(&mut self, path: &str) -> Result<String, String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(self.path(path))
            .map_err(|e| e.to_string())?
            .take(512)
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry
                .file_name()
                .to_string_lossy()
                .replace(|c: char| c.is_control(), "?");
            names.push(format!(
                "{name}{}",
                if entry.path().is_dir() { "/" } else { "" }
            ));
        }
        names.sort();
        Ok(names.join("\n"))
    }
    fn read(&mut self, path: &str) -> Result<String, String> {
        if !fs::metadata(self.path(path))
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err("not a regular file".into());
        }
        let file = fs::File::open(self.path(path)).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(32 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        String::from_utf8(bytes).map_err(|_| "file is not UTF-8".into())
    }
}

fn dispatch(server: &mut Server, app: &mut Trash, env: &mut Files, packet: Packet) {
    let bytes = packet.encode().expect("encode client packet");
    let out = server.request(1, Packet::decode(&bytes).expect("decode client packet"));
    deliver(app, env, out);
}
fn deliver(app: &mut Trash, env: &mut Files, out: Vec<Delivery>) {
    for delivery in out {
        assert_eq!(delivery.client, 1);
        let bytes = delivery.packet.encode().expect("encode server packet");
        app.receive(Packet::decode(&bytes).expect("decode server packet"), env)
            .expect("server response");
    }
}
fn frame(server: &mut Server, app: &mut Trash, env: &mut Files) {
    let mut replies = Vec::new();
    app.frame(env, |packet| {
        let wire = packet.encode()?;
        replies.extend(server.request(1, Packet::decode(&wire)?));
        Ok(())
    })
    .expect("upload frame");
    deliver(app, env, replies);
}
fn ppm(canvas: &Canvas, path: &str) -> std::io::Result<()> {
    let mut file = std::io::BufWriter::new(fs::File::create(path)?);
    write!(file, "P6\n{} {}\n255\n", canvas.width(), canvas.height())?;
    for &pixel in canvas.pixels() {
        file.write_all(&[(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8])?;
    }
    file.flush()
}
struct Pty {
    input: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}
impl Pty {
    fn spawn(argv: &[String], cols: usize, rows: usize) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows as u16,
                cols: cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open PTY");
        let mut command = CommandBuilder::new(&argv[0]);
        command.args(&argv[1..]);
        command.env("TERM", "xterm-256color");
        let child = pair
            .slave
            .spawn_command(command)
            .expect("spawn terminal command");
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().expect("PTY reader");
        let input = pair.master.take_writer().expect("PTY writer");
        let (tx, output) = mpsc::sync_channel(16);
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            loop {
                match reader.read(&mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(bytes[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Self {
            input,
            output,
            child,
            _master: pair.master,
        }
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--help") {
        println!(
            "oscar-desktop-host [--headless FILE.ppm [COMMAND...]]\noscar-desktop-host --exec PROGRAM [ARG...]\nCtrl-Tab: switch between terminal and controls. Alt-Tab: cycle windows."
        );
        return;
    }
    let headless = args.first().is_some_and(|s| s == "--headless");
    let external = args.first().is_some_and(|s| s == "--exec");
    if (headless || external) && args.len() < 2 {
        eprintln!("missing output path or program; use --help");
        std::process::exit(2);
    }
    let mut server = Server::new(1024, 768).unwrap();
    let mut app = Trash::new(WIDTH, HEIGHT).unwrap();
    let mut env = Files {
        cwd: std::env::current_dir().unwrap(),
    };
    let create = app.create();
    dispatch(&mut server, &mut app, &mut env, create);
    if headless {
        let defaults = ["help".to_string(), "echo 'Oscar'".to_string()];
        let commands = if args.len() > 2 {
            &args[2..]
        } else {
            &defaults
        };
        for command in commands {
            app.command(command, &mut env);
        }
        frame(&mut server, &mut app, &mut env);
        ppm(server.render(), &args[1]).expect("write snapshot");
        for row in 0..app.terminal.rows() {
            println!("{}", app.terminal.line(row).trim_end());
        }
        return;
    }
    let mut pty = if external {
        app.use_byte_stream();
        Some(Pty::spawn(
            &args[1..],
            app.terminal.cols(),
            app.terminal.rows(),
        ))
    } else {
        None
    };
    let mut window =
        Window::new("Oscar", 1024, 768, WindowOptions::default()).expect("open display");
    window.set_target_fps(60);
    let mut last_pointer = (-1, -1, false);
    while window.is_open() && !app.closed {
        // A keyboard report's modifier byte.
        let mut modifiers = 0;
        for (bit, key) in [
            HostKey::LeftCtrl,
            HostKey::LeftShift,
            HostKey::LeftAlt,
            HostKey::LeftSuper,
            HostKey::RightCtrl,
            HostKey::RightShift,
            HostKey::RightAlt,
            HostKey::RightSuper,
        ]
        .into_iter()
        .enumerate()
        {
            if window.is_key_down(key) {
                modifiers |= 1 << bit;
            }
        }
        let mut inputs = Vec::new();
        if let Some((x, y)) = window.get_mouse_pos(MouseMode::Clamp) {
            let p = (x as i32, y as i32, window.get_mouse_down(MouseButton::Left));
            if p != last_pointer {
                inputs.push(Input::Pointer {
                    x: p.0,
                    y: p.1,
                    down: p.2,
                });
                last_pointer = p;
            }
        }
        // Like any seat, this says which keys moved, and the window server's layout says what they mean.
        let pressed = window.get_keys_pressed(KeyRepeat::No);
        let held = window.get_keys_pressed(KeyRepeat::Yes);
        let released = window.get_keys_released();
        let moved = pressed.iter().map(|key| (*key, KeyState::Press))
            .chain(held.iter().filter(|key| !pressed.contains(key)).map(|key| (*key, KeyState::Repeat)))
            .chain(released.iter().map(|key| (*key, KeyState::Release)));
        for (key, state) in moved {
            if let Some(usage) = usage(key) {
                inputs.push(Input::SeatKey { usage, state, modifiers });
            }
        }
        for input in inputs {
            let out = server.input(input);
            deliver(&mut app, &mut env, out);
        }
        if let Some(pty) = pty.as_mut() {
            for bytes in pty.output.try_iter().take(16) {
                app.feed(&bytes);
            }
            let input = app.take_input();
            if !input.is_empty() && pty.input.write_all(&input).is_err() {
                app.closed = true;
            }
            if pty
                .child
                .try_wait()
                .expect("wait terminal command")
                .is_some()
            {
                app.closed = true;
            }
        }
        frame(&mut server, &mut app, &mut env);
        window
            .update_with_buffer(server.render().pixels(), 1024, 768)
            .expect("present display");
    }
    let close = app.close_packet();
    dispatch(&mut server, &mut app, &mut env, close);
}
/// A host key as a USB HID keyboard usage.
fn usage(key: HostKey) -> Option<u8> {
    use HostKey::*;
    const LETTERS: [HostKey; 26] = [A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z];
    const DIGITS: [HostKey; 10] = [Key1, Key2, Key3, Key4, Key5, Key6, Key7, Key8, Key9, Key0];
    const PAD: [HostKey; 10] = [NumPad1, NumPad2, NumPad3, NumPad4, NumPad5, NumPad6, NumPad7, NumPad8, NumPad9, NumPad0];
    const FUNCTION: [HostKey; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    let within = |keys: &[HostKey], first: u8| keys.iter().position(|k| *k == key).map(|at| first + at as u8);
    within(&LETTERS, 0x04)
        .or_else(|| within(&DIGITS, 0x1e))
        .or_else(|| within(&PAD, 0x59))
        .or_else(|| within(&FUNCTION, 0x3a))
        .or(Some(match key {
            Enter => 0x28,
            Escape => 0x29,
            Backspace => 0x2a,
            Tab => 0x2b,
            Space => 0x2c,
            Minus => 0x2d,
            Equal => 0x2e,
            LeftBracket => 0x2f,
            RightBracket => 0x30,
            Backslash => 0x31,
            Semicolon => 0x33,
            Apostrophe => 0x34,
            Backquote => 0x35,
            Comma => 0x36,
            Period => 0x37,
            Slash => 0x38,
            CapsLock => 0x39,
            ScrollLock => 0x47,
            Pause => 0x48,
            Insert => 0x49,
            Home => 0x4a,
            PageUp => 0x4b,
            Delete => 0x4c,
            End => 0x4d,
            PageDown => 0x4e,
            Right => 0x4f,
            Left => 0x50,
            Down => 0x51,
            Up => 0x52,
            NumLock => 0x53,
            NumPadSlash => 0x54,
            NumPadAsterisk => 0x55,
            NumPadMinus => 0x56,
            NumPadPlus => 0x57,
            NumPadEnter => 0x58,
            NumPadDot => 0x63,
            Menu => 0x65,
            LeftCtrl => 0xe0,
            LeftShift => 0xe1,
            LeftAlt => 0xe2,
            LeftSuper => 0xe3,
            RightCtrl => 0xe4,
            RightShift => 0xe5,
            RightAlt => 0xe6,
            RightSuper => 0xe7,
            _ => return None,
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn real_pty_round_trip_and_ansi_output() {
        let argv = [
            "/bin/sh".into(),
            "-c".into(),
            r#"printf '\033[31mready\033[0m\n'; read -r line; printf 'reply:%s\n' "$line""#.into(),
        ];
        let mut pty = Pty::spawn(&argv, 80, 24);
        pty.input.write_all(b"oscar\n").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut bytes = Vec::new();
        while !bytes.windows(11).any(|b| b == b"reply:oscar") {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            bytes.extend(
                pty.output
                    .recv_timeout(remaining)
                    .expect("PTY reply before deadline"),
            );
        }
        assert!(bytes.windows(5).any(|b| b == b"\x1b[31m"));
        let mut terminal = oscar_desktop::terminal::Terminal::new(80, 24).unwrap();
        terminal.feed(&bytes);
        assert!((0..24).any(|row| terminal.line(row).contains("reply:oscar")));
    }
}
