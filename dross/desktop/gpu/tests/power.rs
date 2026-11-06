use oscar_desktop::{
    canvas::{Canvas, Rect},
    protocol::{Input, Key, Message, Mods, Packet},
    server::Server,
    terminal::Terminal,
};
use oscar_desktop_gpu::power_protocol::{
    self as protocol, Failure, Lifecycle, Machine, Operation, Reply, Request, State,
};

/// Some pixels that depend on what the terminal holds: a row of its cells' colors.
fn draw(terminal: &Terminal, texture: &mut Canvas) {
    for (x, cell) in terminal.cells().iter().take(200).enumerate() {
        texture.fill(Rect::new(x as i32, 0, 1, 120), cell.fg);
    }
}

fn request(sequence: u64, operation: Operation) -> Request {
    Request {
        sequence,
        operation,
    }
}
struct Output {
    server: Server,
    pixels: Canvas,
    resources: bool,
    lease: bool,
    fence_complete: bool,
    restore_ack: bool,
    repaint_ok: bool,
    events: Vec<&'static str>,
}
impl Output {
    fn new() -> Self {
        Self {
            server: Server::new(640, 480).unwrap(),
            pixels: Canvas::new(640, 480).unwrap(),
            resources: true,
            lease: true,
            fence_complete: true,
            restore_ack: true,
            repaint_ok: true,
            events: Vec::new(),
        }
    }
}
impl Lifecycle for Output {
    fn pause(&mut self) -> Result<(), Failure> {
        self.events.push("fence");
        if !self.fence_complete {
            return Err(Failure {
                status: -5,
                state: State::Uncertain,
            });
        }
        self.events.push("restore");
        if !self.restore_ack {
            return Err(Failure {
                status: -5,
                state: State::Uncertain,
            });
        }
        self.events.push("retire");
        self.resources = false;
        self.lease = false;
        Ok(())
    }
    fn resume(&mut self) -> Result<(), Failure> {
        assert!(!self.resources && !self.lease);
        self.events.extend(["create", "acquire", "repaint"]);
        self.resources = true;
        self.lease = true;
        if !self.repaint_ok {
            return Err(Failure {
                status: -5,
                state: State::Uncertain,
            });
        }
        self.server.paint(&mut self.pixels).unwrap();
        self.events.push("present-ack");
        Ok(())
    }
}

#[test]
fn protocol_rejects_truncation_extra_bytes_bad_version_and_scalars() {
    let request = request(7, Operation::Pause);
    let bytes = request.encode();
    assert_eq!(Request::decode(&bytes), Some(request));
    for length in 0..bytes.len() {
        assert!(Request::decode(&bytes[..length]).is_none());
    }
    let mut extra = bytes.to_vec();
    extra.push(0);
    assert!(Request::decode(&extra).is_none());
    for at in [0, 4, 8] {
        let mut invalid = bytes;
        if at == 8 {
            invalid[8..].fill(0);
        } else {
            invalid[at] = 0xff;
        }
        assert!(Request::decode(&invalid).is_none());
    }
    let reply = Reply {
        request,
        status: -5,
        state: State::Uncertain,
        generation: 3,
    };
    let bytes = reply.encode();
    assert_eq!(Reply::decode(&bytes), Some(reply));
    for length in 0..bytes.len() {
        assert!(Reply::decode(&bytes[..length]).is_none());
    }
    let mut invalid = bytes;
    invalid[20] = 3;
    assert!(Reply::decode(&invalid).is_none());
}

#[test]
fn sequence_replay_cannot_repeat_display_operations() {
    let mut machine = Machine::new();
    let mut output = Output::new();
    let pause = request(10, Operation::Pause);
    let reply = machine.handle(pause, &mut output);
    assert_eq!(
        (reply.status, reply.state, reply.generation),
        (0, State::Paused, 1)
    );
    assert_eq!(output.events, ["fence", "restore", "retire"]);
    assert_eq!(machine.handle(pause, &mut output), reply);
    assert_eq!(
        machine
            .handle(request(10, Operation::Resume), &mut output)
            .status,
        protocol::INVALID
    );
    assert_eq!(
        machine
            .handle(request(9, Operation::Resume), &mut output)
            .status,
        protocol::STALE
    );
    assert_eq!(output.events.len(), 3);
    let resume = request(11, Operation::Resume);
    let reply = machine.handle(resume, &mut output);
    assert_eq!(
        (reply.status, reply.state, reply.generation),
        (0, State::Running, 2)
    );
    assert_eq!(output.events.last(), Some(&"present-ack"));
    assert_eq!(machine.handle(resume, &mut output), reply);
    assert_eq!(output.events.len(), 7);
    assert_eq!(
        machine
            .handle(request(12, Operation::Resume), &mut output)
            .status,
        0
    );
    assert_eq!(output.events.len(), 7);
}

#[test]
fn uncertain_fence_and_restore_keep_backing_and_block_resume() {
    let mut machine = Machine::new();
    let mut output = Output::new();
    output.fence_complete = false;
    let failed = machine.handle(request(1, Operation::Pause), &mut output);
    assert_eq!(failed.state, State::Uncertain);
    assert!(output.resources && output.lease);
    assert_eq!(output.events, ["fence"]);
    assert_eq!(
        machine
            .handle(request(2, Operation::Resume), &mut output)
            .status,
        protocol::BUSY
    );
    assert_eq!(output.events.len(), 1);
    output.fence_complete = true;
    output.restore_ack = false;
    let failed = machine.handle(request(3, Operation::Pause), &mut output);
    assert_eq!(failed.state, State::Uncertain);
    assert!(output.resources && output.lease);
    assert_eq!(output.events, ["fence", "fence", "restore"]);
    // A replay of a failed command also has no repeated hardware effects.
    assert_eq!(
        machine.handle(request(3, Operation::Pause), &mut output),
        failed
    );
    assert_eq!(output.events.len(), 3);
    output.restore_ack = true;
    let success = machine.handle(request(4, Operation::Pause), &mut output);
    assert_eq!((success.status, success.state), (0, State::Paused));
    assert!(!output.resources && !output.lease);
}

#[test]
fn failed_resume_never_reports_a_running_desktop() {
    let mut machine = Machine::new();
    let mut output = Output::new();
    assert_eq!(
        machine
            .handle(request(1, Operation::Pause), &mut output)
            .status,
        0
    );
    output.repaint_ok = false;
    let failed = machine.handle(request(2, Operation::Resume), &mut output);
    assert_eq!(
        (failed.status, failed.state, failed.generation),
        (-5, State::Uncertain, 1)
    );
    assert!(output.resources && output.lease);
    assert_eq!(
        machine
            .handle(request(3, Operation::Resume), &mut output)
            .status,
        protocol::BUSY
    );
}

fn create(server: &mut Server, client: u32, title: &str) -> u32 {
    let replies = server.request(
        client,
        Packet::new(
            1,
            0,
            Message::CreateShared {
                width: 200,
                height: 120,
                title: title.into(),
            },
        ),
    );
    assert!(matches!(
        replies[0].packet.message,
        Message::CreatedShared { .. }
    ));
    replies[0].packet.window
}
#[test]
fn same_clients_scene_focus_and_terminal_parser_survive_display_recreation() {
    let mut output = Output::new();
    let mut terminal = Terminal::new(25, 7).unwrap();
    terminal.feed(b"same shell> \x1b[3"); // ANSI parsing spans the display pause.
    let notes = create(&mut output.server, 12, "Notes");
    let shell = create(&mut output.server, 44, "Terminal");
    let mut texture = Canvas::new(200, 120).unwrap();
    draw(&terminal, &mut texture);
    output
        .server
        .present_shared(44, shell, 2, |pixels| {
            pixels.copy_from_slice(texture.pixels())
        })
        .unwrap();
    output.server.paint(&mut output.pixels).unwrap();
    let before = output.pixels.pixels().to_vec();
    assert!(!output.server.is_dirty());
    let mut machine = Machine::new();
    assert_eq!(
        machine
            .handle(request(1, Operation::Pause), &mut output)
            .state,
        State::Paused
    );
    assert_eq!(
        machine
            .handle(request(2, Operation::Resume), &mut output)
            .state,
        State::Running
    );
    assert_eq!(
        output.pixels.pixels(),
        before,
        "resume must repaint even a clean Server"
    );
    assert_eq!(
        machine
            .handle(request(3, Operation::Pause), &mut output)
            .state,
        State::Paused
    );
    terminal.feed(b"1mcontinued\x1b[0m\r\n");
    assert!(terminal.line(0).contains("same shell> continued"));
    assert_eq!(
        terminal.cells()[12].fg,
        0xc65d5d,
        "partial ANSI state was retained"
    );
    draw(&terminal, &mut texture);
    let done = output
        .server
        .present_shared(44, shell, 9, |pixels| {
            pixels.copy_from_slice(texture.pixels())
        })
        .unwrap();
    assert_eq!(
        (done.client, done.packet.window, done.packet.serial),
        (44, shell, 9)
    );
    assert!(matches!(done.packet.message, Message::FrameDone));
    assert!(
        output
            .server
            .request(
                12,
                Packet::new(10, notes, Message::SetTitle("Still connected".into()))
            )
            .iter()
            .all(|d| !matches!(d.packet.message, Message::Error(_)))
    );
    let input = output.server.input(Input::Key {
        key: Key::Character('x'),
        mods: Mods(0),
    });
    assert!(
        input
            .iter()
            .any(|d| d.client == 44 && d.packet.window == shell)
    );
    assert_eq!(
        machine
            .handle(request(4, Operation::Resume), &mut output)
            .generation,
        3
    );
    let mut expected = Canvas::new(640, 480).unwrap();
    output.server.paint_reference(&mut expected);
    assert_eq!(output.pixels.pixels(), expected.pixels());
    assert_ne!(output.pixels.pixels(), before);
}
