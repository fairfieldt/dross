//! Richter's game client and GPU renderer in an Oscar shared window.
#[cfg(target_os = "dross")]
extern crate quake_events as winit;
mod editor;
mod input;
mod loading;
mod menu;
mod session_control;
use anyhow::{Result, anyhow, ensure};
use dross_rt::sys;
#[cfg(not(target_os = "dross"))]
use dross_rt::{Handle, bootstrap::Bootstrap};
use oscar_desktop_native::window::{Event, Window};
use oscar_wgpu::{Backend, Gpu, output::Output};
use richter::{
    client::{
        self, Client,
        input::{Input, InputFocus},
        render::{self, Extent2d, GraphicsState, RenderTargetResolve},
    },
    common::{
        console::{CmdRegistry, Console, CvarRegistry},
        vfs::Vfs,
    },
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let value = |key: &str| {
        args.iter()
            .position(|a| a == key)
            .and_then(|i| args.get(i + 1))
    };
    #[cfg(target_os = "dross")]
    let bootstrap = dross_host::take_bootstrap();
    #[cfg(not(target_os = "dross"))]
    let bootstrap = if std::env::var("DROSS_BOOTSTRAP").as_deref() == Ok("1") {
        let b = Bootstrap::read(Handle(1)).map_err(|e| anyhow!("bootstrap: {e:?}"))?;
        let _ = sys::close(Handle(1));
        Some(b)
    } else {
        None
    };
    #[cfg(target_os = "dross")]
    oscar_wgpu::native::initialize(bootstrap.as_ref().ok_or_else(|| anyhow!("missing native bootstrap"))?)?;
    let observer = bootstrap.as_ref().and_then(|b| b.handle("observer"));
    let mut pending_report: Option<Vec<u8>> = None;
    let mut snapshot_requested = false;
    let mut snapshot_sent = false;
    let mut input_reports = 0u32;
    let basedir = PathBuf::from(
        value("--base-dir")
            .map(String::as_str)
            .or_else(|| bootstrap.as_ref().and_then(|b| b.value("quake")))
            .unwrap_or("/root/quake"),
    );
    let backend = Backend::parse(
        value("--backend")
            .map(String::as_str)
            .or_else(|| bootstrap.as_ref().and_then(|b| b.value("gpu-backend")))
            .unwrap_or("vulkan"),
    )?;
    let bus = value("--bus").map(|n| n.parse()).transpose()?.or_else(|| {
        bootstrap
            .as_ref()
            .and_then(|b| b.value_u64("gpu-bus"))
            .map(|n| n as u32)
    });
    let frames: Option<u32> = value("--frames").map(|n| n.parse()).transpose()?;
    let check_input = args.iter().any(|arg| arg == "--check-input");
    let demo = value("--demo")
        .map(String::as_str)
        .or_else(|| bootstrap.as_ref().and_then(|b| b.value("demo")));
    let connect = value("--connect")
        .map(String::as_str)
        .or_else(|| bootstrap.as_ref().and_then(|b| b.value("server")));
    ensure!(
        !check_input || (frames.is_some() && connect.is_some()),
        "--check-input requires --connect and --frames"
    );
    ensure!(
        demo.is_some() || connect.is_some(),
        "supply --demo NAME or --connect HOST:PORT"
    );
    let (width, height) = (640, 400);
    let mut window = bootstrap
        .as_ref()
        .and_then(|b| b.handle("window"))
        .map(|channel| {
            Window::open(channel, width, height, "Quake").map_err(|e| anyhow!("window: {e:?}"))
        })
        .transpose()?;
    if let Some(window) = window.as_mut() {
        window
            .set_resizable(320, 200)
            .map_err(|e| anyhow!("resize: {e:?}"))?;
    }
    let (width, height) = window
        .as_ref()
        .map(Window::dimensions)
        .unwrap_or((width, height));
    let gpu = Gpu::request(
        backend,
        bus,
        &wgpu::DeviceDescriptor {
            label: Some("Quake"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits {
                ..wgpu::Limits::downlevel_defaults()
            },
            ..Default::default()
        },
    )?;
    println!(
        "Quake renderer: {:?} bus={bus:?} adapter={:?} window={width}x{height}",
        backend, gpu.info
    );
    let vfs = Rc::new(Vfs::with_base_dir(basedir));
    let names = Rc::new(RefCell::new(Vec::new()));
    let cvars = Rc::new(RefCell::new(CvarRegistry::new(names.clone())));
    client::register_cvars(&cvars.borrow()).map_err(|e| anyhow!("client cvars: {e}"))?;
    render::register_cvars(&cvars.borrow());
    let cmds = Rc::new(RefCell::new(CmdRegistry::new(names)));
    let console = Rc::new(RefCell::new(Console::new(cmds.clone(), cvars.clone())));
    let actions = Rc::new(RefCell::new(Vec::new()));
    let session = bootstrap.as_ref().and_then(|b| b.handle("session"));
    let menu = Rc::new(RefCell::new(
        menu::build_main_menu(actions.clone(), session.is_some())
            .map_err(|e| anyhow!("menu: {e}"))?,
    ));
    let input = Rc::new(RefCell::new(Input::new(
        InputFocus::Game,
        console.clone(),
        menu.clone(),
    )));
    input.borrow_mut().bind_defaults();
    let mut graphics = GraphicsState::new(
        gpu.device.clone(),
        gpu.queue.clone(),
        Extent2d { width, height },
        1,
        vfs.clone(),
    )
    .map_err(|e| anyhow!("graphics: {e}"))?;
    let mut game = Client::new(
        vfs,
        cvars.clone(),
        cmds.clone(),
        console.clone(),
        input.clone(),
        &graphics,
        &menu.borrow(),
    );
    let quit = actions.clone();
    cmds.borrow_mut().insert_or_replace(
        "quit",
        Box::new(move |_| {
            quit.borrow_mut().push(menu::Action::Quit);
            String::new()
        }),
    )?;
    console.borrow().stuff_text(match demo {
        Some(demo) => format!("playdemo {}\n", demo.strip_suffix(".dem").unwrap_or(demo)),
        None => format!("connect {}\n", connect.unwrap()),
    });
    console.borrow().execute();
    let mut output = Output::new(&gpu.device, width, height)?;
    let mut destination = window
        .as_ref()
        .filter(|_| gpu.supports_native_import())
        .map(|window| {
            let (p, bytes) = window.shared_memory();
            unsafe { oscar_wgpu::native::import(&gpu.device, p, bytes, width, height) }
        })
        .transpose()?;
    let mut native_input = input::NativeInput::default();
    let mut editor = editor::Editor::default();
    let mut focused = true;
    let mut input_focus = InputFocus::Game;
    let mut published = None;
    let mut restart_deadline = None;
    let mut movement_start = None;
    let mut movement_distance = 0f32;
    let start = Instant::now();
    let mut previous = start;
    let mut rendered = 0u32;
    let mut world_frames = 0u32;
    let mut pending_window = VecDeque::new();
    let mut pending_session = VecDeque::new();
    let mut visible_world_frames = 0u32;
    let mut hashes = std::collections::HashSet::new();
    loop {
        if frames.is_some_and(|limit| rendered >= limit) {
            break;
        }
        let mut check_session = true;
        let mut window_polls = 0;
        while window_polls < 32 {
            let step = loading::next_input(
                || {
                    if !check_session {
                        return Ok(None);
                    }
                    check_session = false;
                    match pending_session.pop_front() {
                        Some(message) => Ok(Some(message)),
                        None => loading::session(session, restart_deadline.is_some()),
                    }
                },
                || match pending_window.pop_front() {
                    Some(event) => Ok(Some(event)),
                    None => window.as_mut().map_or(Ok(None), |window| window.poll(0)),
                },
            )?;
            match step {
                loading::LoopInput::Session(message) => match message {
                    session_control::Message::Quit => {
                        native_input.release(&mut input.borrow_mut())?;
                        return Ok(());
                    }
                    session_control::Message::Restarted => {
                        restart_deadline = None;
                        console.borrow().stuff_text(format!(
                            "connect {}\n",
                            connect.ok_or_else(|| anyhow!("no local endpoint"))?
                        ));
                        println!("Quake: new game server active; reconnecting");
                    }
                },
                loading::LoopInput::Idle => break,
                loading::LoopInput::Window(event) => {
                    window_polls += 1;
                    match event {
                        Some(Event::Close) => {
                            println!(
                            "ok: Quake native close after {rendered} frames, {world_frames} world frames"
                        );
                            return Ok(());
                        }
                        Some(Event::Resized { width, height }) => {
                            let window = window
                                .as_mut()
                                .ok_or_else(|| anyhow!("resize without a window"))?;
                            graphics.update(Extent2d { width, height }, 1);
                            output = Output::new(&gpu.device, width, height)?;
                            let (p, bytes) = window.shared_memory();
                            destination = if gpu.supports_native_import() {
                                Some(unsafe {
                                    oscar_wgpu::native::import(
                                        &gpu.device,
                                        p,
                                        bytes,
                                        width,
                                        height,
                                    )?
                                })
                            } else {
                                None
                            };
                        }
                        Some(Event::Input(event)) => {
                            input_reports += u32::from(matches!(
                                event,
                                oscar_desktop::protocol::Input::KeyboardState { .. }
                            ));
                            native_input.handle(&mut input.borrow_mut(), event)?;
                        }
                        Some(Event::Text(text)) => {
                            native_input.text(&mut input.borrow_mut(), &text)?;
                            editor.changed();
                        }
                        Some(Event::Focus(value)) => {
                            focused = value;
                            if !value {
                                native_input.release(&mut input.borrow_mut())?;
                            }
                        }
                        Some(Event::TextEdit(edit)) => {
                            let window = window
                                .as_mut()
                                .ok_or_else(|| anyhow!("text edit without a window"))?;
                            editor.focus(focused && input.borrow().focus() == InputFocus::Console);
                            let reply =
                                editor.edit(&mut input.borrow_mut(), &mut native_input, edit)?;
                            window
                                .send_message(oscar_desktop::protocol::Message::TextReply(reply))
                                .map_err(|e| anyhow!("text reply: {e:?}"))?;
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(until) = restart_deadline {
            ensure!(Instant::now() < until, "new game restart timed out");
        }
        for action in core::mem::take(&mut *actions.borrow_mut()) {
            native_input.release(&mut input.borrow_mut())?;
            match action {
                menu::Action::Resume => input.borrow_mut().set_focus(InputFocus::Game),
                menu::Action::Console => input.borrow_mut().set_focus(InputFocus::Console),
                menu::Action::Quit => return Ok(()),
                menu::Action::NewGame => {
                    let ch = session.ok_or_else(|| anyhow!("no local server"))?;
                    if restart_deadline.is_none() {
                        game.disconnect();
                        sys::channel_write(ch, b"restart", &[])
                            .map_err(|e| anyhow!("restart: {e:?}"))?;
                        restart_deadline = Some(Instant::now() + Duration::from_secs(10));
                    }
                }
            }
        }
        if window.as_ref().is_some_and(|w| !w.can_present()) {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        if let (Some(observer), Some(report)) = (observer, pending_report.take()) {
            let _ = sys::channel_write(observer, &report, &[]);
        }
        if let Some(observer) = observer {
            let mut request = [0; 4];
            if !snapshot_sent
                && sys::channel_read(observer, &mut request, &mut [], sys::after_ms(0)) == Ok((4, 0))
                && request == *b"snap"
            {
                snapshot_requested = true;
            }
        }
        let now = Instant::now();
        let dt = if frames.is_some() {
            chrono::Duration::milliseconds(16)
        } else {
            chrono::Duration::from_std(now - previous)?
        };
        previous = now;
        if check_input && game.world_loaded() {
            if world_frames == 30 {
                movement_start = game.player_origin();
                native_input.handle(
                    &mut input.borrow_mut(),
                    oscar_desktop::protocol::Input::KeyboardState {
                        keys: [26, 0, 0, 0, 0, 0],
                        modifiers: 0,
                    },
                )?;
            }
            if world_frames == 90 {
                native_input.release(&mut input.borrow_mut())?;
            }
            if let (Some(a), Some(b)) = (movement_start, game.player_origin()) {
                movement_distance =
                    movement_distance.max(((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt());
            }
        }
        native_input.frame(
            &mut input.borrow_mut(),
            dt.num_microseconds().unwrap_or(0) as f64 / 1_000_000.,
        )?;
        let mut loading_error = None;
        let mut loading_closed = false;
        let frame = game.frame_with_loading_control(dt, &graphics, &mut || {
            let result = loading::poll(
                || match window.as_mut() {
                    None => Ok(None),
                    Some(window) => match window.poll(0) {
                        Ok(event) => Ok(event),
                        Err(dross_rt::Error::PeerClosed) => Ok(Some(Event::Close)),
                        Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => Ok(None),
                        Err(error) => Err(anyhow!("loading input: {error:?}")),
                    },
                },
                || loading::session(session, restart_deadline.is_some()),
                &mut pending_window,
                &mut pending_session,
            );
            match result {
                Ok(true) => true,
                Ok(false) => { loading_closed = true; false }
                Err(error) => { loading_error = Some(error); false }
            }
        });
        if let Some(error) = loading_error { return Err(error); }
        if loading_closed {
            native_input.release(&mut input.borrow_mut())?;
            println!("ok: Quake native close while loading");
            return Ok(());
        }
        frame.map_err(|e| anyhow!("game: {e}"))?;
        // Window::poll has already accepted any new shared buffer. Apply its
        // queued resize before graphics can use the previous dimensions/import.
        if !pending_window.is_empty() || !pending_session.is_empty() { continue; }
        if let Some(game_input) = input.borrow_mut().game_input_mut() {
            game.handle_input(game_input, dt)
                .map_err(|e| anyhow!("game input: {e}"))?;
        }
        console.borrow().execute();
        let next_focus = input.borrow().focus();
        if next_focus != input_focus {
            native_input.release(&mut input.borrow_mut())?;
            input_focus = next_focus;
        }
        editor.focus(focused && next_focus == InputFocus::Console);
        let state = editor.state();
        if state != published {
            if let Some(w) = window.as_ref() {
                w.send_message(oscar_desktop::protocol::Message::EditorState(state.clone()))
                    .map_err(|e| anyhow!("console editor: {e:?}"))?;
            }
            published = state;
        }
        if rendered == 0 {
            for line in console.borrow().output().lines() {
                println!("console: {}", line.iter().collect::<String>());
            }
        }
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        game.render(
            &graphics,
            &mut encoder,
            output.width,
            output.height,
            &menu.borrow(),
            input.borrow().focus(),
        )
        .map_err(|e| anyhow!("render: {e}"))?;
        output.encode_from_texture(
            &mut encoder,
            graphics.final_pass_target().resolve_attachment(),
            destination.as_ref(),
        )?;
        let submission = gpu.queue.submit([encoder.finish()]);
        gpu.wait(submission);
        let mut frame_visible = false;
        if frames.is_some() || observer.is_some() {
            let pixels = output.readback(&gpu.device, &gpu.queue)?;
            let world_colors: std::collections::HashSet<_> = pixels
                [..(output.width * (output.height * 2 / 3)) as usize]
                .iter()
                .map(|p| p & 0xffffff)
                .filter(|p| *p != 0)
                .collect();
            frame_visible = game.world_loaded() && world_colors.len() > 32;
            if snapshot_requested && frame_visible {
                // A private observer may retain one already-fenced readback.
                // Only CPU snapshot backing leaves the renderer, never GPU BOs.
                let bytes = (pixels.len() * 4) as u64;
                ensure!(bytes <= 4096 * 4096 * 4, "observer snapshot too large");
                let memory = dross_rt::owned::Memory::create(bytes.next_multiple_of(4096), 0)
                    .map_err(|e| anyhow!("snapshot allocation: {e:?}"))?;
                let mapping = memory.map(0, bytes.next_multiple_of(4096), dross_rt::abi::vm::READ | dross_rt::abi::vm::WRITE)
                    .map_err(|e| anyhow!("snapshot mapping: {e:?}"))?;
                unsafe {
                    core::ptr::copy_nonoverlapping(pixels.as_ptr().cast::<u8>(), mapping.as_mut_ptr().unwrap(), bytes as usize);
                }
                drop(mapping);
                let grant = memory.try_duplicate(dross_rt::abi::rights::READ | dross_rt::abi::rights::MAP | dross_rt::abi::rights::TRANSFER)
                    .map_err(|e| anyhow!("snapshot grant: {e:?}"))?.into_raw();
                let mut report = Vec::new();
                for value in [rendered + 1, output.width, output.height, 1, 1, input_reports, 0, 0] {
                    report.extend_from_slice(&value.to_le_bytes());
                }
                if sys::channel_write(observer.unwrap(), &report, &[grant]).is_ok() {
                    snapshot_requested = false;
                    snapshot_sent = true;
                } else {
                    let _ = sys::close(grant);
                }
            }
            visible_world_frames += u32::from(frame_visible);
            let hash = pixels[..(output.width * (output.height * 2 / 3)) as usize]
                .iter()
                .fold(0xcbf29ce484222325u64, |h, p| {
                    (h ^ *p as u64).wrapping_mul(0x100000001b3)
                });
            if frame_visible {
                hashes.insert(hash);
            }
            if rendered % 30 == 0 {
                println!("frame {rendered}: {hash:016x}");
            }
            if frames.is_some_and(|limit| rendered + 1 == limit) {
                if let Some(path) = value("--output") {
                    save_ppm(path, output.width, output.height, &pixels)?;
                }
            }
        }
        if observer.is_some() {
            let mut report = Vec::new();
            for value in [
                rendered + 1,
                output.width,
                output.height,
                u32::from(game.world_loaded()),
                u32::from(frame_visible),
                input_reports,
            ] {
                report.extend_from_slice(&value.to_le_bytes());
            }
            let origin = game.player_origin();
            for component in [origin.map_or(0., |p| p.x), origin.map_or(0., |p| p.y)] {
                report.extend_from_slice(&component.to_le_bytes());
            }
            pending_report = Some(report);
        }
        if let Some(window) = window.as_mut() {
            let presented = if gpu.supports_native_import() {
                window.present_ready()
            } else {
                let pixels = output.readback(&gpu.device, &gpu.queue)?;
                window.present(&pixels)
            };
            if loading::window_present(presented)? == loading::Presentation::WindowClosed {
                native_input.release(&mut input.borrow_mut())?;
                return Ok(());
            }
        }
        world_frames += u32::from(game.world_loaded());
        rendered += 1;
        if connect.is_some() {
            // FrameDone paces native windows. The extra sleep held Indite at
            // 42.68 vs 60.03 application FPS:
            // results/continuing-work-20261107/indite-quiet-pacing/QUIET-SUMMARY.json.
            if window.is_none() {
                std::thread::sleep(Duration::from_millis(16));
            }
        } else if frames.is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    if check_input {
        ensure!(
            movement_distance > 8.,
            "forward input did not move the server player: {movement_distance}"
        );
        println!("input: server player moved {movement_distance:.1} units horizontally");
    }
    ensure!(
        visible_world_frames > rendered / 2,
        "too few nonblack world frames: {visible_world_frames}/{rendered}"
    );
    ensure!(
        world_frames > rendered / 2,
        "too few actual world frames: {world_frames}/{rendered}"
    );
    ensure!(
        hashes.len() > 1,
        "demo produced fewer than two distinct GPU frames"
    );
    println!(
        "ok: Quake {rendered} frames, {world_frames} world frames, {} distinct frames, {:?}",
        hashes.len(),
        start.elapsed()
    );
    Ok(())
}
fn save_ppm(path: &str, w: u32, h: u32, pixels: &[u32]) -> Result<()> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    write!(f, "P6\n{w} {h}\n255\n")?;
    for p in pixels {
        f.write_all(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8])?;
    }
    f.flush()?;
    Ok(())
}
